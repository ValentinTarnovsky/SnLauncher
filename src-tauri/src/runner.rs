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

/// Instances being started right now (between the first check and the spawned process).
static STARTING: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Holds an instance until dropped: an exclusive lock file shared by every SnLauncher process
/// (app, CLI, dev example), plus an in-process list for the same process.
pub struct Claim {
    id: String,
    _lock: crate::lock::FileLock,
}

impl Claim {
    pub fn take(app_dir: &Path, id: &str, inst_dir: &Path) -> Result<Self> {
        let busy = || Error::Invalid(format!("La instancia {id} ya se está abriendo o cerrando."));
        std::fs::create_dir_all(inst_dir)?;
        {
            let starting = STARTING.lock().expect("not poisoned");
            if starting.iter().any(|s| s == id) {
                return Err(busy());
            }
        }
        // Kept outside the instance folder so removing the folder never fights the lock.
        let lock = crate::lock::FileLock::try_acquire(&crate::lock::lock_path(
            app_dir,
            &format!("instance-{id}"),
        ))
        .ok_or_else(busy)?;
        match running_state(inst_dir) {
            Running::No => {}
            Running::Yes(..) => {
                return Err(Error::Invalid(format!(
                    "La instancia {id} ya está abierta."
                )));
            }
            Running::Unknown => {
                return Err(Error::Invalid(format!(
                    "No puedo confirmar si la instancia {id} sigue abierta. Si está cerrada, borrá {}.",
                    inst_dir.join(RUNNING_FILE).display()
                )));
            }
        }
        let mut starting = STARTING.lock().expect("not poisoned");
        if starting.iter().any(|s| s == id) {
            return Err(busy());
        }
        starting.push(id.to_string());
        Ok(Self {
            id: id.to_string(),
            _lock: lock,
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        STARTING
            .lock()
            .expect("not poisoned")
            .retain(|s| s != &self.id);
    }
}

/// Deletes an isolated instance's folder, refusing while a client of it is open or starting.
pub fn remove_instance(ctx: &Ctx, id: &str) -> Result<()> {
    let dir = ctx.instance_dir(id)?;
    if !dir.exists() {
        return Ok(());
    }
    let _claim = Claim::take(&ctx.app_dir, id, &dir)?;
    isolation::remove(&dir)
}

const RUNNING_FILE: &str = "running.json";

/// Whether this instance has a client open, as far as can be verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Running {
    No,
    Yes(u32, u64),
    /// `running.json` is unreadable or the process cannot be checked: assume it may be open.
    Unknown,
}

/// What `running.json` says, checked against the live process.
pub fn running_state(inst_dir: &Path) -> Running {
    let text = match std::fs::read_to_string(inst_dir.join(RUNNING_FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Running::No,
        Err(_) => return Running::Unknown,
    };
    let parsed = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            Some((
                u32::try_from(v.get("pid")?.as_u64()?).ok()?,
                v.get("created")?.as_u64()?,
            ))
        });
    let Some((pid, created)) = parsed else {
        return Running::Unknown;
    };
    match procs::state(pid, created) {
        procs::State::Alive => Running::Yes(pid, created),
        procs::State::Gone => Running::No,
        procs::State::Unknown => Running::Unknown,
    }
}

