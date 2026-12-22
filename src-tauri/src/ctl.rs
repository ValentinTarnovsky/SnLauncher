//! Control pipe for the `snl` CLI, so any agent can drive SnLauncher from a terminal.
//!
//! Transport: a named pipe with a random name that only the current Windows user can open
//! (its DACL names that user alone; remote clients are rejected). `runtime.json` in the app
//! folder holds the pipe name and a random token; every request carries the token.
//! Protocol: the client writes one JSON line (`snl_protocol::Request`); the server answers
//! with zero or more event lines (`{"event":"progress",...}`) and one final `Response` line.

use crate::commands::{launch_with_events, restart_with_events, run_preset_with_events};
use crate::download::{Progress, write_atomic};
use crate::service::Service;
use snl_protocol::{APP_PATH_FILE, RUNTIME_FILE, Request, Response, RuntimeFile};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::AppHandle;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

/// Longest request line accepted.
const MAX_REQUEST: u64 = 64 * 1024;

/// Starts the pipe server and writes `runtime.json`; returns that file, to delete on exit.
pub fn start(app: AppHandle, svc: Arc<Service>) -> crate::error::Result<PathBuf> {
    let pipe = format!(r"\\.\pipe\snlauncher-ctl-{}", uuid::Uuid::new_v4().simple());
    let token = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let app_dir = svc.app_dir().to_path_buf();
    // Create the first instance now, so the file never points at a pipe that is not there.
    // Pipes register with the async runtime's reactor, so create it inside that runtime.
    let first = tauri::async_runtime::block_on(async { create(&pipe, true) })?;
    let runtime = app_dir.join(RUNTIME_FILE);
    write_atomic(
        &runtime,
        serde_json::to_string_pretty(&RuntimeFile {
            pipe: pipe.clone(),
            token: token.clone(),
            pid: std::process::id(),
            version: env!("CARGO_PKG_VERSION").into(),
        })?
        .as_bytes(),
    )?;
    // Only a packaged build is where `snl` should start the app from; a development build
    // (`tauri dev`) needs its dev server and would leave `snl` pointing at a dead window.
    if !tauri::is_dev()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = write_atomic(
            &app_dir.join(APP_PATH_FILE),
            exe.to_string_lossy().as_bytes(),
        );
    }
    tauri::async_runtime::spawn(serve(first, pipe, Arc::new(token), app, svc));
    Ok(runtime)
}

/// Deletes `runtime.json` if it still describes this process.
pub fn stop(runtime: &Path) {
    let ours = std::fs::read_to_string(runtime)
        .ok()
        .and_then(|t| serde_json::from_str::<RuntimeFile>(&t).ok())
        .is_some_and(|r| r.pid == std::process::id());
    if ours {
        let _ = std::fs::remove_file(runtime);
    }
}

async fn serve(
    mut server: NamedPipeServer,
    pipe: String,
    token: Arc<String>,
    app: AppHandle,
    svc: Arc<Service>,
) {
    loop {
        let connected = server.connect().await.is_ok();
        // The next instance exists before this client is served, so the pipe name never
        // disappears between clients (a client would take that for a closed app).
        let next = loop {
            match create(&pipe, false) {
                Ok(s) => break s,
                Err(_) => tokio::time::sleep(std::time::Duration::from_secs(1)).await,
            }
        };
        let conn = std::mem::replace(&mut server, next);
        if connected {
            let (token, app, svc) = (token.clone(), app.clone(), svc.clone());
            tauri::async_runtime::spawn(async move {
                let _ = handle(conn, &token, app, svc).await;
            });
        }
    }
}

