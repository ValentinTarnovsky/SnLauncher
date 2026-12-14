//! SnLauncher core: launches Lunar Client's Minecraft without the official launcher.

pub mod download;
pub mod error;
pub mod isolation;
pub mod launch;
pub mod lock;
pub mod lunar;
pub mod natives;
pub mod paths;
pub mod procs;
pub mod runner;
pub mod signature;
pub mod store;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .run(tauri::generate_context!())
        .expect("error while running SnLauncher");
}