/// PID and creation time of the client this instance has open, if it is still the same process.
pub fn running_client(inst_dir: &Path) -> Option<(u32, u64)> {
    match running_state(inst_dir) {
        Running::Yes(pid, created) => Some((pid, created)),
        _ => None,
    }
}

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
    let inst_dir = ctx.instance_dir(instance_id)?;
    let _claim = Claim::take(&ctx.app_dir, instance_id, &inst_dir)?;
    accounts::recover_backup(&li.accounts_path());

    let account_id = match req.account {
        Some(name) => {
            let lunar_accounts =
                Accounts::read(&li.accounts_path()).map_err(|_| Error::NoAccount)?;
            Some(
                lunar_accounts
                    .id_by_name(name)
                    .ok_or_else(|| Error::Invalid(format!("Lunar no tiene la cuenta {name}.")))?,
            )
        }
        None => None,
    };

    let cache_dir = ctx.app_dir.join("cache");
    let major = versions::profile_major(req.version);
    let installation_id = li.installation_id();

    let (meta, natives_dir, data_dir, build_dir, fabric_loader, asset_index) = {
        let _lock = PREPARE.lock().await;
        let fetched = api::fetch(
            &ctx.http,
            req.version,
            loader.module(),
            &installation_id,
            &cache_dir,
        )
        .await?;
        let build_dir = download::ensure_version(
            &ctx.http,
            li,
            &fetched.meta,
            &fetched.raw,
            &ctx.app_dir,
            &req.on_progress,
        )
        .await?;
        let missing = li.missing_files(&fetched.meta, &build_dir);
        if !missing.is_empty() {
            return Err(Error::MissingFiles {
                version: req.version.into(),
                missing: missing.join(", "),
            });
        }

        let natives_dir = natives::ensure(&fetched.meta, &build_dir, &ctx.app_dir.join("natives"))?;
        let fabric_loader = match loader {
            Loader::Fabric => Some(fabric_loader(ctx, &fetched.meta, req.version, &major).await?),
            Loader::OptiFine => None,
        };
        let asset_index = li.asset_index(req.version)?;
        // Only now, with every file, the loader and the assets in place, does this answer
        // become the offline fallback.
        fetched.remember(req.version, &cache_dir)?;
        let data_dir = if req.isolated {
            let data = inst_dir.join("data");
            isolation::prepare(&li.root, &data, &major, account_id.as_deref())?;
            data
        } else {
            li.root.clone()
        };
        (
            fetched.meta,
            natives_dir,
            data_dir,
            build_dir,
            fabric_loader,
            asset_index,
        )
    };

    // The game logs in with the active account of the file in ITS data dir, so the session and
    // the expiry check come from that file, read now (after the wait above), not earlier.
    let game_accounts =
        Accounts::read(&data_dir.join("settings").join("game").join("accounts.json"))
            .map_err(|_| Error::NoAccount)?;
    let session = game_accounts.session(None).ok_or(Error::NoAccount)?;
    if let Some(id) = account_id.as_deref()
        && session.local_id != id
    {
        return Err(Error::Invalid(format!(
            "No pude dejar elegida la cuenta {} para esta instancia.",
            req.account.unwrap_or(id)
        )));
    }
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
    if fabric_loader.is_some() {
        std::fs::create_dir_all(&mods_dir)?;
    }
    let loader_version = fabric_loader;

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
        installation_id: &installation_id,
        data_dir: &data_dir,
        game_dir: &game_dir,
        multiver: &li.multiver(),
        classpath_dir: &build_dir,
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
    let guard = if req.isolated {
        Accounts::read(&li.accounts_path()).ok().and_then(|real| {
            let current = real.active_id()?.to_string();
            let original = guards::begin(current, &session.local_id);
            (original != session.local_id)
                .then(|| {
                    guard_active_account(
                        li.accounts_path(),
                        session.local_id.clone(),
                        original,
                        real.expires_at(&session.local_id),
                    )
                })
                .or_else(|| {
                    guards::end(&session.local_id);
                    None
                })
        })
    } else {
        None
    };

    let stdout_log = inst_dir.join("logs").join("stdout.log");
    let mut child = launch::spawn(&plan, &stdout_log)?;
    let pid = child.id();
    let Some(created) = (0..20).find_map(|_| {
        procs::query(pid).map(|p| p.created).or_else(|| {
            std::thread::sleep(Duration::from_millis(50));
            None
        })
    }) else {
        // Could not identify it: never leave it running untracked.
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        return Err(Error::Invalid(format!(
            "El juego se cerró apenas arrancó. Mirá el log: {}",
            stdout_log.display()
        )));
    };
    let record = serde_json::json!({ "pid": pid, "created": created }).to_string();
    if let Err(e) = download::write_atomic(&inst_dir.join(RUNNING_FILE), record.as_bytes()) {
        // Never leave a client SnLauncher cannot track.
        let _ = child.kill();
        return Err(e);
    }
    Ok(Started {
        pid,
        created,
        command: plan.display(&session.access_token),
        stdout_log,
        account: session.name,
        guard,
    })
}

