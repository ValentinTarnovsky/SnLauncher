//! Types shared by SnLauncher (the app) and `snl` (the CLI).
//!
//! The app serves these over a local named pipe; the CLI and any agent read them. Nothing here
//! ever carries an access or refresh token.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Product folder name under `%APPDATA%`.
pub const APP_DIR_NAME: &str = "SnLauncher";
/// File in the app data dir that tells the CLI where the running app listens.
pub const RUNTIME_FILE: &str = "runtime.json";
/// File in the app data dir with the path of the app executable, so the CLI can start it.
pub const APP_PATH_FILE: &str = "app-path.txt";

/// `%APPDATA%\SnLauncher`, or `None` when `APPDATA` is not set.
pub fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join(APP_DIR_NAME))
}

/// Written by the app at start, removed at exit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeFile {
    /// Full named pipe path, e.g. `\\.\pipe\snlauncher-ctl-<random>`.
    pub pipe: String,
    /// Bearer token every request must carry.
    pub token: String,
    pub pid: u32,
    pub version: String,
}

/// One request: a single JSON line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub token: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// One response: a single JSON line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(result: serde_json::Value) -> Self {
        Self {
            ok: true,
            result: Some(result),
            error: None,
        }
    }
    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(message.into()),
        }
    }
}

/// A Lunar version SnLauncher can start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionView {
    /// Version id as Lunar names it: `1.8.9`, `1.21.11`, `26.2`.
    pub id: String,
    /// `fabric` (mods supported) or `optifine`.
    pub loader: String,
}

/// An instance: a named way to start one version with its own RAM and files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceView {
    /// Never reused: tells an instance apart from a later one that got the same id.
    pub uid: String,
    pub id: String,
    pub name: String,
    pub version: String,
    pub ram_mb: u32,
    /// `true`: own data folder (settings, options, mods). `false`: Lunar's own folders.
    pub isolated: bool,
    /// Minecraft name of the account this instance starts with, when it has its own.
    pub account: Option<String>,
    pub width: u32,
    pub height: u32,
    pub clients: Vec<ClientView>,
}

/// What the user fills in to create or edit an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceDraft {
    pub name: String,
    pub version: String,
    pub ram_mb: u32,
    #[serde(default)]
    pub isolated: bool,
    /// Minecraft name to always start with; only for isolated instances. `None` keeps the
    /// account the instance used last.
    #[serde(default)]
    pub account: Option<String>,
    pub width: u32,
    pub height: u32,
}

/// Everything the home screen (and `snl status`) shows, read in one go.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppView {
    pub lunar: LunarView,
    pub versions: Vec<VersionView>,
    pub instances: Vec<InstanceView>,
    /// Physical memory of the PC, to bound the RAM slider.
    pub total_ram_mb: u64,
}

/// A running Minecraft client started by SnLauncher.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientView {
    pub pid: u32,
    pub instance_id: String,
    pub instance_name: String,
    pub version: String,
    /// Unix seconds.
    pub started_at: u64,
    /// Private bytes (commit) of the process, the number that fills the PC.
    pub private_bytes: u64,
    /// Has a visible window; a client without one is still starting or stuck closing.
    pub window: bool,
}

/// What SnLauncher sees of the Lunar install.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LunarView {
    pub found: bool,
    /// The official Lunar launcher is open (needed to refresh expired Microsoft tokens).
    pub official_launcher_open: bool,
    pub accounts: Vec<AccountView>,
}

/// An account stored by Lunar. Never includes tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountView {
    pub local_id: String,
    pub name: String,
    pub active: bool,
    /// ISO-8601 expiry of the Minecraft access token.
    pub expires_at: String,
    pub expired: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_round_trip_omits_empty_fields() {
        let ok = serde_json::to_string(&Response::ok(serde_json::json!({"n": 1}))).unwrap();
        assert_eq!(ok, r#"{"ok":true,"result":{"n":1}}"#);
        let err = serde_json::to_string(&Response::err("nope")).unwrap();
        assert_eq!(err, r#"{"ok":false,"error":"nope"}"#);
    }

    #[test]
    fn request_params_default_to_null() {
        let r: Request = serde_json::from_str(r#"{"token":"t","method":"status"}"#).unwrap();
        assert_eq!(r.method, "status");
        assert!(r.params.is_null());
    }
}
