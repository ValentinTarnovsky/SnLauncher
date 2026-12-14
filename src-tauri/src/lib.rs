//! SnLauncher core: launches Lunar Client's Minecraft without the official launcher.

mod commands;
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
    let app_dir = snl_protocol::app_data_dir()
        .unwrap_or_else(|| std::path::PathBuf::from(snl_protocol::APP_DIR_NAME));
    let service = std::sync::Arc::new(service::Service::new(app_dir));
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(service)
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
        .run(tauri::generate_context!())
        .expect("error while running SnLauncher");
}