/// Fabric Loader for a version: from a base modpack Lunar already keeps in the profile, else from
/// the API's base modpack, downloaded and checked against its SHA-256.
async fn fabric_loader(
    ctx: &Ctx,
    meta: &api::LaunchMeta,
    version: &str,
    major: &str,
) -> Result<String> {
    if let Ok(v) = ctx.install.fabric_loader_version(version, major) {
        return Ok(v);
    }
    let missing = || Error::MissingFiles {
        version: version.into(),
        missing: "modpack base de Fabric".into(),
    };
    let pack = meta.base_modpack.as_ref().ok_or_else(missing)?;
    let (Some(url), Some(hash)) = (pack.mrpack_url.as_deref(), pack.hash.as_deref()) else {
        return Err(missing());
    };
    let hash = crate::paths::check_hex(hash)?.to_lowercase();
    let file = ctx
        .app_dir
        .join("cache")
        .join(format!("modpack-{}.mrpack", &hash[..16.min(hash.len())]));
    let cached_ok = std::fs::read(&file)
        .ok()
        .is_some_and(|b| download::sha256_hex(&b) == hash);
    if !cached_ok {
        let bytes = ctx
            .http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        if download::sha256_hex(&bytes) != hash {
            return Err(Error::Invalid(
                "El modpack base llegó dañado (sha256 distinto).".into(),
            ));
        }
        download::write_atomic(&file, &bytes)?;
    }
    install::loader_from_mrpack(&file, version)?.ok_or_else(missing)
}

/// `%APPDATA%\.minecraft`, the game dir the official launcher uses too.
pub fn minecraft_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".minecraft")
}

/// Account guards running at the same time share Lunar's ORIGINAL active account: a guard that
/// starts while another one runs must not take a temporary switch as the account to restore.
mod guards {
    use std::sync::Mutex;

    struct State {
        original: Option<String>,
        /// Accounts watched by running guards (an instance account can be watched twice).
        watched: Vec<String>,
    }

    static STATE: Mutex<State> = Mutex::new(State {
        original: None,
        watched: Vec::new(),
    });

    /// Registers a guard for `instance_account` and returns the account to restore. While
    /// other guards run, a current active account that one of them watches is the temporary
    /// switch of a refresh, so the shared original is kept; any other account is a deliberate
    /// choice and becomes the new original.
    pub fn begin(current_active: String, instance_account: &str) -> String {
        let mut s = STATE.lock().expect("not poisoned");
        let temporary = s.watched.contains(&current_active);
        if s.watched.is_empty() || s.original.is_none() || !temporary {
            s.original = Some(current_active);
        }
        s.watched.push(instance_account.to_string());
        s.original.clone().expect("set above")
    }

    /// A guard saw Lunar's active account change without a refresh: if it is not an account
    /// some guard watches, it is the user's choice and becomes the account to restore.
    pub fn observe(active: &str) {
        let mut s = STATE.lock().expect("not poisoned");
        if !s.watched.is_empty() && !s.watched.iter().any(|w| w == active) {
            s.original = Some(active.to_string());
        }
    }

    /// The account to restore right now (a later deliberate choice wins over an old snapshot).
    pub fn original() -> Option<String> {
        STATE.lock().expect("not poisoned").original.clone()
    }

    pub fn end(instance_account: &str) {
        let mut s = STATE.lock().expect("not poisoned");
        if let Some(i) = s.watched.iter().position(|w| w == instance_account) {
            s.watched.remove(i);
        }
        if s.watched.is_empty() {
            s.original = None;
        }
    }
}

/// For three minutes, watches Lunar's real `accounts.json`. Acts only on the signature of a
/// refresh by the official launcher: `instance_account` got a new token AND became active.
/// Then it puts `previous` back as active (only if that account still exists).
fn guard_active_account(
    path: PathBuf,
    instance_account: String,
    previous: String,
    baseline_expiry: Option<String>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for _ in 0..90 {
            std::thread::sleep(Duration::from_secs(2));
            let target = guards::original().unwrap_or_else(|| previous.clone());
            if let Some(GuardStep::Done) = guard_step(
                &path,
                &instance_account,
                &target,
                baseline_expiry.as_deref(),
            ) {
                break;
            }
        }
        guards::end(&instance_account);
    })
}

#[derive(Debug, PartialEq, Eq)]
enum GuardStep {
    /// Nothing happened yet, or the file is busy: keep watching.
    Wait,
    /// Restored, or a refresh happened that needs no fix: stop.
    Done,
}

