//! Lunar's `settings/game/accounts.json`: read sessions, never log tokens.
//!
//! The game logs in with the ACTIVE account of the `accounts.json` in its data dir, whatever the
//! command line says (docs/lunar-launch.md). Isolated instances get their own copy of the file,
//! merged from Lunar's before each launch.

use crate::error::{Error, Result};
use serde_json::Value;
use snl_protocol::AccountView;
use std::fmt;
use std::path::Path;

/// What the command line needs to start the game as one account.
#[derive(Clone)]
pub struct Session {
    pub local_id: String,
    pub name: String,
    pub uuid: String,
    pub xuid: String,
    pub access_token: String,
    pub expires_at: String,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("local_id", &self.local_id)
            .field("name", &self.name)
            .field("expires_at", &self.expires_at)
            .field("access_token", &"<redacted>")
            .finish()
    }
}

/// Parsed `accounts.json`, kept as JSON so writing it back keeps every unknown field.
pub struct Accounts {
    doc: Value,
}

impl Accounts {
    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let doc: Value = serde_json::from_str(text)?;
        if !doc.get("accounts").is_some_and(Value::is_object) {
            return Err(Error::Invalid("accounts.json sin cuentas".into()));
        }
        Ok(Self { doc })
    }

    pub fn active_id(&self) -> Option<&str> {
        self.doc.get("activeAccountLocalId").and_then(Value::as_str)
    }

    fn entries(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.doc["accounts"].as_object().into_iter().flatten()
    }

    fn profile_name(acc: &Value) -> Option<&str> {
        acc.pointer("/minecraftProfile/name")
            .and_then(Value::as_str)
            .or_else(|| acc.get("username").and_then(Value::as_str))
    }

    /// Accounts for the UI, without tokens. `now_iso` is `YYYY-MM-DDTHH:MM:SS` UTC.
    pub fn views(&self, now_iso: &str) -> Vec<AccountView> {
        let active = self.active_id();
        let mut v: Vec<AccountView> = self
            .entries()
            .map(|(id, acc)| {
                let expires_at = acc
                    .get("accessTokenExpiresAt")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                AccountView {
                    local_id: id.clone(),
                    name: Self::profile_name(acc).unwrap_or("?").to_string(),
                    active: active == Some(id.as_str()),
                    expired: is_expired(&expires_at, now_iso),
                    expires_at,
                }
            })
            .collect();
        v.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.cmp(&b.name)));
        v
    }

    /// Token expiry of `local_id`, when the account exists.
    pub fn expires_at(&self, local_id: &str) -> Option<String> {
        self.doc["accounts"]
            .get(local_id)?
            .get("accessTokenExpiresAt")?
            .as_str()
            .map(str::to_string)
    }

    pub fn contains(&self, local_id: &str) -> bool {
        self.doc["accounts"].get(local_id).is_some()
    }

    /// Local id of the account whose Minecraft name is `name`.
    pub fn id_by_name(&self, name: &str) -> Option<String> {
        self.entries()
            .find(|(_, acc)| Self::profile_name(acc) == Some(name))
            .map(|(id, _)| id.clone())
    }

    /// The session of `local_id`, or of the active account when `None`.
    pub fn session(&self, local_id: Option<&str>) -> Option<Session> {
        let id = local_id.or(self.active_id())?;
        let acc = self.doc["accounts"].get(id)?;
        let s = |k: &str| acc.get(k).and_then(Value::as_str).map(str::to_string);
        Some(Session {
            local_id: id.to_string(),
            name: Self::profile_name(acc)?.to_string(),
            uuid: acc
                .pointer("/minecraftProfile/id")
                .and_then(Value::as_str)?
                .to_string(),
            xuid: s("remoteId").unwrap_or_else(|| "0".into()),
            access_token: s("accessToken")?,
            expires_at: s("accessTokenExpiresAt").unwrap_or_default(),
        })
    }

    /// Takes every account of `newer` whose token expires later than ours (or that we lack).
    /// Used to refresh an isolated copy from Lunar's file without losing a token the copy
    /// refreshed by itself.
    pub fn merge_fresher(&mut self, newer: &Accounts) {
        let ours = self.doc["accounts"]
            .as_object_mut()
            .expect("checked in parse");
        for (id, theirs) in newer.entries() {
            let take = match ours.get(id) {
                None => true,
                Some(mine) => {
                    let exp = |a: &Value| {
                        a.get("accessTokenExpiresAt")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string()
                    };
                    exp(theirs) > exp(mine)
                }
            };
            if take {
                ours.insert(id.clone(), theirs.clone());
            }
        }
    }

    pub fn set_active(&mut self, local_id: &str) {
        self.doc["activeAccountLocalId"] = Value::String(local_id.to_string());
    }

    pub fn to_json(&self) -> String {
        self.doc.to_string()
    }
}

