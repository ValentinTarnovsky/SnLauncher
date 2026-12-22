//! Tauri commands: thin wrappers over `Service`. Blocking work runs off the main thread so the
//! window never freezes.

use crate::appwin;
use crate::download::{OnProgress, Progress};
use crate::error::Error;
use crate::guard;
use crate::runner::Started;
use crate::service::{CloseWait, Service, StopOutcome, throttled};
use crate::settings::Settings;
use serde::Serialize;
use snl_protocol::{AppView, ClientRef, InstanceDraft, InstanceView, PresetDraft, PresetView};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

type Svc<'a> = State<'a, Arc<Service>>;

/// An error as the UI gets it: a stable `code` to react to (offer to open Lunar, for
/// example) and the message to show.
#[derive(Debug, Clone, Serialize)]
pub struct UiError {
    pub code: &'static str,
    pub message: String,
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
    rev: u64,
    draft: InstanceDraft,
) -> Res<InstanceView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.update(&id, &uid, rev, &draft)?)).await
}

#[tauri::command]
pub async fn delete_instance(svc: Svc<'_>, id: String, uid: String) -> Res<()> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.delete(&id, &uid)?)).await
}

#[derive(Debug, Clone, Serialize)]
struct ProgressEvent {
    instance_id: String,
    /// One id per launch attempt, so the window never mixes two attempts on one card.
    attempt: String,
    stage: &'static str,
    done: usize,
    total: usize,
}

#[derive(Debug, Serialize)]
pub struct Launched {
    pid: u32,
    account: String,
}

#[derive(Debug, Clone, Serialize)]
struct FinishedEvent {
    instance_id: String,
    attempt: String,
    error: Option<UiError>,
}

/// Launches an instance for the UI or the CLI alike: progress and the end of the launch reach
/// the window as events (so a launch started from `snl` shows on its card too), and `sink`
/// gets every progress update unthrottled. `uid`: the instance the caller saw, when it saw one.
pub(crate) async fn launch_with_events(
    app: &AppHandle,
    svc: Arc<Service>,
    id: String,
    uid: Option<String>,
    server: Option<String>,
    sink: Option<Box<dyn Fn(Progress) + Send + Sync>>,
) -> Res<Started> {
    let ui = app.clone();
    let ev_id = id.clone();
    let attempt = uuid::Uuid::new_v4().simple().to_string();
    let ev_attempt = attempt.clone();
    let to_ui = throttled(move |p| {
        let _ = ui.emit(
            "launch-progress",
            ProgressEvent {
                instance_id: ev_id.clone(),
                attempt: ev_attempt.clone(),
                stage: p.stage,
                done: p.done,
                total: p.total,
            },
        );
    });
    svc.launch_began(&id, &attempt);
    let (listed, seen, seen_attempt) = (svc.clone(), svc.clone(), attempt.clone());
    let on: OnProgress = Arc::new(move |p: Progress| {
        // A download cut short can still report after the launch ended.
        if !seen.launch_progress(&seen_attempt, p) {
            return;
        }
        if let Some(sink) = &sink {
            sink(p);
        }
        to_ui(p);
    });
    let launch_id = id.clone();
    // Preparing hashes and extracts files: give it a worker thread with its own runtime
    // instead of tying up the async workers.
    let result = blocking(move || {
        tauri::async_runtime::block_on(async move {
            svc.launch(&launch_id, uid.as_deref(), server.as_deref(), on)
                .await
        })
        .map_err(UiError::from)
    })
    .await;
    listed.launch_ended(&attempt);
    if let Ok(Started {
        cap_failed: Some(why),
        ..
    }) = &result
    {
        appwin::notify(
            app,
            "Este cliente no tiene tope de memoria",
            &format!("Windows no dejó ponerle el tope ({why}). Los avisos del guardián siguen."),
        );
    }
    let _ = app.emit(
        "launch-finished",
        FinishedEvent {
            instance_id: id,
            attempt,
            error: result.as_ref().err().cloned(),
        },
    );
    result
}

#[tauri::command]
pub async fn launch_instance(
    app: AppHandle,
    svc: Svc<'_>,
    id: String,
    uid: String,
) -> Res<Launched> {
    let started = launch_with_events(&app, svc.inner().clone(), id, Some(uid), None, None).await?;
    Ok(Launched {
        pid: started.pid,
        account: started.account,
    })
}

