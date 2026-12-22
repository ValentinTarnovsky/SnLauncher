//! Process queries on Windows: is a PID still the same process, how much it commits, which
//! instance it belongs to, and closing it.

use crate::lunar::versions::Loader;
use std::collections::{HashMap, HashSet};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM};
use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, TerminateProcess,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

const STILL_ACTIVE: u32 = 259;

/// The exit code of a client SnLauncher ended by force, to tell it apart from a crash.
pub const FORCED_EXIT: u32 = 0x534E;

struct Handle(HANDLE);

/// A process kept open to read how it ended once it is gone.
pub struct Watched(Handle);

// SAFETY: a process handle is a kernel handle, valid from any thread; it is only queried here
// and closed once on drop.
unsafe impl Send for Watched {}
// SAFETY: the only operation through `&Watched` is a read-only query.
unsafe impl Sync for Watched {}

impl Watched {
    /// The process `pid` as long as it is the one started at `created`.
    pub fn open(pid: u32, created: u64) -> Option<Self> {
        let h = Handle::open(pid)?;
        info(&h).filter(|i| i.created == created)?;
        Some(Self(h))
    }

    /// Its exit code, `None` while it runs (or when Windows does not say).
    pub fn exit_code(&self) -> Option<u32> {
        let mut code = 0u32;
        // SAFETY: valid handle and out pointer.
        let ok = unsafe { GetExitCodeProcess(self.0.0, &mut code) } != 0;
        (ok && code != STILL_ACTIVE).then_some(code)
    }
}

impl Handle {
    fn open(pid: u32) -> Option<Self> {
        Self::open_with(pid, PROCESS_QUERY_LIMITED_INFORMATION)
    }

    fn open_with(pid: u32, access: u32) -> Option<Self> {
        // SAFETY: plain Win32 call; a null handle means failure and is checked.
        let h = unsafe { OpenProcess(access, 0, pid) };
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
    info(&Handle::open(pid)?)
}

fn info(h: &Handle) -> Option<ProcInfo> {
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

/// A client found by its instance marker.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    pub created: u64,
    /// The `--version` it was started with (an edit of the instance does not change it).
    pub version: Option<String>,
    /// Its `-Xmx`, in MB.
    pub xmx_mb: Option<u32>,
    /// The `--username` it was started with.
    pub account: Option<String>,
    /// Its `-Dlunar.dataDir`: the instance's own folder, or Lunar's.
    pub data_dir: Option<String>,
    /// The module it runs (`fabric` or `lunar`), when its command line tells: offline it may be
    /// another one than Lunar's list names now.
    pub loader: Option<&'static str>,
}

/// `-Xmx4096m`, `-Xmx4g`, `-Xmx4G` -> MB.
pub fn parse_xmx(arg: &str) -> Option<u32> {
    let v = arg.strip_prefix("-Xmx")?;
    let (num, unit) = v.split_at(v.find(|c: char| !c.is_ascii_digit())?);
    let n: u64 = num.parse().ok()?;
    let mb = match unit {
        "m" | "M" => n,
        "g" | "G" => n * 1024,
        "k" | "K" => n / 1024,
        _ => return None,
    };
    u32::try_from(mb).ok()
}

/// The PC's committed memory and its commit limit (RAM + page file), in bytes.
pub fn system_commit() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    // SAFETY: zeroed POD struct with its size passed.
    let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    let cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: valid out pointer of the given size.
    if unsafe { GetPerformanceInfo(&mut pi, cb) } == 0 {
        return None;
    }
    let page = pi.PageSize as u64;
    Some((pi.CommitTotal as u64 * page, pi.CommitLimit as u64 * page))
}

/// Every process carrying an instance marker, read in one pass.
struct Snapshot {
    found: HashMap<String, Running>,
    /// Some Java process (or one carrying a marker) could not be read: a client may hide there.
    unsure: bool,
    /// Lunar clients with no SnLauncher marker at all: started by the official launcher.
    official: Vec<Running>,
}

/// The class every Lunar client starts with.
const LUNAR_MAIN: &str = "com.moonsworth.lunar.genesis.Genesis";

