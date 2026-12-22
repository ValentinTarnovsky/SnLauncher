//! SnLauncher core: launches Lunar Client's Minecraft without the official launcher.

mod appwin;
mod autostart;
pub mod cleanup;
mod cli_install;
mod commands;
mod ctl;
pub mod download;
pub mod error;
pub mod guard;
pub mod instances;
pub mod isolation;
pub mod job;
pub mod launch;
pub mod lock;
pub mod lunar;
pub mod mods;
pub mod natives;
pub mod paths;
pub mod presets;
pub mod procs;
pub mod runner;
pub mod service;
pub mod settings;
pub mod signature;
pub mod skill;
pub mod store;
pub mod window;

/// Started by `snl` or at Windows startup: tray only, no window.
pub const HIDDEN_ARG: &str = "--hidden";

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let hidden = std::env::args().any(|a| a == HIDDEN_ARG);
    let app_dir = snl_protocol::app_data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from(snl_protocol::APP_DIR_NAME));
    let cli_dir = app_dir.clone();
    let versions_dir = app_dir.clone();
    let service = std::sync::Arc::new(service::Service::new(app_dir));
    let ctl_service = service.clone();
    let guard_service = service.clone();
    let disk_service = service.clone();
    let exit_service = service.clone();
    let runtime_file = std::sync::Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let runtime_slot = runtime_file.clone();
    let app = tauri::Builder::default()
        // First: a second SnLauncher only brings this one to the front.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if !args.iter().any(|a| a == HIDDEN_ARG) {
                appwin::show_main(app);
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(service)
        .setup(move |app| {
            // Packaged builds (installer, portable zip) ship snl.exe next to the app: put it on
            // the PATH. Here, after the single-instance check, so a second launcher that is
            // about to exit never swaps it. Never from `tauri dev` or a plain cargo build.
            if !tauri::is_dev() {
                std::thread::spawn(move || {
                    cli_install::ensure(&cli_dir);
                    skill::refresh(env!("CARGO_PKG_VERSION"));
                });
            }
            // Without the pipe the app still works; only `snl` cannot reach it.
            match ctl::start(app.handle().clone(), ctl_service) {
                Ok(path) => *runtime_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(path),
                Err(e) => eprintln!("snl control pipe unavailable: {e}"),
            }
            // Lunar's version list: now, then every 6 hours (a failure keeps the saved one).
            tauri::async_runtime::spawn(async move {
                loop {
                    let id = lunar::install::LunarInstall::detect()
                        .map(|li| li.installation_id())
                        .unwrap_or_else(|| uuid::Uuid::nil().to_string());
                    if let Err(e) = lunar::versions::refresh(&versions_dir, &id).await {
                        eprintln!("version list not refreshed: {e}");
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(6 * 3600)).await;
                }
            });
            // Old game builds pile up fast: cleared once things are quiet, then twice a day.
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(3 * 60));
                loop {
                    match disk_service.free_disk() {
                        Ok(f) if f.items > 0 => {
                            eprintln!("freed {} MB ({} items)", f.bytes >> 20, f.items)
                        }
                        Ok(_) => {}
                        Err(e) => eprintln!("disk cleanup stopped: {e}"),
                    }
                    std::thread::sleep(std::time::Duration::from_secs(12 * 3600));
                }
            });
            // Arrancar con Windows follows the setting, and the exe's current folder.
            if let Err(e) = autostart::apply(guard_service.settings().start_with_windows) {
                eprintln!("start with Windows not applied: {e}");
            }
            appwin::tray(app.handle())?;
            if !hidden {
                appwin::show_main(app.handle());
            }
            // The RAM guardian watches with or without a window.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(guard::TICK);
                    for action in guard_service.tick() {
                        match action {
                            guard::Action::Notify { title, body } => {
                                appwin::notify(&handle, &title, &body)
                            }
                            guard::Action::Popup(_) => appwin::open_guard(&handle),
                            guard::Action::ClosePopup => appwin::close_guard(&handle),
                        }
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_view,
            commands::create_instance,
            commands::update_instance,
            commands::delete_instance,
            commands::launch_instance,
            commands::stop_instance,
            commands::open_official_launcher,
            commands::open_instance_folder,
            commands::get_settings,
            commands::save_settings,
            commands::restart_instance,
            commands::guard_alert,
            commands::guard_action,
            commands::create_preset,
            commands::update_preset,
            commands::delete_preset,
            commands::run_preset,
            commands::stop_preset,
            commands::arrange_preset,
            commands::open_log,
            commands::stop_official,
            commands::skill_status,
            commands::set_skill,
            commands::list_mods,
            commands::set_mod,
            commands::add_mods,
            commands::open_mods_folder,
            commands::check_update,
            commands::install_update,
            commands::update_status,
            commands::installed_copy,
        ])
        .build(tauri::generate_context!())
        .expect("error while building SnLauncher");
    // The window that closed last: closing the guardian's popup never quits SnLauncher (it
    // may be the only window of one started hidden, with a restart still on its way).
    let mut last_closed = String::new();
    // The main window was closed to quit (close to tray off): the popup closing last then
    // quits too.
    let mut quitting = false;
    app.run(move |app, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } => {
            if label == appwin::MAIN {
                quitting = !exit_service.settings().close_to_tray;
            }
            last_closed = label;
        }
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Focused(true),
            ..
        } if label == appwin::MAIN => quitting = false,
        tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } if last_closed == appwin::GUARD && !quitting => api.prevent_exit(),
        // The last window closed (not "Salir" from the tray): keep watching from the tray.
        tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } if exit_service.settings().close_to_tray => {
            api.prevent_exit();
            let mut s = exit_service.settings();
            if !s.tray_hint_shown {
                s.tray_hint_shown = true;
                let _ = exit_service.save_settings(s);
                appwin::notify(
                    app,
                    "SnLauncher sigue en la bandeja",
                    "Vigila la memoria de tus clientes. Para cerrarlo del todo: clic derecho en el ícono, Salir.",
                );
            }
        }
        tauri::RunEvent::Exit => {
            if let Some(path) = runtime_file
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                ctl::stop(path);
            }
        }
        _ => {}
    });
}

/// A copy the installer put on disk (it leaves its `uninstall.exe` next to the exe; the portable
/// zip has none). Only such a copy updates itself or owns "Arrancar con Windows": a portable or
/// development copy shares the settings, and would otherwise take them over.
pub fn installed_build() -> bool {
    !tauri::is_dev()
        && std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("uninstall.exe").is_file()))
            .unwrap_or(false)
}

/// Run by the uninstaller (`snlauncher.exe --uninstall-cli`): takes `snl` off the PATH when
/// this installation put it there.
pub fn uninstall_cli() {
    if let Some(dir) = snl_protocol::app_data_dir() {
        cli_install::remove(&dir);
    }
    // Arrancar con Windows: only the value this installation wrote (the app puts it back on
    // its next start if it is only being updated).
    if let Ok(exe) = std::env::current_exe()
        && autostart::read().ok().flatten() == Some(autostart::command(&exe))
    {
        let _ = autostart::set(false, &exe);
    }
}