/// `client`: the one the window meant; another one started since is never touched.
#[tauri::command]
pub async fn stop_instance(
    svc: Svc<'_>,
    id: String,
    force: bool,
    client: ClientRef,
) -> Res<StopOutcome> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.stop(&id, force, Some(client))?)).await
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

/// Opens the instance's game output in the default text editor.
#[tauri::command]
pub async fn open_log(svc: Svc<'_>, id: String) -> Res<()> {
    let file = svc.log_file(&id)?;
    if !file.is_file() {
        return Err(UiError {
            code: "error",
            message: "Todavía no hay log: se crea la primera vez que la abrís.".into(),
        });
    }
    // A copy with tokens hidden (the same filter as `snl logs`), never the raw output.
    let s = svc.inner().clone();
    let view = blocking(move || Ok(s.log_view(&id)?)).await?;
    tauri_plugin_opener::open_path(view, None::<&str>).map_err(|e| UiError {
        code: "error",
        message: format!("No pude abrir el log: {e}"),
    })
}

/// Closes a client of the official Lunar launcher (`pid` and `started_at` as the window saw
/// it: another process is never touched).
#[tauri::command]
pub async fn stop_official(
    svc: Svc<'_>,
    pid: u32,
    started_at: u64,
    force: bool,
) -> Res<StopOutcome> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.stop_official(pid, started_at, force)?)).await
}

#[tauri::command]
pub async fn list_mods(svc: Svc<'_>, id: String) -> Res<crate::service::ModsView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.mods(&id)?)).await
}

#[tauri::command]
pub async fn set_mod(svc: Svc<'_>, id: String, file: String, on: bool) -> Res<String> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.set_mod(&id, &file, on)?)).await
}

/// Copies the dropped `.jar` files into the instance's mods.
#[tauri::command]
pub async fn add_mods(svc: Svc<'_>, id: String, paths: Vec<String>) -> Res<crate::mods::Added> {
    let s = svc.inner().clone();
    let files: Vec<std::path::PathBuf> = paths.into_iter().map(Into::into).collect();
    blocking(move || Ok(s.add_mods(&id, &files)?)).await
}

#[tauri::command]
pub async fn open_mods_folder(svc: Svc<'_>, id: String) -> Res<()> {
    let s = svc.inner().clone();
    let dir = blocking(move || {
        let (_, dir) = s.mods_dir(&id)?;
        std::fs::create_dir_all(&dir).map_err(crate::error::Error::from)?;
        Ok(dir)
    })
    .await?;
    tauri_plugin_opener::open_path(dir, None::<&str>).map_err(|e| UiError {
        code: "error",
        message: format!("No pude abrir la carpeta: {e}"),
    })
}

/// A newer SnLauncher on GitHub, signed with the release key.
#[derive(Debug, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub notes: Option<String>,
}

fn update_error(e: impl std::fmt::Display) -> UiError {
    UiError {
        code: "error",
        message: format!("No pude buscar actualizaciones: {e}"),
    }
}

/// `None` when this is the newest version (and always in a development build).
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Res<Option<UpdateInfo>> {
    if !installed_build() {
        return Ok(None);
    }
    let found = find_update(&app).await?;
    Ok(found.map(|u| UpdateInfo {
        version: u.version.clone(),
        notes: u.body.clone(),
    }))
}

/// The update being installed now.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateStatus {
    version: String,
    done: u64,
    total: Option<u64>,
}

/// Kept here and not only sent as events: a window opened meanwhile asks for it.
static UPDATE: std::sync::Mutex<Option<UpdateStatus>> = std::sync::Mutex::new(None);

fn update_now() -> std::sync::MutexGuard<'static, Option<UpdateStatus>> {
    UPDATE.lock().unwrap_or_else(|e| e.into_inner())
}

#[tauri::command]
pub fn update_status() -> Option<UpdateStatus> {
    update_now().clone()
}

/// Whether the installer put this copy here (see `installed_build`).
#[tauri::command]
pub fn installed_copy() -> bool {
    installed_build()
}

/// Only a copy the installer put on disk updates itself: the update IS that installer, so a
/// portable copy (or a development build) would get a second, installed SnLauncher instead.
use crate::installed_build;