/// The marker a client of instance `id` carries: `<id>@<scope>`, the scope being a short hash
/// of the app folder. Two SnLauncher folders (the app and a development copy, or a test) can
/// have instances with the same id; each only ever sees and stops its own clients.
pub fn marker(app_dir: &std::path::Path, id: &str) -> String {
    format!("{id}@{}", scope(app_dir))
}

fn scope(app_dir: &std::path::Path) -> String {
    let key = app_dir.to_string_lossy().to_lowercase();
    sha1_smol::Sha1::from(key.trim_end_matches(['\\', '/']))
        .digest()
        .to_string()[..8]
        .to_string()
}

/// Every process with its command line, `None` when Windows could not list them at all.
fn processes() -> Option<sysinfo::System> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
    let mut sys = System::new().ok()?;
    // Zero means Windows could not take the process snapshot: no list proves nothing.
    (sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    ) > 0)
        .then_some(sys)
}

fn is_java(p: &sysinfo::Process) -> bool {
    let name = p.name().to_string_lossy().to_lowercase();
    name == "javaw.exe" || name == "java.exe"
}

/// `None` when Windows could not list the processes at all. Only clients of `app_dir` count.
fn snapshot(app_dir: &std::path::Path) -> Option<Snapshot> {
    let prefix = format!("-D{}=", crate::launch::INSTANCE_PROPERTY);
    let ours = format!("@{}", scope(app_dir));
    let sys = processes()?;
    let mut found = HashMap::new();
    let mut unsure = false;
    let mut official = Vec::new();
    for p in sys.processes().values() {
        let java = is_java(p);
        if p.cmd().is_empty() {
            unsure |= java;
            continue;
        }
        let pid = p.pid().as_u32();
        let value = |key: &str| {
            p.cmd()
                .windows(2)
                .find(|w| w[0].to_str() == Some(key))
                .and_then(|w| w[1].to_str())
                .map(str::to_string)
        };
        let client = Running {
            pid,
            created: 0,
            version: value("--version"),
            xmx_mb: p.cmd().iter().find_map(|a| parse_xmx(a.to_str()?)),
            account: value("--username"),
            data_dir: p
                .cmd()
                .iter()
                .find_map(|a| Some(a.to_str()?.strip_prefix("-Dlunar.dataDir=")?.to_string())),
            loader: p
                .cmd()
                .iter()
                .any(|a| {
                    a.to_str()
                        .is_some_and(|a| a.starts_with(crate::launch::FABRIC_PROPERTY))
                })
                .then_some(Loader::Fabric.module()),
        };
        let Some(id) = p.cmd().iter().find_map(|a| {
            a.to_str()?
                .strip_prefix(prefix.as_str())?
                .strip_suffix(ours.as_str())
        }) else {
            let marked = p
                .cmd()
                .iter()
                .any(|a| a.to_str().is_some_and(|s| s.starts_with(prefix.as_str())));
            let lunar = java && p.cmd().iter().any(|a| a.to_str() == Some(LUNAR_MAIN));
            if lunar
                && !marked
                && let Some(info) = query(pid)
            {
                official.push(Running {
                    created: info.created,
                    ..client
                });
            }
            continue;
        };
        match query(pid) {
            Some(info) => {
                found.insert(
                    id.to_string(),
                    Running {
                        created: info.created,
                        // SnLauncher always names the Fabric loader it starts.
                        loader: client.loader.or(Some(Loader::OptiFine.module())),
                        ..client
                    },
                );
            }
            None => unsure = true,
        }
    }
    official.sort_by_key(|r| r.created);
    Some(Snapshot {
        found,
        unsure,
        official,
    })
}

/// Every command line argument of the Java processes running now, in lower case, for telling
/// which folders are in use. `None` when some process could not be read.
pub fn java_arguments() -> Option<Vec<String>> {
    let mut out = Vec::new();
    for p in processes()?.processes().values().filter(|p| is_java(p)) {
        if p.cmd().is_empty() {
            return None;
        }
        out.extend(p.cmd().iter().map(|a| a.to_string_lossy().to_lowercase()));
    }
    Some(out)
}

/// SnLauncher's running clients by instance id, and the Lunar clients the official launcher
/// started, in one pass (best effort, for display and the guardian).
pub fn clients(app_dir: &std::path::Path) -> (HashMap<String, Running>, Vec<Running>) {
    snapshot(app_dir)
        .map(|s| (s.found, s.official))
        .unwrap_or_default()
}

