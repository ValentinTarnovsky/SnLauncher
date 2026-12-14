//! One launch, start to finish: version data, checks, account, isolation, command, process.

use crate::download::{self, OnProgress};
use crate::error::{Error, Result};
use crate::isolation;
use crate::launch::{self, FabricInputs, Inputs};
use crate::lunar::accounts::{self, Accounts};
use crate::lunar::api;
use crate::lunar::install::{self, LunarInstall};
use crate::lunar::versions::{self, Loader};
use crate::natives;
use crate::procs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Shared state for launches.
pub struct Ctx {
    pub install: LunarInstall,
    /// `%APPDATA%\SnLauncher`.
    pub app_dir: PathBuf,
    pub http: reqwest::Client,
}

impl Ctx {
    pub fn new(install: LunarInstall, app_dir: PathBuf) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("SnLauncher/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self {
            install,
            app_dir,
            http,
        })
    }

    /// `instances/<id>`; the id must be a plain folder name (see `paths::valid_id`).
    pub fn instance_dir(&self, instance_id: &str) -> Result<PathBuf> {
        Ok(self
            .app_dir
            .join("instances")
            .join(crate::paths::check_id(instance_id)?))
    }
}

pub struct Request<'a> {
    pub instance_id: &'a str,
    pub version: &'a str,
    pub ram_mb: u32,
    /// `true`: own data dir under the instance folder. `false`: Lunar's own folders.
    pub isolated: bool,
    /// Minecraft name to start with. Only isolated instances can pick one: in Lunar's own
    /// folders the game always uses Lunar's active account.
    pub account: Option<&'a str>,
    pub width: u32,
    pub height: u32,
    /// Download progress, for the UI (stage label and counts).
    pub on_progress: OnProgress,
}

#[derive(Debug)]
pub struct Started {
    pub pid: u32,
    pub created: u64,
    /// Command line with the token hidden.
    pub command: String,
    pub stdout_log: PathBuf,
    /// Account the game starts with (the active one of the accounts file it reads).
    pub account: String,
    /// Watcher that undoes an account switch made by the official launcher; `Some` only for
    /// isolated instances whose account differs from Lunar's active one. A short-lived caller
    /// (the CLI, the dev example) must join it; the app just keeps running.
    pub guard: Option<std::thread::JoinHandle<()>>,
}