/// One update at a time, across windows (closing to the tray drops the window, not the work).
static UPDATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// GitHub's answer to "is there a new version?" and the whole installer download, bounded:
/// a stalled connection ends in an error the banner shows, never in a button stuck forever.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

async fn find_update(app: &AppHandle) -> Res<Option<tauri_plugin_updater::Update>> {
    use tauri_plugin_updater::UpdaterExt;
    let updater = app
        .updater_builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(update_error)?;
    tokio::time::timeout(CHECK_TIMEOUT, updater.check())
        .await
        .map_err(|_| update_error("GitHub no respondió a tiempo"))?
        .map_err(update_error)
}

/// Downloads the update, checks its signature, runs the installer and restarts SnLauncher.
/// Open Minecraft clients keep running (they are separate processes). `false` when there is
/// nothing to install (the release was withdrawn since the check, or this is no installed copy).
/// `version`: the one the window offers, shown until GitHub answers again.
#[tauri::command]
pub async fn install_update(app: AppHandle, version: String) -> Res<bool> {
    use std::sync::atomic::Ordering;
    if !installed_build() {
        return Ok(false);
    }
    if UPDATING.swap(true, Ordering::SeqCst) {
        return Err(UiError {
            code: "error",
            message:
                "La actualización ya se está bajando: SnLauncher se reinicia solo al terminar."
                    .into(),
        });
    }
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            update_now().take();
            UPDATING.store(false, Ordering::SeqCst);
        }
    }
    let _done = Done;
    *update_now() = Some(UpdateStatus {
        version,
        done: 0,
        total: None,
    });
    let result = download_and_install(&app).await;
    if let Ok(true) = result {
        app.restart();
    }
    // For a window opened since: the one that asked may be gone.
    update_now().take();
    let _ = app.emit("update-ended", result.as_ref().err().cloned());
    result
}

async fn download_and_install(app: &AppHandle) -> Res<bool> {
    let Some(update) = find_update(app).await? else {
        return Ok(false);
    };
    let ui = app.clone();
    let mut status = UpdateStatus {
        version: update.version.clone(),
        done: 0,
        total: None,
    };
    *update_now() = Some(status.clone());
    update
        .download_and_install(
            move |chunk, total| {
                status.done += chunk as u64;
                status.total = total;
                *update_now() = Some(status.clone());
                let _ = ui.emit("update-progress", status.clone());
            },
            || {},
        )
        .await
        .map_err(|e| UiError {
            code: "error",
            message: format!("No pude instalar la actualización: {e}"),
        })?;
    Ok(true)
}

#[tauri::command]
pub async fn skill_status() -> Res<Vec<crate::skill::Status>> {
    Ok(crate::skill::status(env!("CARGO_PKG_VERSION")))
}

/// Installs (`on`) or removes the agent skill stub for `target` (`claude` or `codex`).
#[tauri::command]
pub async fn set_skill(target: String, on: bool) -> Res<crate::skill::State> {
    let t = crate::skill::Target::parse(&target)?;
    blocking(move || Ok(crate::skill::set(t, on, env!("CARGO_PKG_VERSION"))?)).await
}

#[tauri::command]
pub async fn get_settings(svc: Svc<'_>) -> Res<Settings> {
    Ok(svc.settings())
}

#[tauri::command]
pub async fn save_settings(svc: Svc<'_>, settings: Settings) -> Res<Settings> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.save_settings(settings)?)).await
}

/// What a restart came to.
#[derive(Debug, Serialize)]
pub struct Restarted {
    /// `restarted`; `needs_force` when the client did not close on its own; `replaced` when
    /// the client meant is gone and another one of the instance runs (left alone).
    pub outcome: &'static str,
    pub pid: Option<u32>,
    pub account: Option<String>,
}