async fn handle(
    pipe: NamedPipeServer,
    token: &str,
    app: AppHandle,
    svc: Arc<Service>,
) -> io::Result<()> {
    let (r, mut w) = tokio::io::split(pipe);
    let mut line = String::new();
    BufReader::new(r.take(MAX_REQUEST))
        .read_line(&mut line)
        .await?;
    let req: Request = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(_) => return send(&mut w, &Response::err("Pedido inválido.")).await,
    };
    if !same(req.token.as_bytes(), token.as_bytes()) {
        return send(&mut w, &Response::err("Token inválido.")).await;
    }
    let response = match req.method.as_str() {
        "ping" => Response::ok(serde_json::json!({ "version": env!("CARGO_PKG_VERSION") })),
        "status" => {
            let s = svc.clone();
            match tauri::async_runtime::spawn_blocking(move || s.snapshot()).await {
                Ok(view) => Response::ok(serde_json::to_value(view)?),
                Err(e) => Response::err(e.to_string()),
            }
        }
        "launch" => launch(&mut w, &req.params, app, svc, None).await?,
        "restart" => {
            let force = req.params.get("force").and_then(|v| v.as_bool()) == Some(true);
            launch(&mut w, &req.params, app, svc, Some(force)).await?
        }
        "logs" => {
            let tail = req
                .params
                .get("tail")
                .and_then(|v| v.as_u64())
                .unwrap_or(50)
                .min(10_000) as usize;
            match resolve(&svc, &req.params).await {
                Ok(id) => {
                    let s = svc.clone();
                    match tauri::async_runtime::spawn_blocking(move || s.logs(&id, tail)).await {
                        Ok(Ok(logs)) => Response::ok(serde_json::json!(logs)),
                        Ok(Err(e)) => Response::err(e.to_string()),
                        Err(e) => Response::err(e.to_string()),
                    }
                }
                Err(e) => Response::err(e),
            }
        }
        "stop" => {
            let force = req.params.get("force").and_then(|v| v.as_bool()) == Some(true);
            match resolve(&svc, &req.params).await {
                Ok(id) => {
                    let s = svc.clone();
                    let stop_id = id.clone();
                    match tauri::async_runtime::spawn_blocking(move || {
                        s.stop(&stop_id, force, None)
                    })
                    .await
                    {
                        Ok(Ok(outcome)) => Response::ok(serde_json::json!({
                            "instance": id,
                            "outcome": outcome,
                        })),
                        Ok(Err(e)) => Response::err(e.to_string()),
                        Err(e) => Response::err(e.to_string()),
                    }
                }
                Err(e) => Response::err(e),
            }
        }
        "preset_run" => match param(&req.params, "preset") {
            Ok(p) => match run_preset_with_events(&app, svc, p).await {
                Ok(run) => Response::ok(serde_json::to_value(run)?),
                Err(e) => Response::err(e.message),
            },
            Err(e) => Response::err(e),
        },
        "preset_stop" => {
            let force = req.params.get("force").and_then(|v| v.as_bool()) == Some(true);
            match param(&req.params, "preset") {
                Ok(p) => {
                    let s = svc.clone();
                    match tauri::async_runtime::spawn_blocking(move || s.stop_preset(&p, force))
                        .await
                    {
                        Ok(Ok(list)) => Response::ok(serde_json::json!({ "clients": list })),
                        Ok(Err(e)) => Response::err(e.to_string()),
                        Err(e) => Response::err(e.to_string()),
                    }
                }
                Err(e) => Response::err(e),
            }
        }
        "arrange" => match param(&req.params, "preset") {
            Ok(p) => {
                let s = svc.clone();
                match tauri::async_runtime::spawn_blocking(move || {
                    s.find_preset(&p).map(|preset| {
                        let placed =
                            s.arrange(&preset, std::time::Duration::from_secs(8), &|_| false);
                        (preset.id, placed)
                    })
                })
                .await
                {
                    Ok(Ok((preset, placed))) => Response::ok(serde_json::json!({
                        "preset": preset,
                        "placed": placed,
                    })),
                    Ok(Err(e)) => Response::err(e.to_string()),
                    Err(e) => Response::err(e.to_string()),
                }
            }
            Err(e) => Response::err(e),
        },
        "mods" | "mod_set" | "mods_add" | "ram" => {
            let method = req.method.clone();
            let params = req.params.clone();
            match resolve(&svc, &req.params).await {
                Ok(id) => {
                    let s = svc.clone();
                    match tauri::async_runtime::spawn_blocking(move || {
                        mods_method(&s, &method, &id, &params)
                    })
                    .await
                    {
                        Ok(Ok(v)) => Response::ok(v),
                        Ok(Err(e)) => Response::err(e),
                        Err(e) => Response::err(e.to_string()),
                    }
                }
                Err(e) => Response::err(e),
            }
        }
        other => Response::err(format!("Método desconocido: {other}.")),
    };
    send(&mut w, &response).await
}

