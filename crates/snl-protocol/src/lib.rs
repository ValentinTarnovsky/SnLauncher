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
    /// Goes up with every change, so an editor notices one made meanwhile somewhere else.
    #[serde(default)]
    pub rev: u64,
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
    /// Server to join right away (`host` or `host:port`).
    pub server: Option<String>,
    /// The preset that manages this instance (its clients are shown under the preset).
    pub preset: Option<String>,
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
    /// Server to join right away (`host` or `host:port`); `None` opens the title screen.
    #[serde(default)]
    pub server: Option<String>,
}

/// One client of a preset: a version with its account and RAM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSlot {
    /// Stable identity of the slot across edits (its client's folder is `<preset>__<key>`);
    /// 0 in a draft for a new slot.
    #[serde(default)]
    pub key: u32,
    pub version: String,
    /// Minecraft name; `None` keeps the account that client used last.
    #[serde(default)]
    pub account: Option<String>,
    pub ram_mb: u32,
}

/// What the user fills in for a multi-open preset ("Test Gens": 2 x 1.21.11 + 1 x 1.8.9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetDraft {
    pub name: String,
    /// Server every client joins right away.
    #[serde(default)]
    pub server: Option<String>,
    pub slots: Vec<PresetSlot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetView {
    pub uid: String,
    pub id: String,
    pub name: String,
    pub server: Option<String>,
    pub slots: Vec<PresetSlot>,
    /// The instances that run its clients, one per slot, in order (created on the first run).
    pub instance_ids: Vec<String>,
}

/// Everything the home screen (and `snl status`) shows, read in one go.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppView {
    pub lunar: LunarView,
    pub versions: Vec<VersionView>,
    pub instances: Vec<InstanceView>,
    pub presets: Vec<PresetView>,
    /// Physical memory of the PC, to bound the RAM slider.
    pub total_ram_mb: u64,
    /// The PC's committed memory, what the RAM guardian watches system-wide.
    pub memory: MemoryView,
    /// Lunar clients the official launcher started (`instance_id` empty): shown and closable,
    /// never restarted.
    #[serde(default)]
    pub official: Vec<ClientView>,
    /// Launches on their way now, whoever asked for them.
    #[serde(default)]
    pub launches: Vec<LaunchView>,
}

/// A launch that has not started its client yet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchView {
    pub instance_id: String,
    /// One id per attempt, the same its progress events carry.
    pub attempt: String,
    /// What it is doing; empty until its first step.
    pub stage: String,
    pub done: usize,
    pub total: usize,
}

/// Which client is meant: its process id and start time, as `ClientView` gives them. The id
/// alone can come back later in another process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRef {
    pub pid: u32,
    pub started_at: u64,
}

/// How full the PC's memory is: committed bytes against the commit limit (RAM + page file),
/// the number that, once exhausted, crashes programs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MemoryView {
    pub commit_bytes: u64,
    pub commit_limit_bytes: u64,
    /// `ok`, `warn` or `critical`, by the guardian's settings.
    pub level: String,
}

/// App settings, edited in Ajustes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub guard: GuardSettings,
    /// Closing the window keeps SnLauncher in the tray, still watching memory.
    pub close_to_tray: bool,
    /// Start SnLauncher (in the tray) when Windows starts.
    pub start_with_windows: bool,
    /// The "still in the tray" notice was shown once already.
    pub tray_hint_shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            guard: GuardSettings::default(),
            close_to_tray: true,
            start_with_windows: false,
            tray_hint_shown: false,
        }
    }
}

/// The RAM guardian. A client's levels are measured above its own `-Xmx`: a 4 GB client warns
/// at 4 + `warn_over_mb`. The system levels are percentages of the commit limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GuardSettings {
    pub enabled: bool,
    pub warn_over_mb: u32,
    pub critical_over_mb: u32,
    /// Hard cap through a Windows job object: past it only that client closes.
    pub cap_enabled: bool,
    pub cap_over_mb: u32,
    pub system_warn_pct: u8,
    pub system_critical_pct: u8,
    /// Remind once a day about a client open longer than this; 0 turns it off.
    pub reminder_hours: u32,
}

impl Default for GuardSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            warn_over_mb: 3072,
            critical_over_mb: 6144,
            cap_enabled: true,
            cap_over_mb: 8192,
            system_warn_pct: 75,
            system_critical_pct: 88,
            reminder_hours: 48,
        }
    }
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
    /// The guardian's level for it: `ok`, `warn` or `critical`.
    pub level: String,
    /// Its `-Xmx` in MB, when known.
    pub xmx_mb: Option<u32>,
    /// The account it started with. Like the version, the RAM and `isolated`, an edit of the
    /// instance made since does not change it.
    #[serde(default)]
    pub account: Option<String>,
    /// It runs in the instance's own folder (`true`) or in Lunar's; `None` when unknown.
    #[serde(default)]
    pub isolated: Option<bool>,
    /// The module it runs, `fabric` or `lunar` (OptiFine), when its command line tells.
    #[serde(default)]
    pub loader: Option<String>,
    /// Its commit in MB every 5 s, oldest first, up to the last 5 minutes.
    #[serde(default)]
    pub ram_history: Vec<u32>,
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

/// The output of an instance's client before the last one, next to `stdout.log`.
pub const PREV_LOG: &str = "stdout.prev.log";