/// Closes the client (waiting for Minecraft to save) and starts it again. Shared by the window,
/// the popup and `snl restart`.
pub(crate) async fn restart_with_events(
    app: &AppHandle,
    svc: Arc<Service>,
    id: String,
    uid: Option<String>,
    force: bool,
    expected: Option<ClientRef>,
    sink: Option<Box<dyn Fn(Progress) + Send + Sync>>,
) -> Res<Restarted> {
    let s = svc.clone();
    let (close_id, close_uid) = (id.clone(), uid.clone());
    let wait =
        blocking(move || Ok(s.close_and_wait(&close_id, close_uid.as_deref(), force, expected)?))
            .await?;
    let outcome = match wait {
        CloseWait::Closed => None,
        CloseWait::NeedsForce => Some("needs_force"),
        CloseWait::Replaced => Some("replaced"),
    };
    if let Some(outcome) = outcome {
        return Ok(Restarted {
            outcome,
            pid: None,
            account: None,
        });
    }
    let started = launch_with_events(app, svc, id, uid, None, sink).await?;
    Ok(Restarted {
        outcome: "restarted",
        pid: Some(started.pid),
        account: Some(started.account),
    })
}

/// `client`: the one the window meant; another one started since is never touched.
#[tauri::command]
pub async fn restart_instance(
    app: AppHandle,
    svc: Svc<'_>,
    id: String,
    uid: String,
    force: bool,
    client: ClientRef,
) -> Res<Restarted> {
    let svc = svc.inner().clone();
    restart_with_events(&app, svc, id, Some(uid), force, Some(client), None).await
}

#[tauri::command]
pub async fn create_preset(svc: Svc<'_>, draft: PresetDraft) -> Res<PresetView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.create_preset(&draft)?)).await
}

#[tauri::command]
pub async fn update_preset(
    svc: Svc<'_>,
    id: String,
    uid: String,
    draft: PresetDraft,
) -> Res<PresetView> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.update_preset(&id, &uid, &draft)?)).await
}

#[tauri::command]
pub async fn delete_preset(svc: Svc<'_>, id: String, uid: String) -> Res<()> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.delete_preset(&id, &uid)?)).await
}

/// How one client of a preset run went.
#[derive(Debug, Serialize)]
pub struct SlotRun {
    pub instance_id: String,
    /// `started`, `running` (it was open already) or `error`.
    pub outcome: &'static str,
    pub pid: Option<u32>,
    pub account: Option<String>,
    pub error: Option<UiError>,
}

#[derive(Debug, Serialize)]
pub struct PresetRun {
    pub preset: String,
    pub name: String,
    pub slots: Vec<SlotRun>,
}

/// How long a preset run keeps arranging windows that show up.
const ARRANGE_FOR: std::time::Duration = std::time::Duration::from_secs(300);

/// "Abrir todo": starts every client of the preset that is not open yet, all at once (each
/// with the usual progress events), and puts their windows in a grid as they show up.
/// Returns once every launch has its process (or failed).
pub(crate) async fn run_preset_with_events(
    app: &AppHandle,
    svc: Arc<Service>,
    wanted: String,
) -> Res<PresetRun> {
    let s = svc.clone();
    let (preset, ids) = blocking(move || Ok(s.prepare_preset(&wanted)?)).await?;
    let s = svc.clone();
    let open = blocking(move || Ok(crate::procs::running_instances(s.app_dir()))).await?;
    let starting: Arc<std::sync::Mutex<std::collections::HashSet<String>>> =
        Arc::new(std::sync::Mutex::new(
            ids.iter()
                .filter(|i| !open.contains_key(*i))
                .cloned()
                .collect(),
        ));
    if ids.len() > 1 {
        let (s, p, st) = (svc.clone(), preset.clone(), starting.clone());
        std::thread::spawn(move || {
            s.arrange(&p, ARRANGE_FOR, &|id| {
                st.lock().unwrap_or_else(|e| e.into_inner()).contains(id)
            })
        });
    }
    let mut tasks = Vec::new();
    for id in &ids {
        if let Some(r) = open.get(id) {
            tasks.push((id.clone(), None, Some(r.pid)));
            continue;
        }
        let (app, svc, id2, st) = (app.clone(), svc.clone(), id.clone(), starting.clone());
        let task = tauri::async_runtime::spawn(async move {
            let r = launch_with_events(&app, svc, id2.clone(), None, None, None).await;
            // A started client stays "starting" until the arranger sees it running, so it is
            // never missed between two looks at the processes.
            if r.is_err() {
                st.lock().unwrap_or_else(|e| e.into_inner()).remove(&id2);
            }
            r
        });
        tasks.push((id.clone(), Some(task), None));
    }
    let mut slots = Vec::new();
    for (instance_id, task, open_pid) in tasks {
        let slot = match task {
            None => SlotRun {
                instance_id,
                outcome: "running",
                pid: open_pid,
                account: None,
                error: None,
            },
            Some(t) => match t.await {
                Ok(Ok(started)) => SlotRun {
                    instance_id,
                    outcome: "started",
                    pid: Some(started.pid),
                    account: Some(started.account),
                    error: None,
                },
                Ok(Err(e)) => SlotRun {
                    instance_id,
                    outcome: "error",
                    pid: None,
                    account: None,
                    error: Some(e),
                },
                Err(e) => SlotRun {
                    instance_id,
                    outcome: "error",
                    pid: None,
                    account: None,
                    error: Some(UiError {
                        code: "error",
                        message: e.to_string(),
                    }),
                },
            },
        };
        slots.push(slot);
    }
    Ok(PresetRun {
        preset: preset.id,
        name: preset.name,
        slots,
    })
}

