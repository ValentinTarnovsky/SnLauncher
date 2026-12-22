//! Lunar's `settings/game/accounts.json`: read sessions, never log tokens.
//!
//! The game logs in with the ACTIVE account of the `accounts.json` in its data dir, whatever the
//! command line says (docs/lunar-launch.md). Isolated instances get their own copy of the file,
//! merged from Lunar's before each launch. SnLauncher never writes Lunar's own file.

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

    pub fn is_empty(&self) -> bool {
        self.entries().next().is_none()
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

    /// Makes this copy follow Lunar's file: accounts Lunar no longer has are dropped (signed
    /// out there means signed out here), and for the rest the token that expires later wins,
    /// so a token the copy refreshed by itself is kept.
    pub fn merge_fresher(&mut self, newer: &Accounts) {
        let keep: Vec<String> = newer.entries().map(|(id, _)| id.clone()).collect();
        if let Some(ours) = self.doc["accounts"].as_object_mut() {
            ours.retain(|id, _| keep.contains(id));
        }
        if self
            .active_id()
            .is_some_and(|a| !keep.iter().any(|k| k == a))
        {
            match newer.active_id() {
                Some(a) => self.set_active(a),
                None => {
                    self.doc["activeAccountLocalId"] = Value::Null;
                }
            }
        }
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

/// Compares ISO-8601 UTC timestamps by their `YYYY-MM-DDTHH:MM:SS` prefix.
pub fn is_expired(expires_at: &str, now_iso: &str) -> bool {
    match (expires_at.get(..19), now_iso.get(..19)) {
        (Some(expires), Some(now)) => expires <= now,
        _ => true,
    }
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

        // Lunar signed Alpha out: the copy drops it and falls back to Lunar's active account.
        let only_beta = r#"{"activeAccountLocalId":"bbbb2222","accounts":{"bbbb2222":{"accessToken":"tok-b3","accessTokenExpiresAt":"2032-01-01T10:00:00.000Z","minecraftProfile":{"id":"uuid-b","name":"Beta"}}}}"#;
        copy.merge_fresher(&Accounts::parse(only_beta).unwrap());
        assert!(copy.session(Some("aaaa1111")).is_none());
        assert_eq!(copy.active_id(), Some("bbbb2222"));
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
        assert!(
            is_expired("2026-12-14T07:06:5\u{f1}.000Z", "2026-12-14T07:06:52"),
            "not a date: expired, never a crash"
        );
    }
}
