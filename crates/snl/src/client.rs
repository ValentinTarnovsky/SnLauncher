//! The control pipe client: finds the running app through `runtime.json`, starts it if needed,
//! sends one request and reads the event lines and the final response.

use serde_json::Value;
use snl_protocol::{APP_PATH_FILE, RUNTIME_FILE, Request, Response, RuntimeFile, app_data_dir};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long `snl` waits for an app it started to open its pipe.
const START_TIMEOUT: Duration = Duration::from_secs(30);
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;

/// Sends `method` and returns the response's `result`; `on_event` gets each event line.
pub fn call(
    method: &str,
    params: Value,
    mut on_event: impl FnMut(&Value),
) -> Result<Value, String> {
    let dir = app_data_dir().ok_or("No encuentro la carpeta de datos (%APPDATA%).")?;
    let (pipe, rt) = connect(&dir)?;
    let req = Request {
        token: rt.token,
        method: method.into(),
        params,
    };
    let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    line.push('\n');
    (&pipe)
        .write_all(line.as_bytes())
        .map_err(|e| format!("No pude hablar con SnLauncher: {e}"))?;
    for line in BufReader::new(&pipe).lines() {
        let line = line.map_err(|e| format!("SnLauncher cortó la conexión: {e}"))?;
        let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        if v.get("event").is_some() {
            on_event(&v);
            continue;
        }
        let r: Response = serde_json::from_value(v).map_err(|e| e.to_string())?;
        return if r.ok {
            Ok(r.result.unwrap_or(Value::Null))
        } else {
            Err(r.error.unwrap_or_else(|| "Error sin detalle.".into()))
        };
    }
    Err("SnLauncher cerró la conexión sin responder.".into())
}

/// `call` for at most `limit`: `None` when it did not answer in time (the call is abandoned).
pub fn call_within(method: &str, params: Value, limit: Duration) -> Option<Result<Value, String>> {
    let method = method.to_string();
    within(limit, move || call(&method, params, |_| {}))
}

fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}

fn read_runtime(dir: &Path) -> Option<RuntimeFile> {
    let text = std::fs::read_to_string(dir.join(RUNTIME_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

enum Open {
    Ok(File),
    /// No such pipe: the app is not running (a leftover runtime.json).
    Missing,
    Failed(String),
}

fn open(pipe: &str) -> Open {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe)
        {
            Ok(f) => return Open::Ok(f),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND) => return Open::Missing,
            Err(e) => return Open::Failed(format!("No pude conectarme a SnLauncher: {e}")),
        }
    }
}

/// The open pipe of the running app; starts the app first when it is not running.
fn connect(dir: &Path) -> Result<(File, RuntimeFile), String> {
    let before = read_runtime(dir);
    if let Some(rt) = &before {
        match open(&rt.pipe) {
            Open::Ok(f) => return Ok((f, rt.clone())),
            Open::Failed(e) => return Err(e),
            Open::Missing => {}
        }
    }
    start_app(dir)?;
    // A fresh app writes a new random pipe name (a PID can be reused, a pipe name is not).
    let old_pipe = before.map(|r| r.pipe);
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(300));
        let Some(rt) = read_runtime(dir) else {
            continue;
        };
        if Some(&rt.pipe) == old_pipe.as_ref() {
            continue;
        }
        if let Open::Ok(f) = open(&rt.pipe) {
            return Ok((f, rt));
        }
    }
    Err("Abrí SnLauncher pero no respondió a tiempo. Probá de nuevo en unos segundos.".into())
}

fn start_app(dir: &Path) -> Result<(), String> {
    let exe = std::fs::read_to_string(dir.join(APP_PATH_FILE))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_file())
        .ok_or("SnLauncher no está abierto y no sé dónde está instalado. Abrilo una vez a mano.")?;
    spawn_detached(&exe).map_err(|e| format!("No pude abrir SnLauncher: {e}"))
}

/// Starts `exe` with no handle inherited from `snl`. `std::process::Command` lets a child
/// inherit every inheritable handle, so an app started from `snl status --json | ...` would
/// keep the caller's pipe open and the caller would wait for it until the app closed.
fn spawn_detached(exe: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS,
        PROCESS_INFORMATION, STARTUPINFOW,
    };
    let app: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    // Tray only: an agent's command should not pop a window up.
    let mut cmd: Vec<u16> = format!("\"{}\" --hidden", exe.display())
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: zeroed POD structs with their size set.
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // Its own working folder (the app's), so the caller's folder is never kept busy.
    let cwd: Option<Vec<u16>> = exe
        .parent()
        .map(|d| d.as_os_str().encode_wide().chain(Some(0)).collect());
    let cwd_ptr = cwd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
    let mut create = |flags: u32| {
        // SAFETY: NUL-terminated strings, valid structs; bInheritHandles = FALSE.
        unsafe {
            CreateProcessW(
                app.as_ptr(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                std::ptr::null(),
                cwd_ptr,
                &si,
                &mut pi,
            )
        }
    };
    // Out of the caller's job when allowed (an agent's terminal), so closing it never closes
    // SnLauncher.
    const ACCESS_DENIED: i32 = 5;
    let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    if create(flags | CREATE_BREAKAWAY_FROM_JOB) == 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(ACCESS_DENIED) || create(flags) == 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    // SAFETY: handles returned by CreateProcessW, closed once.
    unsafe {
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_that_hangs_is_left_behind_at_its_limit() {
        assert_eq!(within(Duration::from_secs(5), || 7), Some(7));
        let start = Instant::now();
        let slow = within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_secs(20));
        });
        assert!(slow.is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