#[tauri::command]
pub async fn run_preset(app: AppHandle, svc: Svc<'_>, id: String) -> Res<PresetRun> {
    run_preset_with_events(&app, svc.inner().clone(), id).await
}

/// "Cerrar todo": asks every open client of the preset to close, or ends them with `force`.
#[tauri::command]
pub async fn stop_preset(
    svc: Svc<'_>,
    id: String,
    force: bool,
) -> Res<Vec<crate::service::SlotStop>> {
    let s = svc.inner().clone();
    blocking(move || Ok(s.stop_preset(&id, force)?)).await
}

/// Puts the preset's open client windows back in their grid; returns how many it placed.
#[tauri::command]
pub async fn arrange_preset(svc: Svc<'_>, id: String) -> Res<usize> {
    let s = svc.inner().clone();
    blocking(move || {
        let p = s.find_preset(&id)?;
        Ok(s.arrange(&p, std::time::Duration::from_secs(8), &|_| false))
    })
    .await
}

#[tauri::command]
pub async fn guard_alert(svc: Svc<'_>) -> Res<Option<guard::Alert>> {
    Ok(svc.guard_alert())
}

/// The popup's answer to alert `id`: `restart`, `force`, `reopen`, `snooze` (10 min),
/// `ignore` (1 h) or `dismiss`. An answer to an alert that is no longer current does nothing.
#[tauri::command]
pub async fn guard_action(app: AppHandle, svc: Svc<'_>, id: u64, action: String) -> Res<()> {
    let s = svc.inner().clone();
    let alert = s.guard().answer(id);
    // An answer to an older alert leaves the popup alone: it shows a newer one.
    let Some(alert) = alert else {
        return Ok(());
    };
    appwin::close_guard(&app);
    let now = std::time::Instant::now();
    match action.as_str() {
        "snooze" => s.guard().quiet(&alert, guard::SNOOZE, now),
        "ignore" => s.guard().quiet(&alert, guard::IGNORE, now),
        "dismiss" => {}
        "restart" | "force" | "reopen" => {
            let force = action == "force";
            tauri::async_runtime::spawn(async move {
                let id = alert.instance_id.clone();
                // The instance the alert is about, never one that took its id since.
                let uid = Some(alert.instance_uid.clone());
                let result = if alert.kind == "capped" {
                    launch_with_events(&app, s.clone(), id, uid, None, None)
                        .await
                        .map(|_| None)
                } else {
                    let expected = Some(crate::service::client_ref(alert.pid, alert.created));
                    restart_with_events(&app, s.clone(), id, uid, force, expected, None)
                        .await
                        .map(|r| (r.outcome == "needs_force").then_some(()))
                };
                match result {
                    Ok(Some(())) => {
                        let shown = s.guard().raise(guard::Alert {
                            kind: "needs_force",
                            ..alert
                        });
                        // Another alert is showing: this one opens the popup after it.
                        if shown {
                            appwin::open_guard(&app);
                        }
                    }
                    Ok(None) => {}
                    Err(e) => appwin::notify(&app, "No pude abrir el cliente", &e.message),
                }
            });
        }
        other => {
            return Err(UiError {
                code: "error",
                message: format!("Acción desconocida: {other}."),
            });
        }
    }
    Ok(())
}