/// Launches (or, with `restart: Some(force)`, restarts) and streams its progress as event lines
/// until the client process has started.
async fn launch<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    params: &serde_json::Value,
    app: AppHandle,
    svc: Arc<Service>,
    restart: Option<bool>,
) -> io::Result<Response> {
    let (id, uid) = match resolve_uid(&svc, params).await {
        Ok(found) => found,
        Err(e) => return Ok(Response::err(e)),
    };
    let server = params
        .get("server")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Progress>();
    let task_id = id.clone();
    let task = tauri::async_runtime::spawn(async move {
        let sink: Box<dyn Fn(Progress) + Send + Sync> = Box::new(move |p| {
            let _ = tx.send(p);
        });
        match restart {
            None => launch_with_events(&app, svc, task_id, Some(uid), server, Some(sink))
                .await
                .map(|s| (Some(s.pid), Some(s.account), "started")),
            Some(force) => {
                restart_with_events(&app, svc, task_id, Some(uid), force, None, Some(sink))
                    .await
                    .map(|r| (r.pid, r.account, r.outcome))
            }
        }
    });
    // The channel closes when the launch finishes and drops its progress callback. A client
    // that went away does not stop the launch: writes just stop.
    let mut client_gone = false;
    while let Some(p) = rx.recv().await {
        if client_gone {
            continue;
        }
        let ev = serde_json::json!({
            "event": "progress",
            "stage": p.stage,
            "done": p.done,
            "total": p.total,
        });
        client_gone = write_line(w, &ev).await.is_err();
    }
    Ok(match task.await {
        Ok(Ok((pid, account, outcome))) => Response::ok(serde_json::json!({
            "instance": id,
            "outcome": outcome,
            "pid": pid,
            "account": account,
        })),
        Ok(Err(e)) => Response::err(e.message),
        Err(e) => Response::err(e.to_string()),
    })
}

/// `mods` (list), `mod_set` (`mod`, `on`), `mods_add` (`files`, absolute paths) and `ram`
/// (`ram_mb`) for instance `id`.
fn mods_method(
    svc: &Service,
    method: &str,
    id: &str,
    params: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let e = |e: crate::error::Error| e.to_string();
    match method {
        "mods" => serde_json::to_value(svc.mods(id).map_err(e)?).map_err(|x| x.to_string()),
        "mod_set" => {
            let wanted = param(params, "mod")?;
            let on = params
                .get("on")
                .and_then(|v| v.as_bool())
                .ok_or("Falta on.")?;
            let list = svc.mods(id).map_err(e)?.mods;
            let file = pick_mod(&list, &wanted)?;
            let now = svc.set_mod(id, &file, on).map_err(e)?;
            Ok(serde_json::json!({ "instance": id, "file": now, "enabled": on }))
        }
        "mods_add" => {
            let files: Vec<PathBuf> = params
                .get("files")
                .and_then(|v| v.as_array())
                .ok_or("Faltan los archivos.")?
                .iter()
                .filter_map(|v| v.as_str().map(PathBuf::from))
                .collect();
            if files.is_empty() || files.iter().any(|f| !f.is_absolute()) {
                return Err("Pasá las rutas completas de los .jar.".into());
            }
            let added = svc.add_mods(id, &files).map_err(e)?;
            Ok(serde_json::json!({ "instance": id, "added": added }))
        }
        "ram" => {
            let mb = params
                .get("ram_mb")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok())
                .ok_or("Falta la RAM.")?;
            let v = svc.set_ram(id, mb).map_err(e)?;
            Ok(serde_json::json!({ "instance": v.id, "ram_mb": v.ram_mb }))
        }
        _ => Err("Método desconocido.".into()),
    }
}