/// One preparation at a time inside this process: two launches needing the same new files
/// would otherwise download, extract and link them at the same moment.
static PREPARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn launch(ctx: &Ctx, req: &Request<'_>) -> Result<Started> {
    let li = &ctx.install;
    let instance_id = req.instance_id;
    let loader =
        versions::loader(req.version).ok_or_else(|| Error::UnknownVersion(req.version.into()))?;
    if req.account.is_some() && !req.isolated {
        return Err(Error::Invalid(
            "Para elegir una cuenta la instancia tiene que tener carpeta propia; en las carpetas de Lunar el juego usa la cuenta activa de Lunar.".into(),
        ));
    }
    let lunar_accounts = Accounts::read(&li.accounts_path()).map_err(|_| Error::NoAccount)?;
    let account_id = match req.account {
        Some(name) => Some(
            lunar_accounts
                .id_by_name(name)
                .ok_or_else(|| Error::Invalid(format!("Lunar no tiene la cuenta {name}.")))?,
        ),
        None => None,
    };

    let cache_dir = ctx.app_dir.join("cache");
    let inst_dir = ctx.instance_dir(instance_id)?;
    let major = versions::profile_major(req.version);

    let prepared = {
        let _lock = PREPARE.lock().await;
        let fetched = api::fetch(
            &ctx.http,
            req.version,
            loader.module(),
            &li.installation_id(),
            &cache_dir,
        )
        .await?;
        let meta = fetched.meta;
        download::ensure_version(
            &ctx.http,
            li,
            &meta,
            &fetched.raw,
            &cache_dir,
            &req.on_progress,
        )
        .await?;
        let missing = li.missing_files(&meta);
        if !missing.is_empty() {
            return Err(Error::MissingFiles {
                version: req.version.into(),
                missing: missing.join(", "),
            });
        }
        let natives_dir = natives::ensure(&meta, &li.multiver(), &ctx.app_dir.join("natives"))?;
        let data_dir = if req.isolated {
            let data = inst_dir.join("data");
            isolation::prepare(&li.root, &data, &major, account_id.as_deref())?;
            data
        } else {
            li.root.clone()
        };
        (meta, natives_dir, data_dir)
    };
    let (meta, natives_dir, data_dir) = prepared;
    let asset_index = li.asset_index(req.version)?;

    // The game logs in with the active account of the file in ITS data dir, so the session and
    // the expiry check come from that file (the isolated copy may hold a fresher token).
    let game_accounts = if req.isolated {
        Accounts::read(&data_dir.join("settings").join("game").join("accounts.json"))?
    } else {
        lunar_accounts
    };
    let session = game_accounts.session(None).ok_or(Error::NoAccount)?;
    if accounts::is_expired(&session.expires_at, &accounts::iso_in(120))
        && !install::official_launcher_open()
    {
        return Err(Error::SessionExpired(session.name.clone()));
    }

    // Logs: isolated instances in their profile, the others in the instance folder, so two
    // clients never write the same latest.log.
    let logs_dir = if req.isolated {
        data_dir.join("profiles").join(&major).join("logs")
    } else {
        inst_dir.join("logs").join("game")
    };
    std::fs::create_dir_all(&logs_dir)?;
    let log_config = inst_dir.join("log4j2.xml");
    std::fs::write(&log_config, launch::log4j_config(&logs_dir))?;

    let mods_dir = if req.isolated {
        inst_dir.join("mods")
    } else {
        li.profile_dir(&major).join("mods")
    };
    let loader_version = match loader {
        Loader::Fabric => {
            std::fs::create_dir_all(&mods_dir)?;
            Some(li.fabric_loader_version(req.version, &major)?)
        }
        Loader::OptiFine => None,
    };

    let java = li.java(&meta)?;
    let ui_dir = li.ui_dir(&meta)?;
    let game_dir = minecraft_dir();
    let plan = launch::build(&Inputs {
        java: &java,
        meta: &meta,
        version: req.version,
        instance_id,
        ram_mb: req.ram_mb,
        session: &session,
        installation_id: &li.installation_id(),
        data_dir: &data_dir,
        game_dir: &game_dir,
        multiver: &li.multiver(),
        natives_dir: &natives_dir,
        ui_dir: &ui_dir,
        assets_dir: &li.assets_dir(),
        textures_dir: &li.textures_dir(),
        asset_index: &asset_index,
        fabric: loader_version.as_deref().map(|v| FabricInputs {
            loader_version: v,
            mods_dir: &mods_dir,
        }),
        log_config: &log_config,
        ichor_log: &logs_dir.join("ichor-boot.log"),
        width: req.width,
        height: req.height,
    });

    // When the official launcher refreshes this account's token it also makes it active in
    // Lunar's real file (docs/lunar-launch.md). Watch for exactly that and undo it.
    let real = Accounts::read(&li.accounts_path()).ok();
    let guard = match (
        req.isolated,
        real.as_ref()
            .and_then(|r| r.active_id().map(str::to_string)),
    ) {
        (true, Some(prev)) if prev != session.local_id => Some(guard_active_account(
            li.accounts_path(),
            session.local_id.clone(),
            prev,
            real.as_ref().and_then(|r| r.expires_at(&session.local_id)),
        )),
        _ => None,
    };

    let stdout_log = inst_dir.join("logs").join("stdout.log");
    let pid = launch::spawn(&plan, &stdout_log)?;
    let created = procs::query(pid).map(|p| p.created).unwrap_or_default();
    Ok(Started {
        pid,
        created,
        command: plan.display(&session.access_token),
        stdout_log,
        account: session.name,
        guard,
    })
}

/// `%APPDATA%\.minecraft`, the game dir the official launcher uses too.
pub fn minecraft_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".minecraft")
}

