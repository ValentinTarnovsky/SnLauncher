//! Hard memory cap per client: each client SnLauncher starts goes into its own Windows job
//! object with a per-process commit limit. Past the limit Windows refuses that process more
//! memory and the JVM ends; the PC and every other program keep working.
//!
//! The job is named after the client (`Local\SnLauncher-<pid>-<created>`), so the guardian can
//! open it again (also after SnLauncher restarted) and tell, once the client is gone, whether it
//! died at the cap. A name lives only while some handle to the object is open, so the client
//! itself holds one (duplicated into it): the name lasts exactly as long as the client.

use std::io;
use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, OpenJobObjectW,
    QueryInformationJobObject, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// `JOB_OBJECT_QUERY`.
const JOB_QUERY: u32 = 0x0004;

pub struct Job(HANDLE);

// SAFETY: a job handle is a kernel handle, valid from any thread; `Job` only queries it and
// closes it once on drop.
unsafe impl Send for Job {}
// SAFETY: the only operation through `&Job` is a read-only query.
unsafe impl Sync for Job {}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: a job handle opened or created here, closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn name(pid: u32, created: u64) -> Vec<u16> {
    format!(r"Local\SnLauncher-{pid}-{created}")
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

/// Puts `process` (a `std::process::Child`, whose handle has the rights this needs) into a new
/// job that caps its commit at `limit_bytes`, and returns that job: whoever keeps it can read
/// the peak once the client is gone, however soon that is. The job outlives this call for as
/// long as the client runs.
pub fn cap(
    process: &impl std::os::windows::io::AsRawHandle,
    pid: u32,
    created: u64,
    limit_bytes: u64,
) -> io::Result<Job> {
    let n = name(pid, created);
    // SAFETY: NUL-terminated name, default security.
    let h = unsafe { CreateJobObjectW(std::ptr::null(), n.as_ptr()) };
    if h.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = Job(h);
    // SAFETY: zeroed POD struct.
    let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    info.ProcessMemoryLimit = usize::try_from(limit_bytes).unwrap_or(usize::MAX);
    // SAFETY: valid job handle and struct of the declared size.
    let ok = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let target = process.as_raw_handle() as HANDLE;
    // SAFETY: valid job handle; the process handle is borrowed from a live owner.
    if unsafe { AssignProcessToJobObject(job.0, target) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // Keep the name alive with the client: a copy of the handle inside it (closed by Windows
    // when it exits). Without it the guardian only misses the "closed at the cap" notice.
    let mut copy: HANDLE = std::ptr::null_mut();
    // SAFETY: valid source handle in this process, valid target process handle.
    unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            job.0,
            target,
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    Ok(job)
}

impl Job {
    /// The job of the client (`pid`, `created`), while it exists.
    pub fn open(pid: u32, created: u64) -> Option<Self> {
        let n = name(pid, created);
        // SAFETY: NUL-terminated name.
        let h = unsafe { OpenJobObjectW(JOB_QUERY, 0, n.as_ptr()) };
        // Built only for a real handle: dropping a wrapper closes what it holds.
        if h.is_null() { None } else { Some(Self(h)) }
    }

    /// (highest commit any process of the job reached, its per-process limit).
    pub fn peak_and_limit(&self) -> Option<(u64, u64)> {
        // SAFETY: zeroed POD struct.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let mut len = 0u32;
        // SAFETY: valid job handle, struct of the declared size.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                (&mut info as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                &mut len,
            )
        };
        (ok != 0).then_some((
            info.PeakProcessMemoryUsed as u64,
            info.ProcessMemoryLimit as u64,
        ))
    }
}

/// `true` when a client that reached `peak` under `limit` most likely died at the cap: a
/// refused allocation leaves the peak under the limit by at most the refused request, and the
/// JVM grows in chunks of up to tens of MB (measured: 868 MB of a 900 MB cap).
pub fn hit_cap(peak: u64, limit: u64) -> bool {
    let margin = (limit / 50).max(128 * 1024 * 1024);
    limit > 0 && peak >= limit.saturating_sub(margin)
}

/// What the JVM prints when Windows refuses it memory (the cap, here).
const JVM_NO_MEMORY: &str = "insufficient memory for the Java Runtime Environment";