/// A mod by file name (with or without `.jar`), mod id or name; ambiguous names are refused.
fn pick_mod(list: &[crate::mods::ModView], wanted: &str) -> Result<String, String> {
    // `x`, `x.jar` and `x.jar.disabled` (any case) all name the same mod, on or off.
    let base = |f: &str| {
        let l = f.trim().to_lowercase();
        let l = l.strip_suffix(".disabled").unwrap_or(&l).to_string();
        l.strip_suffix(".jar").unwrap_or(&l).to_string()
    };
    let w = base(wanted);
    if let Some(m) = list.iter().find(|m| base(&m.file) == w) {
        return Ok(m.file.clone());
    }
    let plain = wanted.trim().to_lowercase();
    let hits: Vec<&crate::mods::ModView> = list
        .iter()
        .filter(|m| {
            m.id.as_deref().is_some_and(|i| i.to_lowercase() == plain)
                || m.name.as_deref().is_some_and(|n| n.to_lowercase() == plain)
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.file.clone()),
        [] => Err(format!("No hay un mod {wanted} en esa instancia.")),
        many => Err(format!(
            "Hay varios mods {wanted}: usá el archivo ({}).",
            many.iter()
                .map(|m| m.file.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// A required, non-empty string parameter.
fn param(params: &serde_json::Value, key: &str) -> Result<String, String> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("Falta el parámetro {key}."))
}

/// The id of the instance named in `params.instance`, by id or by name (case-insensitive).
async fn resolve(svc: &Arc<Service>, params: &serde_json::Value) -> Result<String, String> {
    resolve_uid(svc, params).await.map(|(id, _)| id)
}

/// `resolve`, with the instance's uid too.
async fn resolve_uid(
    svc: &Arc<Service>,
    params: &serde_json::Value,
) -> Result<(String, String), String> {
    let wanted = params
        .get("instance")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("Falta la instancia.")?
        .to_lowercase();
    let s = svc.clone();
    let list = tauri::async_runtime::spawn_blocking(move || crate::instances::list(s.app_dir()))
        .await
        .map_err(|e| e.to_string())?;
    let id = pick(&list, &wanted)?;
    let uid = list.into_iter().find(|i| i.id == id).map(|i| i.uid);
    Ok((id, uid.unwrap_or_default()))
}

/// An id wins; a name counts only when exactly one instance has it, so a stop never hits
/// the wrong client.
fn pick(list: &[crate::instances::Instance], wanted: &str) -> Result<String, String> {
    if let Some(i) = list.iter().find(|i| i.id == wanted) {
        return Ok(i.id.clone());
    }
    let named: Vec<&str> = list
        .iter()
        .filter(|i| i.name.to_lowercase() == wanted)
        .map(|i| i.id.as_str())
        .collect();
    match named.as_slice() {
        [one] => Ok((*one).to_string()),
        [] => {
            let ids: Vec<&str> = list.iter().map(|i| i.id.as_str()).collect();
            Err(format!(
                "No existe la instancia {wanted}. Instancias: {}.",
                ids.join(", ")
            ))
        }
        many => Err(format!(
            "Hay varias instancias llamadas {wanted}: usá su id ({}).",
            many.join(", ")
        )),
    }
}

async fn send<W: AsyncWriteExt + Unpin>(w: &mut W, r: &Response) -> io::Result<()> {
    write_line(w, &serde_json::to_value(r)?).await?;
    w.shutdown().await
}

async fn write_line<W: AsyncWriteExt + Unpin>(w: &mut W, v: &serde_json::Value) -> io::Result<()> {
    let mut line = serde_json::to_string(v)?;
    line.push('\n');
    w.write_all(line.as_bytes()).await?;
    w.flush().await
}

/// Token comparison whose time does not depend on where the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A pipe instance only the current user can open.
fn create(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let sd = UserOnlyDescriptor::new()?;
    let mut sa = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    // SAFETY: `sa` and the descriptor it points at outlive the call; Windows copies them.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, std::ptr::from_mut(&mut sa).cast())
    }
}

/// A security descriptor whose DACL grants access to the current user only.
struct UserOnlyDescriptor(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR);

impl UserOnlyDescriptor {
    fn new() -> io::Result<Self> {
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        let sddl: Vec<u16> = format!("D:P(A;;GA;;;{})", current_user_sid()?)
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let mut sd = std::ptr::null_mut();
        // SAFETY: NUL-terminated SDDL and a valid out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(sd))
    }
}

impl Drop for UserOnlyDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
    }
}