/// What tells a file apart from another one that takes its path later: its volume and file
/// index. Creation times do not (Windows gives a file made again under the same name the old
/// one). `None` when Windows does not say.
pub fn file_id(file: &std::fs::File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: zeroed POD struct.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a handle borrowed from a live `File` and a valid out pointer.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) };
    (ok != 0).then(|| {
        format!(
            "{:x}-{:x}{:08x}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )
    })
}

/// Hides session tokens in a line of game output, the same way wherever it is shown: any JWT,
/// wherever it starts (a URL path, a JSON value), and the value of an access token field or
/// argument (`--accessToken X`, `accessToken=X`, `"accessToken": "Bearer X"`, `access_token`).
pub fn redact(line: &str) -> String {
    redact_fields(&redact_jwts(line))
}

/// Every run of JWT characters that starts with `eyJ` (a base64 JSON header) and has at least
/// two dots.
fn redact_jwts(line: &str) -> String {
    let jwt_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("eyJ") {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let len = from.find(|c: char| !jwt_char(c)).unwrap_or(from.len());
        let run = &from[..len];
        if len > 40 && run.matches('.').count() >= 2 {
            out.push_str("<redacted>");
        } else {
            out.push_str(run);
        }
        rest = &from[len..];
    }
    out.push_str(rest);
    out
}

/// The value after an access token key, skipping a `Bearer` scheme word.
fn redact_fields(line: &str) -> String {
    let word =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '/' | '~' | '=');
    let mut out = String::with_capacity(line.len());
    let mut hide_next = false;
    let mut rest = line;
    while !rest.is_empty() {
        let is_word = rest.starts_with(word);
        let end = rest
            .find(|c: char| word(c) != is_word)
            .unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        if !is_word {
            out.push_str(run);
            continue;
        }
        if hide_next {
            // Already hidden by the JWT pass, or a scheme word before the value.
            let hidden = run == "redacted" && out.ends_with('<');
            if run.eq_ignore_ascii_case("bearer") {
                out.push_str(run);
            } else if hidden {
                out.push_str(run);
                hide_next = false;
            } else {
                out.push_str("<redacted>");
                hide_next = false;
            }
            continue;
        }
        // `accessToken=abc` is one run: the key, then the value after the `=`.
        let (key, value) = match run.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (run, None),
        };
        let lower = key.trim_start_matches('-').to_ascii_lowercase();
        let is_key = lower == "accesstoken" || lower == "access_token";
        match (is_key, value) {
            (true, Some(v)) if !v.is_empty() => {
                out.push_str(key);
                out.push_str("=<redacted>");
            }
            (true, _) => {
                out.push_str(run);
                hide_next = true;
            }
            (false, _) => out.push_str(run),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_hidden_in_every_shape() {
        let jwt = format!("eyJhbGciOiJIUzI1NiJ9.{}.sig_-x", "a".repeat(60));
        for (input, want) in [
            (
                format!("[12:00] --accessToken {jwt} --uuid 123"),
                "[12:00] --accessToken <redacted> --uuid 123".to_string(),
            ),
            (
                format!("{{\"token\":\"{jwt}\"}}"),
                "{\"token\":\"<redacted>\"}".to_string(),
            ),
            (format!("a\t{jwt}\tb"), "a\t<redacted>\tb".to_string()),
            (
                "--accessToken opaque-value-1 --x".into(),
                "--accessToken <redacted> --x".into(),
            ),
            (
                "accessToken=abc123&y=1".into(),
                "accessToken=<redacted>&y=1".into(),
            ),
            (
                "{\"accessToken\": \"abc.def\", \"n\": 1}".into(),
                "{\"accessToken\": \"<redacted>\", \"n\": 1}".into(),
            ),
            (
                "access_token: zzz".into(),
                "access_token: <redacted>".into(),
            ),
            (
                "plain line, nothing here".into(),
                "plain line, nothing here".into(),
            ),
            (
                format!("GET /session/{jwt}/profile 200"),
                "GET /session/<redacted>/profile 200".into(),
            ),
            (
                format!("url=https://x.net/a?t={jwt}&b=1"),
                "url=https://x.net/a?t=<redacted>&b=1".into(),
            ),
            (
                "\"accessToken\": \"Bearer opaque123\"".into(),
                "\"accessToken\": \"Bearer <redacted>\"".into(),
            ),
            (
                "accessToken: bearer zz9 next".into(),
                "accessToken: bearer <redacted> next".into(),
            ),
            (
                "eyJ short.one.two stays".into(),
                "eyJ short.one.two stays".into(),
            ),
        ] {
            assert_eq!(redact(&input), want);
        }
    }

    #[test]
    fn a_file_made_again_under_the_same_name_is_another_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("stdout.log");
        std::fs::write(&p, "a").unwrap();
        let first = std::fs::File::open(&p).unwrap();
        let id = file_id(&first).unwrap();
        assert_eq!(file_id(&std::fs::File::open(&p).unwrap()).unwrap(), id);
        std::fs::rename(&p, d.path().join("stdout.prev.log")).unwrap();
        std::fs::write(&p, "a").unwrap();
        assert_ne!(file_id(&std::fs::File::open(&p).unwrap()).unwrap(), id);
        assert_eq!(file_id(&first).unwrap(), id, "a rename keeps it");
    }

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