/// One check, done while holding the file open with no sharing: nobody else can read, write,
/// rename or delete `accounts.json` between our read and our write, so no update of Lunar's is
/// lost. If someone else has it open, the open fails and we try again on the next tick.
fn guard_step(
    path: &Path,
    instance_account: &str,
    previous: &str,
    baseline_expiry: Option<&str>,
) -> Option<GuardStep> {
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::os::windows::fs::OpenOptionsExt;
    let Ok(mut f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
    else {
        return Some(GuardStep::Wait);
    };
    let mut text = String::new();
    f.read_to_string(&mut text).ok()?;
    let acc = Accounts::parse(&text).ok()?;
    let refreshed = acc.expires_at(instance_account).as_deref() != baseline_expiry;
    if !refreshed {
        if let Some(active) = acc.active_id() {
            guards::observe(active);
        }
        return Some(GuardStep::Wait);
    }
    if acc.active_id() != Some(instance_account) || !acc.contains(previous) {
        return Some(GuardStep::Done);
    }
    let fixed = accounts::replace_active_in_text(&text, previous).ok()?;
    // Crash safety: a full copy of the original sits next to the file until the new text is
    // on disk; `accounts::recover_backup` puts it back if the write was cut short.
    let backup = accounts::backup_path(path);
    let mut b = std::fs::File::create(&backup).ok()?;
    b.write_all(text.as_bytes()).ok()?;
    b.sync_all().ok()?;
    drop(b);
    f.seek(SeekFrom::Start(0)).ok()?;
    f.write_all(fixed.as_bytes()).ok()?;
    f.set_len(fixed.len() as u64).ok()?;
    f.sync_all().ok()?;
    let _ = std::fs::remove_file(&backup);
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
    fn guard_waits_while_someone_else_has_the_file_open() {
        let refreshed = REAL
            .replace(
                r#""activeAccountLocalId":"aaaa1111""#,
                r#""activeAccountLocalId":"bbbb2222""#,
            )
            .replace("2020-01-01T00:00:00.000Z", "2031-01-01T00:00:00.000Z");
        let (_d, p) = file(&refreshed);
        let held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&p)
                .unwrap()
        };
        assert_eq!(
            guard_step(&p, "bbbb2222", "aaaa1111", Some("2020-01-01T00:00:00.000Z")),
            Some(GuardStep::Wait)
        );
        drop(held);
        assert_eq!(
            guard_step(&p, "bbbb2222", "aaaa1111", Some("2020-01-01T00:00:00.000Z")),
            Some(GuardStep::Done)
        );
    }

    #[test]
    fn overlapping_guards_share_the_original_account() {
        // B starts while A is active; Lunar switches to B for a refresh; D starts: keep A.
        let first = guards::begin("acc-a".into(), "acc-b");
        let second = guards::begin("acc-b".into(), "acc-d");
        assert_eq!((first.as_str(), second.as_str()), ("acc-a", "acc-a"));
        // The user picks C by hand; E starts: C is a deliberate choice and becomes the original.
        assert_eq!(guards::begin("acc-c".into(), "acc-e"), "acc-c");
        guards::end("acc-b");
        guards::end("acc-d");
        guards::end("acc-e");
        assert_eq!(guards::begin("acc-z".into(), "acc-y"), "acc-z");
        // While watching, the user switches to W by hand: W becomes the target.
        guards::observe("acc-w");
        assert_eq!(guards::original().as_deref(), Some("acc-w"));
        // A switch to a watched account (a refresh in progress) does not count.
        guards::observe("acc-y");
        assert_eq!(guards::original().as_deref(), Some("acc-w"));
        guards::end("acc-y");
    }

    #[test]
    fn a_claimed_instance_cannot_be_claimed_twice() {
        let d = tempfile::tempdir().unwrap();
        let c = Claim::take(d.path(), "dup-test", d.path()).unwrap();
        assert!(Claim::take(d.path(), "dup-test", d.path()).is_err());
        drop(c);
        assert!(Claim::take(d.path(), "dup-test", d.path()).is_ok());
    }

    #[test]
    fn running_file_must_match_a_live_process() {
        let d = tempfile::tempdir().unwrap();
        assert!(running_client(d.path()).is_none());
        let me = crate::procs::query(std::process::id()).unwrap();
        std::fs::write(
            d.path().join(RUNNING_FILE),
            format!(
                r#"{{"pid":{},"created":{}}}"#,
                std::process::id(),
                me.created
            ),
        )
        .unwrap();
        assert_eq!(
            running_client(d.path()),
            Some((std::process::id(), me.created))
        );
        std::fs::write(
            d.path().join(RUNNING_FILE),
            format!(r#"{{"pid":{},"created":1}}"#, std::process::id()),
        )
        .unwrap();
        assert!(
            running_client(d.path()).is_none(),
            "PID reused by another process"
        );
        assert!(Claim::take(d.path(), "running-test", d.path()).is_ok());
        std::fs::write(d.path().join(RUNNING_FILE), "{not json").unwrap();
        assert_eq!(running_state(d.path()), Running::Unknown);
        assert!(
            Claim::take(d.path(), "running-test2", d.path()).is_err(),
            "fail closed"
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