/// `S-1-5-21-...` of the user running SnLauncher.
fn current_user_sid() -> io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let mut token = std::ptr::null_mut();
    // SAFETY: pseudo handle of this process and a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0u32;
    // SAFETY: size query with a null buffer.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
    // u64 storage keeps TOKEN_USER (pointer-aligned) correctly aligned.
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    // SAFETY: buffer of at least `len` bytes.
    let ok =
        unsafe { GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len) };
    // SAFETY: token handle opened above, closed once.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetTokenInformation(TokenUser) filled the buffer with a TOKEN_USER.
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    let mut wide = std::ptr::null_mut();
    // SAFETY: SID from the token, valid out pointer.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut wide) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: NUL-terminated string allocated by ConvertSidToStringSidW.
    let sid = unsafe {
        let n = (0..).take_while(|&i| *wide.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(wide, n))
    };
    // SAFETY: allocated by ConvertSidToStringSidW.
    unsafe { LocalFree(wide.cast()) };
    Ok(sid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_are_found_by_their_jar_name_on_or_off() {
        let m = |file: &str, id: &str| crate::mods::ModView {
            file: file.into(),
            enabled: !file.ends_with(".disabled"),
            id: Some(id.into()),
            name: Some(id.to_uppercase()),
            version: None,
            description: None,
            size: 0,
            warnings: Vec::new(),
        };
        let list = [
            m("example-1.0.jar.disabled", "example"),
            m("Other.jar", "other"),
        ];
        for w in [
            "example-1.0.jar",
            "EXAMPLE-1.0.JAR",
            "example-1.0",
            "example-1.0.jar.disabled",
            "example",
        ] {
            assert_eq!(
                pick_mod(&list, w).unwrap(),
                "example-1.0.jar.disabled",
                "{w}"
            );
        }
        assert_eq!(pick_mod(&list, "other.jar").unwrap(), "Other.jar");
        assert!(pick_mod(&list, "missing").is_err());
    }

    #[test]
    fn names_must_be_unambiguous() {
        let inst = |id: &str, name: &str| crate::instances::Instance {
            uid: format!("uid-{id}"),
            id: id.into(),
            name: name.into(),
            version: "1.21.11".into(),
            ram_mb: 4096,
            isolated: false,
            account: None,
            width: 1280,
            height: 720,
            created_at: 0,
            server: None,
            preset: None,
        };
        let list = [
            inst("test-gens", "Test Gens"),
            inst("test-gens-2", "Test Gens"),
            inst("principal", "Principal"),
        ];
        assert_eq!(pick(&list, "principal").unwrap(), "principal");
        assert_eq!(pick(&list, "test-gens-2").unwrap(), "test-gens-2");
        let err = pick(&list, "test gens").unwrap_err();
        assert!(err.contains("test-gens, test-gens-2"), "{err}");
        assert!(pick(&list, "nope").is_err());
    }

    #[test]
    fn tokens_compare_by_value() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
    }

    #[test]
    fn the_user_sid_is_read() {
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        UserOnlyDescriptor::new().unwrap();
    }

    #[tokio::test]
    async fn a_user_only_pipe_accepts_its_owner() {
        let name = format!(r"\\.\pipe\snl-test-{}", uuid::Uuid::new_v4().simple());
        let server = create(&name, true).unwrap();
        let client = tokio::net::windows::named_pipe::ClientOptions::new().open(&name);
        assert!(client.is_ok(), "{:?}", client.err());
        server.connect().await.unwrap();
    }
}
