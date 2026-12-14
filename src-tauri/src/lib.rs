//! SnLauncher core: launches Lunar Client's Minecraft without the official launcher.

mod cli_install;
mod commands;
mod ctl;
pub mod download;
pub mod error;
pub mod instances;
pub mod isolation;
pub mod launch;
pub mod lock;
pub mod lunar;
pub mod natives;
pub mod paths;
pub mod procs;
pub mod runner;
pub mod service;
pub mod signature;
pub mod store;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use tauri::Manager;
    let app_dir = snl_protocol::app_data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from(snl_protocol::APP_DIR_NAME));
    let cli_dir = app_dir.clone();
    let service = std::sync::Arc::new(service::Service::new(app_dir));
    let ctl_service = service.clone();
    let runtime_file = std::sync::Arc::new(std::sync::Mutex::new(None::<std::path::PathBuf>));
    let runtime_slot = runtime_file.clone();
    let app = tauri::Builder::default()
        // First: a second SnLauncher only brings this one to the front.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .manage(service)
        .setup(move |app| {
            // Packaged builds (installer, portable zip) ship snl.exe next to the app: put it on
            // the PATH. Here, after the single-instance check, so a second launcher that is
            // about to exit never swaps it. Never from `tauri dev` or a plain cargo build.
            if !tauri::is_dev() {
                std::thread::spawn(move || cli_install::ensure(&cli_dir));
            }
            // Without the pipe the app still works; only `snl` cannot reach it.
            match ctl::start(app.handle().clone(), ctl_service) {
                Ok(path) => *runtime_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(path),
                Err(e) => eprintln!("snl control pipe unavailable: {e}"),
            }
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
        ])
        .build(tauri::generate_context!())
        .expect("error while building SnLauncher");
    app.run(move |_, event| {
        if let tauri::RunEvent::Exit = event
            && let Some(path) = runtime_file
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
        {
            ctl::stop(path);
        }
    });
}

/// Run by the uninstaller (`snlauncher.exe --uninstall-cli`): takes `snl` off the PATH when
/// this installation put it there.
pub fn uninstall_cli() {
    if let Some(dir) = snl_protocol::app_data_dir() {
        cli_install::remove(&dir);
    }
}
