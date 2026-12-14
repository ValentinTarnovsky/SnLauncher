//! Tauri commands: thin wrappers over `Service`. Blocking work runs off the main thread so the
//! window never freezes.

use crate::error::Error;
use crate::service::{Service, StopOutcome, throttled};
use serde::Serialize;
use snl_protocol::{AppView, InstanceDraft, InstanceView};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

type Svc<'a> = State<'a, Arc<Service>>;

/// An error as the UI gets it: a stable `code` to react to (offer to open Lunar, for
/// example) and the message to show.
#[derive(Debug, Serialize)]
pub struct UiError {
    code: &'static str,
    message: String,
}

impl From<Error> for UiError {
    fn from(e: Error) -> Self {
        let code = match &e {
            Error::SessionExpired(_) | Error::AccountExpired(_) => "session_expired",
            Error::LunarNotFound => "lunar_not_found",
            Error::NoAccount => "no_account",
            Error::MissingFiles { .. } => "missing_files",
            _ => "error",
        };
        Self {
            code,
            message: e.to_string(),
        }
    }
}

type Res<T> = Result<T, UiError>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| UiError {
            code: "error",
            message: format!("Tarea interrumpida: {e}"),
        })?
}

#[tauri::command]
pub async fn app_view(svc: Svc<'_>) -> Res<AppView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.snapshot())).await
}

#[tauri::command]
pub async fn create_instance(svc: Svc<'_>, draft: InstanceDraft) -> Res<InstanceView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.create(&draft)?)).await
}

#[tauri::command]
pub async fn update_instance(
    svc: Svc<'_>,
    id: String,
    uid: String,
    draft: InstanceDraft,
) -> Res<InstanceView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.update(&id, &uid, &draft)?)).await
}

#[tauri::command]
pub async fn delete_instance(svc: Svc<'_>, id: String, uid: String) -> Res<()> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.delete(&id, &uid)?)).await
}

#[derive(Debug, Clone, Serialize)]
struct ProgressEvent {
    instance_id: String,
    stage: &'static str,
    done: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
pub struct Launched {
    pid: u32,
    account: String,
}

#[tauri::command]
pub async fn launch_instance(app: AppHandle, svc: Svc<'_>, id: String) -> Res<Launched> {
    let s = svc.inner().clone();
    let ev_id = id.clone();
    let on = throttled(move |p| {
        let _ = app.emit(
            "launch-progress",
            ProgressEvent {
                instance_id: ev_id.clone(),
                stage: p.stage,
                done: p.done,
                total: p.total,
            },
        );
    });
    // Preparing hashes and extracts files: give it a worker thread with its own runtime
    // instead of tying up the async workers.
    let started = blocking(move || {
        tauri::async_runtime::block_on(async move { s.launch(&id, on).await })
            .map_err(UiError::from)
    })
    .await?;
    Ok(Launched {
        pid: started.pid,
        account: started.account,
    })
}

/// `pid`: the client the window meant; another one started since is never touched.
#[tauri::command]
pub async fn stop_instance(
    svc: Svc<'_>,
    id: String,
    force: bool,
    pid: Option<u32>,
) -> Res<StopOutcome> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.stop(&id, force, pid)?)).await
}

#[tauri::command]
pub async fn open_official_launcher(svc: Svc<'_>) -> Res<()> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.open_official_launcher()?)).await
}

/// Opens the instance's folder (logs, mods, data) in the Explorer.
#[tauri::command]
pub async fn open_instance_folder(svc: Svc<'_>, id: String) -> Res<()> {
    let dir = svc
        .app_dir()
        .join("instances")
        .join(crate::paths::check_id(&id)?);
    if !dir.is_dir() {
        return Err(Error::UnknownInstance(id).into());
    }
    tauri_plugin_opener::open_path(dir, None::<&str>).map_err(|e| UiError {
        code: "error",
        message: format!("No pude abrir la carpeta: {e}"),
    })
}
