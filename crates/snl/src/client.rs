//! The control pipe client: finds the running app through `runtime.json`, starts it if needed,
//! sends one request and reads the event lines and the final response.

use serde_json::Value;
use snl_protocol::{APP_PATH_FILE, RUNTIME_FILE, Request, Response, RuntimeFile, app_data_dir};
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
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
    let old_pid = before.map(|r| r.pid);
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(300));
        let Some(rt) = read_runtime(dir) else {
            continue;
        };
        if Some(rt.pid) == old_pid {
            continue;
        }
        if let Open::Ok(f) = open(&rt.pipe) {
            return Ok((f, rt));
        }
    }
    Err("Abrí SnLauncher pero no respondió a tiempo. Probá de nuevo en unos segundos.".into())
}

fn start_app(dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let exe = std::fs::read_to_string(dir.join(APP_PATH_FILE))
        .ok()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_file())
        .ok_or("SnLauncher no está abierto y no sé dónde está instalado. Abrilo una vez a mano.")?;
    std::process::Command::new(exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("No pude abrir SnLauncher: {e}"))
}
