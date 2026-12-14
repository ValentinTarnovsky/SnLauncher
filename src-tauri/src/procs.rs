//! Process queries on Windows: is a PID still the same process, and how much it commits.

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

const STILL_ACTIVE: u32 = 259;

struct Handle(HANDLE);

impl Handle {
    fn open(pid: u32) -> Option<Self> {
        // SAFETY: plain Win32 call; a null handle means failure and is checked.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() { None } else { Some(Self(h)) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from OpenProcess and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// What we know about a live process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcInfo {
    /// Creation time as a FILETIME (100 ns ticks); tells a reused PID apart.
    pub created: u64,
    /// Private bytes (commit charge).
    pub private_bytes: u64,
}

/// `Some` while `pid` is running.
pub fn query(pid: u32) -> Option<ProcInfo> {
    let h = Handle::open(pid)?;
    let mut code = 0u32;
    // SAFETY: valid handle and out pointer.
    if unsafe { GetExitCodeProcess(h.0, &mut code) } == 0 || code != STILL_ACTIVE {
        return None;
    }
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut c, mut e, mut k, mut u) = (zero, zero, zero, zero);
    // SAFETY: valid handle and out pointers.
    if unsafe { GetProcessTimes(h.0, &mut c, &mut e, &mut k, &mut u) } == 0 {
        return None;
    }
    let created = (u64::from(c.dwHighDateTime) << 32) | u64::from(c.dwLowDateTime);
    // SAFETY: zeroed POD struct with its size set, valid handle.
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe {
        GetProcessMemoryInfo(
            h.0,
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        )
    };
    let private_bytes = if ok != 0 { pmc.PrivateUsage as u64 } else { 0 };
    Some(ProcInfo {
        created,
        private_bytes,
    })
}

/// What is known about a recorded client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Running and the same process (PID and creation time match).
    Alive,
    /// Certainly not running any more (no such process, exited, or the PID was reused).
    Gone,
    /// Could not tell (for example access denied): treat as possibly running.
    Unknown,
}

/// State of the process recorded as (`pid`, `created`).
pub fn state(pid: u32, created: u64) -> State {
    // SAFETY: plain Win32 call; a null handle means failure and is checked.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        // ERROR_INVALID_PARAMETER: no process with that id.
        // SAFETY: reads the calling thread's last error.
        let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return if err == 87 {
            State::Gone
        } else {
            State::Unknown
        };
    }
    // SAFETY: closing the handle opened above.
    unsafe { CloseHandle(h) };
    match query(pid) {
        Some(p) if p.created == created => State::Alive,
        Some(_) => State::Gone,
        None => {
            // Opened it but could not read it: exited between calls, or not readable.
            match Handle::open(pid) {
                Some(h2) => {
                    let mut code = 0u32;
                    // SAFETY: valid handle and out pointer.
                    let ok = unsafe { GetExitCodeProcess(h2.0, &mut code) } != 0;
                    if ok && code != STILL_ACTIVE {
                        State::Gone
                    } else {
                        State::Unknown
                    }
                }
                None => State::Gone,
            }
        }
    }
}

/// `true` when `pid` runs and is the same process that was started at `created`.
pub fn is_same(pid: u32, created: u64) -> bool {
    query(pid).is_some_and(|p| p.created == created)
}

/// Result of looking for an instance's client among the running processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scan {
    Found(u32, u64),
    /// Every Java process was readable and none carries the marker.
    NotFound,
    /// Some Java process could not be read (for example started as administrator): the client
    /// may be among them.
    Unsure,
}

/// The running client started for instance `id`: a process whose command line carries
/// `-Dsnlauncher.instance=<id>`. This still works when SnLauncher was closed or crashed after
/// starting the client.
pub fn scan_instance(id: &str) -> Scan {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let marker = format!("-D{}={id}", crate::launch::INSTANCE_PROPERTY);
    let Ok(mut sys) = System::new() else {
        return Scan::Unsure;
    };
    // Zero means Windows could not take the process snapshot: no list proves nothing.
    if sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    ) == 0
    {
        return Scan::Unsure;
    }
    let mut unsure = false;
    for p in sys.processes().values() {
        let name = p.name().to_string_lossy().to_lowercase();
        let java = name == "javaw.exe" || name == "java.exe";
        if p.cmd().is_empty() {
            unsure |= java;
            continue;
        }
        if p.cmd().iter().any(|a| a.to_str() == Some(marker.as_str())) {
            let pid = p.pid().as_u32();
            if let Some(info) = query(pid) {
                return Scan::Found(pid, info.created);
            }
            unsure = true;
        }
    }
    if unsure { Scan::Unsure } else { Scan::NotFound }
}

/// `Some` when the instance's client is certainly running.
pub fn find_instance(id: &str) -> Option<(u32, u64)> {
    match scan_instance(id) {
        Scan::Found(pid, created) => Some((pid, created)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sees_itself_and_not_a_dead_pid() {
        let me = query(std::process::id()).expect("own process is alive");
        assert!(me.private_bytes > 0);
        assert!(is_same(std::process::id(), me.created));
        assert!(!is_same(std::process::id(), me.created + 1));
        assert_eq!(state(std::process::id(), me.created), State::Alive);
        assert_eq!(state(std::process::id(), me.created + 1), State::Gone);

        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(query(pid).is_none());
        drop(child);
        assert!(find_instance("no-such-instance-xyz").is_none());
        assert_ne!(scan_instance("no-such-instance-xyz"), Scan::Found(0, 0));
        assert_ne!(state(pid, 1), State::Alive);
    }
}