/// Whether `pid` (started at `created`) is a Lunar client of the official launcher right now.
pub fn is_official(app_dir: &std::path::Path, pid: u32, created: u64) -> bool {
    snapshot(app_dir).is_some_and(|s| {
        s.official
            .iter()
            .any(|r| r.pid == pid && r.created == created)
    })
}

/// The running client started for instance `id`: a process whose command line carries
/// `-Dsnlauncher.instance=<id>`. This still works when SnLauncher was closed or crashed after
/// starting the client.
pub fn scan_instance(app_dir: &std::path::Path, id: &str) -> Scan {
    let Some(s) = snapshot(app_dir) else {
        return Scan::Unsure;
    };
    match s.found.get(id) {
        Some(r) => Scan::Found(r.pid, r.created),
        None if s.unsure => Scan::Unsure,
        None => Scan::NotFound,
    }
}

/// Every running client started by SnLauncher, by instance id (best effort, for display).
pub fn running_instances(app_dir: &std::path::Path) -> HashMap<String, Running> {
    snapshot(app_dir).map(|s| s.found).unwrap_or_default()
}

/// Visible top-level windows with the process that owns each.
pub(crate) fn top_windows() -> Vec<(HWND, u32)> {
    unsafe extern "system" fn collect(hwnd: HWND, lp: LPARAM) -> i32 {
        // SAFETY: `lp` is the Vec passed to EnumWindows below, alive for the whole call.
        let out = unsafe { &mut *(lp as *mut Vec<(HWND, u32)>) };
        // SAFETY: `hwnd` comes from EnumWindows.
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            let mut pid = 0u32;
            // SAFETY: valid window and out pointer.
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            out.push((hwnd, pid));
        }
        1
    }
    let mut out: Vec<(HWND, u32)> = Vec::new();
    // SAFETY: the callback only touches `out`, which outlives the call.
    unsafe { EnumWindows(Some(collect), &mut out as *mut Vec<(HWND, u32)> as LPARAM) };
    out
}

/// Processes that own at least one visible top-level window. A client whose process runs
/// without one is still starting or stuck closing (1.8.9 does that).
pub fn pids_with_windows() -> HashSet<u32> {
    top_windows().into_iter().map(|(_, pid)| pid).collect()
}

/// What asking a client to close did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Close {
    /// At least one of its windows got the request.
    Sent,
    /// It has no visible window to ask.
    NoWindow,
    /// It has windows but Windows refused every request (a client running elevated, say).
    Refused,
}

/// Asks `pid` to close the way the window's X button does (Minecraft saves first).
pub fn close_windows(pid: u32) -> Close {
    let (mut found, mut sent) = (false, false);
    for (hwnd, owner) in top_windows() {
        if owner == pid {
            found = true;
            // SAFETY: posting to a window that closed in the meantime just fails.
            sent |= unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } != 0;
        }
    }
    match (found, sent) {
        (_, true) => Close::Sent,
        (false, _) => Close::NoWindow,
        (true, false) => Close::Refused,
    }
}