/// For three minutes, watches Lunar's real `accounts.json`. Acts only on the signature of a
/// refresh by the official launcher: `instance_account` got a new token AND became active.
/// Then it puts `previous` back as active (only if that account still exists), rewriting just
/// that value on the freshest text and only if the file did not change in between.
fn guard_active_account(
    path: PathBuf,
    instance_account: String,
    previous: String,
    baseline_expiry: Option<String>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for _ in 0..90 {
            std::thread::sleep(Duration::from_secs(2));
            if let Some(GuardStep::Done) = guard_step(
                &path,
                &instance_account,
                &previous,
                baseline_expiry.as_deref(),
            ) {
                return;
            }
        }
    })
}

#[derive(Debug, PartialEq, Eq)]
enum GuardStep {
    /// Nothing happened yet: keep watching.
    Wait,
    /// Restored, or a refresh happened that needs no fix: stop.
    Done,
}

fn guard_step(
    path: &Path,
    instance_account: &str,
    previous: &str,
    baseline_expiry: Option<&str>,
) -> Option<GuardStep> {
    let text = std::fs::read_to_string(path).ok()?;
    let acc = Accounts::parse(&text).ok()?;
    let refreshed = acc.expires_at(instance_account).as_deref() != baseline_expiry;
    if !refreshed {
        return Some(GuardStep::Wait);
    }
    if acc.active_id() != Some(instance_account) || !acc.contains(previous) {
        return Some(GuardStep::Done);
    }
    let fixed = accounts::replace_active_in_text(&text, previous).ok()?;
    // Compare and swap: if Lunar wrote again meanwhile, try on the next tick with fresh text.
    if std::fs::read_to_string(path).ok()? != text {
        return Some(GuardStep::Wait);
    }
    download::write_atomic(path, fixed.as_bytes()).ok()?;
    Some(GuardStep::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = r#"{"activeAccountLocalId":"aaaa1111","accounts":{
      "aaaa1111":{"accessToken":"a","accessTokenExpiresAt":"2030-01-01T00:00:00.000Z","minecraftProfile":{"id":"u1","name":"Alpha"}},
      "bbbb2222":{"accessToken":"b","accessTokenExpiresAt":"2020-01-01T00:00:00.000Z","minecraftProfile":{"id":"u2","name":"Beta"}}}}"#;

    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("accounts.json");
        std::fs::write(&p, text).unwrap();
        (d, p)
    }

    #[test]
    fn guard_ignores_a_plain_switch_without_refresh() {
        let (_d, p) = file(&REAL.replace(
            r#""activeAccountLocalId":"aaaa1111""#,
            r#""activeAccountLocalId":"bbbb2222""#,
        ));
        let step = guard_step(&p, "bbbb2222", "aaaa1111", Some("2020-01-01T00:00:00.000Z"));
        assert_eq!(step, Some(GuardStep::Wait));
        assert!(
            std::fs::read_to_string(&p)
                .unwrap()
                .contains(r#""activeAccountLocalId":"bbbb2222""#)
        );
    }

    #[test]
    fn guard_restores_after_a_refresh_switch() {
        let refreshed = REAL
            .replace(
                r#""activeAccountLocalId":"aaaa1111""#,
                r#""activeAccountLocalId":"bbbb2222""#,
            )
            .replace("2020-01-01T00:00:00.000Z", "2031-01-01T00:00:00.000Z");
        let (_d, p) = file(&refreshed);
        let step = guard_step(&p, "bbbb2222", "aaaa1111", Some("2020-01-01T00:00:00.000Z"));
        assert_eq!(step, Some(GuardStep::Done));
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(after.contains(r#""activeAccountLocalId":"aaaa1111""#));
        assert!(
            after.contains("2031-01-01T00:00:00.000Z"),
            "the fresh token stays"
        );
    }

    #[test]
    fn guard_stops_when_refresh_kept_the_active_account() {
        let (_d, p) = file(&REAL.replace("2020-01-01T00:00:00.000Z", "2031-01-01T00:00:00.000Z"));
        assert_eq!(
            guard_step(&p, "bbbb2222", "aaaa1111", Some("2020-01-01T00:00:00.000Z")),
            Some(GuardStep::Done)
        );
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            REAL.replace("2020-01-01T00:00:00.000Z", "2031-01-01T00:00:00.000Z")
        );
    }
}