/// Whether a capped client ended at its cap: the JVM said it could not get memory (a large
/// refused request can leave the peak well under the limit), or its peak reached the limit.
/// The peak alone proves nothing about a client that was `closed` on purpose (it said normal
/// exit, or SnLauncher ended it): it may have come near the cap hours before.
pub fn ended_at_cap(peak: u64, limit: u64, report: &str, closed: bool) -> bool {
    limit > 0 && (report.contains(JVM_NO_MEMORY) || (!closed && hit_cap(peak, limit)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capped_process_is_found_by_name_and_reports_its_limit() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "5", "127.0.0.1", ">NUL"])
            .spawn()
            .unwrap();
        let pid = child.id();
        let created = crate::procs::query(pid).unwrap().created;
        let limit = 512 * 1024 * 1024;
        cap(&child, pid, created, limit).unwrap();
        let job = Job::open(pid, created).expect("named job");
        let (peak, lim) = job.peak_and_limit().unwrap();
        assert_eq!(lim, limit);
        assert!(peak > 0 && peak < limit);
        assert!(Job::open(pid, created + 1).is_none());
        let _ = child.kill();
        let _ = child.wait();
    }

    /// A real JVM against a 900 MB cap. Needs a JDK: run with
    /// `SNL_ALLOC_JAVA=<path to an allocating .java> cargo test -p snlauncher -- --ignored`.
    #[test]
    #[ignore]
    fn a_jvm_over_its_cap_ends_and_says_why() {
        let Some(src) = std::env::var_os("SNL_ALLOC_JAVA") else {
            return;
        };
        let java = std::path::Path::new(&std::env::var_os("JAVA_HOME").unwrap())
            .join("bin")
            .join("java.exe");
        let log = std::env::temp_dir().join(format!("snl-cap-{}.log", std::process::id()));
        let out = std::fs::File::create(&log).unwrap();
        let crash_dir = std::env::temp_dir();
        let mut child = std::process::Command::new(java)
            .arg("-Xmx3g")
            .arg(format!(
                "-XX:ErrorFile={}",
                crash_dir.join("snl-hs_err_pid%p.log").display()
            ))
            .arg(src)
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .spawn()
            .unwrap();
        let pid = child.id();
        let created = crate::procs::query(pid).unwrap().created;
        let limit = 900 * 1024 * 1024;
        cap(&child, pid, created, limit).unwrap();
        let job = Job::open(pid, created).expect("named job");
        let status = child.wait().unwrap();
        let crash = crash_dir.join(format!("snl-hs_err_pid{pid}.log"));
        // Crash reports can hold text in the system code page: read them leniently.
        let lossy = |p: &std::path::Path| {
            std::fs::read(p)
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        };
        let (output, report) = (lossy(&log), lossy(&crash));
        let _ = std::fs::remove_file(&log);
        let _ = std::fs::remove_file(&crash);
        let (peak, lim) = job.peak_and_limit().unwrap();
        eprintln!("exit {status:?} peak {} MB of {} MB", peak >> 20, lim >> 20);
        assert!(!status.success(), "the JVM must not finish");
        assert!(
            !output.lines().any(|l| l == "done"),
            "it never got all its memory"
        );
        // The crash report is a bonus: with no memory left the JVM may not write it.
        eprintln!("crash report says why: {}", report.contains(JVM_NO_MEMORY));
        assert!(ended_at_cap(peak, lim, &report, status.code() == Some(0)));
    }

    #[test]
    fn the_cap_is_recognised_near_the_limit_only() {
        let gb = 1024 * 1024 * 1024;
        let mb = 1024 * 1024;
        assert!(hit_cap(12 * gb - gb / 100, 12 * gb));
        assert!(hit_cap(868 * mb, 900 * mb), "measured on a real JVM");
        assert!(!hit_cap(700 * mb, 900 * mb));
        assert!(!hit_cap(8 * gb, 12 * gb));
        assert!(!hit_cap(0, 0));
        let msg = "# There is insufficient memory for the Java Runtime Environment to continue.";
        assert!(ended_at_cap(gb, 12 * gb, msg, false));
        assert!(!ended_at_cap(gb, 12 * gb, "", false));
        assert!(!ended_at_cap(gb, 0, msg, false), "no cap, no cap closure");
        assert!(ended_at_cap(12 * gb, 12 * gb, "", false));
        assert!(
            !ended_at_cap(12 * gb, 12 * gb, "", true),
            "closed on purpose after coming near the cap once"
        );
        assert!(ended_at_cap(12 * gb, 12 * gb, msg, true), "the JVM said so");
    }
}