/// Rewrites only the value of `activeAccountLocalId` in Lunar's own file text, so the rest of
/// the file stays byte for byte as Lunar wrote it.
pub fn replace_active_in_text(text: &str, new_id: &str) -> Result<String> {
    const KEY: &str = "\"activeAccountLocalId\"";
    let bad = || Error::Invalid("accounts.json con un formato inesperado".into());
    let k = text.find(KEY).ok_or_else(bad)?;
    if text[k + KEY.len()..].contains(KEY) {
        return Err(bad());
    }
    let after = k + KEY.len();
    let colon = after + text[after..].find(':').ok_or_else(bad)?;
    let open = colon + 1 + text[colon + 1..].find('"').ok_or_else(bad)?;
    if !text[colon + 1..open].trim().is_empty() {
        return Err(bad());
    }
    let close = open + 1 + text[open + 1..].find('"').ok_or_else(bad)?;
    if !new_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(bad());
    }
    Ok(format!("{}{}{}", &text[..open + 1], new_id, &text[close..]))
}

/// Where the guard keeps a full copy of Lunar's file while it rewrites it.
pub fn backup_path(path: &Path) -> std::path::PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".snl-backup");
    path.with_file_name(name)
}

/// If a rewrite of Lunar's `accounts.json` was cut short, puts the saved copy back. A backup
/// next to a file that still parses is just stale and is removed.
pub fn recover_backup(path: &Path) {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::fs::OpenOptionsExt;
    let backup = backup_path(path);
    let Ok(saved) = std::fs::read_to_string(&backup) else {
        return;
    };
    // Same exclusive access as the guard: nobody can write the file while we decide.
    let Ok(mut f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
    else {
        return; // busy (Lunar is using it): try again on the next launch
    };
    let mut current = String::new();
    if f.read_to_string(&mut current).is_err() {
        return;
    }
    if Accounts::parse(&current).is_ok() {
        drop(f);
        let _ = std::fs::remove_file(&backup); // the rewrite finished: the backup is stale
        return;
    }
    if Accounts::parse(&saved).is_err() {
        return;
    }
    let restored = f.seek(SeekFrom::Start(0)).is_ok()
        && f.write_all(saved.as_bytes()).is_ok()
        && f.set_len(saved.len() as u64).is_ok()
        && f.sync_all().is_ok();
    drop(f);
    if restored {
        let _ = std::fs::remove_file(&backup);
    }
}

/// Compares ISO-8601 UTC timestamps by their `YYYY-MM-DDTHH:MM:SS` prefix.
pub fn is_expired(expires_at: &str, now_iso: &str) -> bool {
    let n = 19;
    expires_at.len() < n || now_iso.len() < n || expires_at[..n] <= now_iso[..n]
}

/// `YYYY-MM-DDTHH:MM:SS` for a Unix time (UTC), without a date library.
pub fn iso_utc(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

pub fn now_iso() -> String {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    iso_utc(unix)
}

/// `now_iso` shifted `secs` seconds into the future.
pub fn iso_in(secs: u64) -> String {
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    iso_utc(unix + secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fake data only: no real account, token or id.
    const FIXTURE: &str = r#"{"activeAccountLocalId":"aaaa1111","accounts":{
        "aaaa1111":{"accessToken":"tok-a","accessTokenExpiresAt":"2030-01-01T10:00:00.000Z","localId":"aaaa1111","remoteId":"1111","minecraftProfile":{"id":"uuid-a","name":"Alpha"},"username":"alpha"},
        "bbbb2222":{"accessToken":"tok-b","accessTokenExpiresAt":"2020-01-01T10:00:00.000Z","localId":"bbbb2222","remoteId":"2222","minecraftProfile":{"id":"uuid-b","name":"Beta"},"username":"beta"}}}"#;

    #[test]
    fn session_uses_active_account_by_default() {
        let a = Accounts::parse(FIXTURE).unwrap();
        let s = a.session(None).unwrap();
        assert_eq!(
            (s.name.as_str(), s.uuid.as_str(), s.xuid.as_str()),
            ("Alpha", "uuid-a", "1111")
        );
        assert_eq!(a.session(Some("bbbb2222")).unwrap().name, "Beta");
        assert!(a.session(Some("missing")).is_none());
    }

    #[test]
    fn session_debug_never_prints_the_token() {
        let s = Accounts::parse(FIXTURE).unwrap().session(None).unwrap();
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("tok-a") && dbg.contains("<redacted>"));
    }

    #[test]
    fn views_mark_active_and_expired() {
        let v = Accounts::parse(FIXTURE)
            .unwrap()
            .views("2026-12-14T05:00:00");
        assert_eq!(v[0].name, "Alpha");
        assert!(v[0].active && !v[0].expired);
        assert!(!v[1].active && v[1].expired);
    }

    #[test]
    fn merge_takes_only_fresher_tokens() {
        let mut copy = Accounts::parse(FIXTURE).unwrap();
        let newer = FIXTURE
            .replace("2020-01-01T10:00:00.000Z", "2031-01-01T10:00:00.000Z")
            .replace("2030-01-01T10:00:00.000Z", "2029-01-01T10:00:00.000Z")
            .replace("tok-b", "tok-b2")
            .replace("tok-a", "tok-a-old");
        copy.merge_fresher(&Accounts::parse(&newer).unwrap());
        assert_eq!(
            copy.session(Some("bbbb2222")).unwrap().access_token,
            "tok-b2"
        );
        assert_eq!(
            copy.session(Some("aaaa1111")).unwrap().access_token,
            "tok-a"
        );
    }

    #[test]
    fn replace_active_keeps_the_rest_of_the_text() {
        let out = replace_active_in_text(FIXTURE, "bbbb2222").unwrap();
        assert_eq!(out.len(), FIXTURE.len());
        assert_eq!(Accounts::parse(&out).unwrap().active_id(), Some("bbbb2222"));
        assert_eq!(
            out.replace("\"bbbb2222\",\"accounts\"", "\"aaaa1111\",\"accounts\""),
            FIXTURE
        );
        assert!(replace_active_in_text(FIXTURE, "bad\"id").is_err());
        assert!(replace_active_in_text("{}", "x").is_err());
    }

    #[test]
    fn a_cut_short_rewrite_is_recovered_from_the_backup() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("accounts.json");
        std::fs::write(&p, &FIXTURE[..40]).unwrap(); // truncated by a crash
        std::fs::write(backup_path(&p), FIXTURE).unwrap();
        recover_backup(&p);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), FIXTURE);
        assert!(!backup_path(&p).exists());

        std::fs::write(backup_path(&p), "old").unwrap(); // stale backup next to a good file
        recover_backup(&p);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), FIXTURE);
        assert!(!backup_path(&p).exists());
    }

    #[test]
    fn iso_utc_matches_known_dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00");
        assert_eq!(iso_utc(1_797_234_412), "2026-12-14T07:46:52");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00"); // leap day
        assert!(is_expired(
            "2026-12-14T07:06:52.000Z",
            "2026-12-14T07:06:52"
        ));
        assert!(!is_expired(
            "2026-12-14T07:06:53.000Z",
            "2026-12-14T07:06:52"
        ));
    }
}