/// Ends the process `pid` only if it is still the one started at `created`; identity and
/// termination use the same handle, so a reused PID is never hit. `Ok(true)` ended it,
/// `Ok(false)` that process is gone already, `Err` Windows refused.
pub fn terminate(pid: u32, created: u64) -> std::io::Result<bool> {
    let Some(h) = Handle::open_with(pid, PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION)
    else {
        let err = std::io::Error::last_os_error();
        // ERROR_INVALID_PARAMETER: no such process.
        return if err.raw_os_error() == Some(87) {
            Ok(false)
        } else {
            Err(err)
        };
    };
    if info(&h).is_none_or(|i| i.created != created) {
        return Ok(false);
    }
    // SAFETY: valid handle opened with PROCESS_TERMINATE.
    if unsafe { TerminateProcess(h.0, FORCED_EXIT) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(true)
}

/// FILETIME ticks (100 ns since 1601) to Unix seconds.
pub fn filetime_to_unix(ft: u64) -> u64 {
    (ft / 10_000_000).saturating_sub(11_644_473_600)
}

/// `Some` when the instance's client is certainly running.
pub fn find_instance(app_dir: &std::path::Path, id: &str) -> Option<(u32, u64)> {
    match scan_instance(app_dir, id) {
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
        let here = std::path::Path::new(r"C:\snl-test-scope");
        assert!(find_instance(here, "no-such-instance-xyz").is_none());
        assert_ne!(
            scan_instance(here, "no-such-instance-xyz"),
            Scan::Found(0, 0)
        );
        assert_ne!(state(pid, 1), State::Alive);
        assert!(
            !terminate(pid, 1).unwrap_or(false),
            "never ends a process it cannot identify"
        );
    }

    #[test]
    fn markers_are_found_and_ended_only_with_the_right_identity() {
        let mut child = std::process::Command::new("cmd")
            // cmd runs `ping ... & rem <marker>`: the marker is its own argument and harmless.
            .args([
                "/C",
                "ping",
                "-n",
                "10",
                "127.0.0.1",
                ">NUL",
                "&",
                "rem",
                &format!(
                    "-Dsnlauncher.instance={}",
                    marker(
                        std::path::Path::new(r"C:\snl-test-scope"),
                        "snl-test-marker"
                    )
                ),
                "-Xmx2048m",
                r"-Dlunar.dataDir=C:\snl-test-scope\data",
                "--version",
                "1.8.9",
                "--username",
                "Alpha_1",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        let seen = (0..40).find_map(|_| {
            running_instances(std::path::Path::new(r"C:\snl-test-scope"))
                .get("snl-test-marker")
                .cloned()
                .or_else(|| {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    None
                })
        });
        let seen = seen.expect("marker seen");
        let created = seen.created;
        let started_with = Running {
            pid,
            created,
            version: Some("1.8.9".into()),
            xmx_mb: Some(2048),
            account: Some("Alpha_1".into()),
            data_dir: Some(r"C:\snl-test-scope\data".into()),
            loader: Some("lunar"),
        };
        assert_eq!(seen, started_with);
        let here = std::path::Path::new(r"C:\snl-test-scope");
        assert_eq!(
            scan_instance(here, "snl-test-marker"),
            Scan::Found(pid, created)
        );
        let elsewhere = std::path::Path::new(r"C:\other-scope");
        assert!(
            !running_instances(elsewhere).contains_key("snl-test-marker"),
            "another app folder never sees it"
        );
        assert!(Watched::open(pid, created + 1).is_none());
        let watched = Watched::open(pid, created).unwrap();
        assert_eq!(watched.exit_code(), None, "still running");
        assert!(!terminate(pid, created + 1).unwrap());
        assert!(terminate(pid, created).unwrap());
        child.wait().unwrap();
        assert_eq!(watched.exit_code(), Some(FORCED_EXIT));
        assert_eq!(
            state(pid, created),
            State::Gone,
            "an open handle does not make it look alive"
        );
    }

    #[test]
    fn markers_are_scoped_to_the_app_folder() {
        let a = marker(
            std::path::Path::new(r"C:\Users\x\AppData\Roaming\SnLauncher"),
            "test",
        );
        let b = marker(
            std::path::Path::new(r"c:\users\x\appdata\roaming\snlauncher\"),
            "test",
        );
        let c = marker(
            std::path::Path::new(r"C:\Users\x\AppData\Roaming\SnLauncher-dev"),
            "test",
        );
        assert_eq!(a, b, "case and trailing separator do not matter");
        assert_ne!(a, c);
        assert!(a.starts_with("test@") && a.len() == "test@".len() + 8);
    }

    #[test]
    fn xmx_and_commit_are_read() {
        assert_eq!(parse_xmx("-Xmx4096m"), Some(4096));
        assert_eq!(parse_xmx("-Xmx6G"), Some(6144));
        assert_eq!(parse_xmx("-Xms512m"), None);
        assert_eq!(parse_xmx("-Xmx"), None);
        let (used, limit) = system_commit().unwrap();
        assert!(used > 0 && limit >= used);
    }

    #[test]
    fn filetime_converts_to_unix() {
        // 2026-01-01T00:00:00Z
        assert_eq!(filetime_to_unix(134_116_992_000_000_000), 1_767_225_600);
        assert_eq!(filetime_to_unix(0), 0);
    }
}
