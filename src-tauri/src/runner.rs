//! One launch, start to finish: version data, checks, account, isolation, command, process.
//!
//! Accounts: SnLauncher never writes Lunar's `accounts.json`. An instance that uses Lunar's
//! active account talks to the official launcher (when open) to refresh it; refreshing the
//! account that is already active changes nothing else. An isolated instance that starts with
//! another account gets a dead IPC port, so the official launcher can never make that account
//! active behind the user's back; if its token expired, the user refreshes it once in Lunar.

use crate::download::{self, OnProgress};
use crate::error::{Error, Result};
use crate::isolation;
use crate::launch::{self, FabricInputs, Inputs};
use crate::lock::{FileLock, lock_path};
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
    /// The instance's settings file and its uid: once the instance is claimed the file must
    /// still be that instance's, so a launch never revives one deleted a moment before nor
    /// starts another one that took its id.
    pub saved: Option<(&'a Path, &'a str)>,
    /// Hard cap on the client's commit, in MB (see `job`); `None` leaves it uncapped.
    pub memory_cap_mb: Option<u64>,
    /// Server to join on start.
    pub server: Option<&'a str>,
}

#[derive(Clone)]
pub struct Started {
    pub pid: u32,
    pub created: u64,
    /// Command line with the token hidden.
    pub command: String,
    pub stdout_log: PathBuf,
    /// Account the game starts with (the active one of the accounts file it reads).
    pub account: String,
    /// Why the memory cap asked for could not be set (the client runs without it).
    pub cap_failed: Option<String>,
    /// The job that caps it, for the guardian to watch from the first moment.
    pub job: Option<std::sync::Arc<crate::job::Job>>,
}

/// One preparation at a time inside this process; files shared with other processes are
/// guarded by the per-build and per-natives file locks.
static PREPARE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Waits until no launch is preparing files, and keeps the next one waiting meanwhile. Only
/// from a thread of its own, never from async code.
pub fn no_preparations() -> tokio::sync::MutexGuard<'static, ()> {
    PREPARE.blocking_lock()
}

/// Holds an instance until dropped: a lock file shared by every SnLauncher process (app, CLI,
/// dev tools), kept outside the instance folder so removing the folder never fights it.
pub struct Claim {
    _lock: FileLock,
}

impl Claim {
    pub fn take(app_dir: &Path, id: &str, inst_dir: Option<&Path>) -> Result<Self> {
        let lock = FileLock::try_acquire(&lock_path(app_dir, &format!("instance-{id}")))
            .ok_or_else(|| {
                Error::Invalid(format!("La instancia {id} ya se está abriendo o cerrando."))
            })?;
        match procs::scan_instance(app_dir, id) {
            procs::Scan::Found(pid, _) => {
                return Err(Error::Invalid(format!(
                    "La instancia {id} ya está abierta (proceso {pid})."
                )));
            }
            procs::Scan::NotFound => {}
            procs::Scan::Unsure => {
                // Some Java process could not be read: fall back to the PID record.
                if let Some(inst_dir) = inst_dir
                    && recorded_alive(inst_dir)
                {
                    return Err(Error::Invalid(format!(
                        "No puedo confirmar si la instancia {id} sigue abierta (un Java no se deja leer). Cerrala y volvé a intentar."
                    )));
                }
            }
        }
        Ok(Self { _lock: lock })
    }
}

const RUNNING_FILE: &str = "running.json";

/// `true` unless the recorded client (PID + creation time) is certainly gone.
fn recorded_alive(inst_dir: &Path) -> bool {
    let text = match std::fs::read_to_string(inst_dir.join(RUNNING_FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    };
    let parsed = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| {
            Some((
                u32::try_from(v.get("pid")?.as_u64()?).ok()?,
                v.get("created")?.as_u64()?,
            ))
        });
    match parsed {
        Some((pid, created)) => procs::state(pid, created) != procs::State::Gone,
        None => true,
    }
}

/// The client this instance has open, found by its command-line marker.
pub fn running_client(app_dir: &Path, id: &str) -> Option<(u32, u64)> {
    procs::find_instance(app_dir, id)
}

/// Deletes an instance's folder (its settings, logs and, when isolated, its own data and mods;
/// never Lunar's files), refusing while a client of it is open or starting.
pub fn remove_instance(app_dir: &Path, id: &str) -> Result<()> {
    let dir = app_dir.join("instances").join(crate::paths::check_id(id)?);
    let _claim = Claim::take(app_dir, id, Some(&dir))?;
    if !dir.exists() {
        return Err(Error::UnknownInstance(id.to_string()));
    }
    isolation::remove(&dir)
}

/// Deletes several instances' folders, all or none: every claim is taken first (one open
/// client stops it all), then every folder is renamed aside (one locked folder puts the
/// others back), and only then are they deleted.
pub fn remove_instances(app_dir: &Path, ids: &[String]) -> Result<()> {
    let mut claims = Vec::new();
    let mut dirs = Vec::new();
    for id in ids {
        let dir = app_dir.join("instances").join(crate::paths::check_id(id)?);
        claims.push(Claim::take(app_dir, id, Some(&dir))?);
        dirs.push(dir);
    }
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for dir in dirs.iter().filter(|d| d.exists()) {
        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("x");
        let aside = dir.with_file_name(format!(".trash-{name}-{}", uuid::Uuid::new_v4().simple()));
        if let Err(e) = std::fs::rename(dir, &aside) {
            for (from, to) in staged.into_iter().rev() {
                let _ = std::fs::rename(&to, &from);
            }
            return Err(Error::Invalid(format!(
                "No pude borrar {} (algún programa tiene abierto un archivo suyo): {e}",
                dir.display()
            )));
        }
        staged.push((dir.clone(), aside));
    }
    drop(claims);
    for (_, aside) in &staged {
        // A leftover is swept on the next start (`sweep_trash`).
        let _ = isolation::remove(aside);
    }
    Ok(())
}

/// Deletes folders a deletion renamed aside but could not finish removing.
pub fn sweep_trash(app_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(app_dir.join("instances")) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(".trash-") {
            let _ = isolation::remove(&e.path());
        }
    }
}

pub async fn launch(ctx: &Ctx, req: &Request<'_>) -> Result<Started> {
    let li = &ctx.install;
    let instance_id = req.instance_id;
    // First start, list not here yet: wait for it a little (the built-in fallback lacks the
    // asset index of versions Lunar never ran on this PC).
    if !versions::has_live() {
        let id = li.installation_id();
        let wait = std::time::Duration::from_secs(15);
        let _ = tokio::time::timeout(wait, versions::refresh(&ctx.app_dir, &id)).await;
    }
    // The version as Lunar's list says now, read once: a refresh during this launch never
    // mixes two answers (loader, module, folder and assets all come from here).
    let entry =
        versions::lookup(req.version).ok_or_else(|| Error::UnknownVersion(req.version.into()))?;
    if req.account.is_some() && !req.isolated {
        return Err(Error::Invalid(
            "Para elegir una cuenta la instancia tiene que tener carpeta propia; en las carpetas de Lunar el juego usa la cuenta activa de Lunar.".into(),
        ));
    }
    let inst_dir = ctx.instance_dir(instance_id)?;
    let _claim = Claim::take(&ctx.app_dir, instance_id, Some(&inst_dir))?;
    if let Some((file, uid)) = req.saved
        && crate::instances::uid_in(file).as_deref() != Some(uid)
    {
        return Err(Error::UnknownInstance(instance_id.into()));
    }
    // This attempt owns the instance now: say so before any wait (another launch may hold the
    // preparation lock), so the window shows it at once. A rejected attempt never gets here.
    (req.on_progress)(download::Progress {
        stage: "Preparando",
        done: 0,
        total: 0,
    });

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
    // Nobody signed in: say so now, not after downloading hundreds of MB. An instance with its
    // own folder may still have the account it used last.
    let has_accounts = |file: &Path| Accounts::read(file).is_ok_and(|a| !a.is_empty());
    let own = inst_dir.join("data/settings/game/accounts.json");
    if !has_accounts(&li.accounts_path()) && !(req.isolated && has_accounts(&own)) {
        return Err(Error::NoAccount);
    }

    let cache_dir = ctx.app_dir.join("cache");
    let major = if versions::valid_version(&entry.major) {
        entry.major.clone()
    } else {
        versions::profile_major(req.version)
    };
    let installation_id = li.installation_id();

    let (meta, natives_dir, data_dir, build_dir, fabric_loader, asset_index) = {
        let _lock = PREPARE.lock().await;
        let answer = api::fetch(
            &ctx.http,
            req.version,
            &entry.module,
            &installation_id,
            &cache_dir,
        )
        .await;
        let (entry, fetched) = match answer {
            Ok(f) => (entry, f),
            Err(e @ Error::MetaUnavailable(_)) => last_that_ran(&entry, &cache_dir).ok_or(e)?,
            Err(e) => return Err(e),
        };
        let loader = entry.loader();
        let build_dir = download::ensure_version(
            &ctx.http,
            li,
            &fetched.meta,
            &fetched.raw,
            &ctx.app_dir,
            fetched.live,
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
        // Lunar's list names the index (and where to get it); the built-in list only knows
        // the ones measured, which must already be on disk.
        // Online, the index the list names; offline (an older answer from the cache), the one
        // that worked with that answer, so a list refreshed meanwhile never breaks it.
        let remembered = cache_dir.join(format!("assets-{}-{}.json", req.version, entry.module));
        let index = if fetched.live {
            entry.assets.clone()
        } else {
            std::fs::read_to_string(&remembered)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .or_else(|| entry.assets.clone())
        };
        let asset_index = match &index {
            Some(index) => {
                download::ensure_assets(
                    &ctx.http,
                    li,
                    index,
                    req.version,
                    &ctx.app_dir,
                    &req.on_progress,
                )
                .await?
            }
            None => li.asset_index(req.version)?,
        };
        if let Some(index) = &index {
            let _ = download::write_atomic(&remembered, serde_json::to_string(index)?.as_bytes());
        }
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

    // Is this Lunar's active account? Then the official launcher may refresh it (harmless).
    // Otherwise keep the official launcher out with a dead IPC port.
    let lunar_active = Accounts::read(&li.accounts_path())
        .ok()
        .and_then(|a| a.active_id().map(str::to_string));
    let uses_lunar_active = lunar_active.as_deref() == Some(session.local_id.as_str());
    let expiring = accounts::is_expired(&session.expires_at, &accounts::iso_in(120));
    let ipc_port = if uses_lunar_active {
        if expiring && !install::official_launcher_open() {
            return Err(Error::SessionExpired(session.name.clone()));
        }
        None
    } else {
        if expiring {
            return Err(Error::AccountExpired(session.name.clone()));
        }
        Some(dead_port()?)
    };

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

    let java = li.java(&meta)?;
    let ui_dir = li.ui_dir(&meta)?;
    let game_dir = minecraft_dir();
    let plan = launch::build(&Inputs {
        java: &java,
        meta: &meta,
        version: req.version,
        instance_id,
        marker: &procs::marker(&ctx.app_dir, instance_id),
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
        fabric: fabric_loader.as_deref().map(|v| FabricInputs {
            loader_version: v,
            mods_dir: &mods_dir,
        }),
        log_config: &log_config,
        ichor_log: &logs_dir.join("ichor-boot.log"),
        crash_dir: &inst_dir.join("logs"),
        width: req.width,
        height: req.height,
        ipc_port,
        server: req.server,
    });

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
    // Without the cap the client still runs and the guardian's warnings still apply, but the
    // caller is told, so nobody believes it is protected.
    let capped = req
        .memory_cap_mb
        .map(|cap_mb| crate::job::cap(&child, pid, created, cap_mb * 1024 * 1024));
    let (job, cap_failed) = match capped {
        Some(Ok(job)) => (Some(std::sync::Arc::new(job)), None),
        Some(Err(e)) => (None, Some(e.to_string())),
        None => (None, None),
    };
    // Backup record for when the process list cannot be read (see `Claim::take`).
    let record = serde_json::json!({ "pid": pid, "created": created }).to_string();
    if let Err(e) = download::write_atomic(&inst_dir.join(RUNNING_FILE), record.as_bytes()) {
        let _ = child.kill();
        return Err(e);
    }
    Ok(Started {
        pid,
        created,
        command: plan.display(&session.access_token),
        stdout_log,
        account: session.name,
        cap_failed,
        job,
    })
}

/// Offline, and Lunar's list now names a module for this version that never ran here: the other
/// module's last answer still has all its files on disk, so the game can start with that one.
fn last_that_ran(
    entry: &versions::Entry,
    cache_dir: &Path,
) -> Option<(versions::Entry, api::Fetched)> {
    let found = versions::MODULES
        .iter()
        .filter(|m| **m != entry.module)
        .find_map(|m| api::cached(&entry.id, m, cache_dir))?;
    let entry = versions::Entry {
        module: found.module.clone(),
        // The list's index goes with its own module; this one's was saved when it ran.
        assets: None,
        ..entry.clone()
    };
    Some((entry, found))
}

/// A local TCP port nobody listens on: bound, read, released.
fn dead_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

/// Fabric Loader for a version: from a base modpack Lunar already keeps in the profile, else from
/// the API's base modpack, downloaded and checked against its SHA-256. The answer is saved per
/// version, so an offline launch still works after Lunar replaced the profile's modpack.
async fn fabric_loader(
    ctx: &Ctx,
    meta: &api::LaunchMeta,
    version: &str,
    major: &str,
) -> Result<String> {
    let saved = ctx
        .app_dir
        .join("cache")
        .join(format!("fabric-loader-{version}.txt"));
    // The saved answer belongs to one base modpack revision: reused only for that same one.
    let revision = meta
        .base_modpack
        .as_ref()
        .and_then(|p| p.hash.as_deref())
        .unwrap_or("none")
        .to_lowercase();
    match resolve_fabric_loader(ctx, meta, version, major).await {
        Ok(v) => {
            let line = format!("{revision} {v}");
            if std::fs::read_to_string(&saved).ok().as_deref() != Some(line.as_str()) {
                download::write_atomic(&saved, line.as_bytes())?;
            }
            Ok(v)
        }
        Err(e) => match std::fs::read_to_string(&saved)
            .ok()
            .and_then(|t| saved_loader(&t, &revision))
        {
            Some(v) => Ok(v),
            None => Err(e),
        },
    }
}

/// The loader in a saved `<revision> <loader>` line, when it is for `revision`.
fn saved_loader(text: &str, revision: &str) -> Option<String> {
    let (rev, v) = text.trim().split_once(' ')?;
    (rev == revision && valid_loader_version(v)).then(|| v.to_string())
}

/// A loader version as Fabric writes them (`0.18.2`): digits, dots, and the odd `+build`.
fn valid_loader_version(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 32
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
}

async fn resolve_fabric_loader(
    ctx: &Ctx,
    meta: &api::LaunchMeta,
    version: &str,
    major: &str,
) -> Result<String> {
    // Lunar's current base modpack names the loader its game expects now; the copy in Lunar's
    // profile folder is only as new as the last time Lunar itself ran that version (a 1.19.4
    // one from months ago named Fabric 0.15.9, which today's Lunar cannot start).
    match api_fabric_loader(ctx, meta, version, major).await {
        Ok(v) => Ok(v),
        Err(e) => ctx.install.fabric_loader_version(version, major).or(Err(e)),
    }
}

async fn api_fabric_loader(
    ctx: &Ctx,
    meta: &api::LaunchMeta,
    version: &str,
    major: &str,
) -> Result<String> {
    let missing = || Error::MissingFiles {
        version: version.into(),
        missing: "modpack base de Fabric".into(),
    };
    let pack = meta.base_modpack.as_ref().ok_or_else(missing)?;
    let (Some(url), Some(hash)) = (pack.mrpack_url.as_deref(), pack.hash.as_deref()) else {
        return Err(missing());
    };
    let hash = crate::paths::check_hex(hash)?.to_lowercase();
    let file = ctx.app_dir.join("cache").join(modpack_file(&hash));
    let cached_ok = std::fs::read(&file)
        .ok()
        .is_some_and(|b| download::sha256_hex(&b) == hash);
    // Lunar's profile folder may hold this very pack (same SHA-256): no download needed.
    let from_lunar =
        !cached_ok && copy_matching_pack(&ctx.install.profile_dir(major), &hash, &file);
    if !cached_ok && !from_lunar {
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

/// The name a base modpack is saved under, from its SHA-256.
pub fn modpack_file(hash: &str) -> String {
    let hash = hash.to_lowercase();
    format!("modpack-{}.mrpack", hash.get(..16).unwrap_or(&hash))
}

/// Copies the `.mrpack` in `dir` whose SHA-256 is `hash` to `dest`; `false` when none matches.
fn copy_matching_pack(dir: &Path, hash: &str, dest: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        p.extension().is_some_and(|x| x == "mrpack")
            && std::fs::read(&p).is_ok_and(|b| {
                download::sha256_hex(&b) == hash && download::write_atomic(dest, &b).is_ok()
            })
    })
}

/// `%APPDATA%\.minecraft`, the game dir the official launcher uses too.
pub fn minecraft_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".minecraft")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_lunar_pack_with_the_wanted_hash_is_reused() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("old.mrpack"), b"old pack").unwrap();
        std::fs::write(d.path().join("base-modpack.mrpack"), b"current pack").unwrap();
        let dest = d.path().join("cache").join("modpack.mrpack");
        let want = download::sha256_hex(b"current pack");
        assert!(copy_matching_pack(d.path(), &want, &dest));
        assert_eq!(std::fs::read(&dest).unwrap(), b"current pack");
        let other = download::sha256_hex(b"something else");
        assert!(!copy_matching_pack(
            d.path(),
            &other,
            &d.path().join("none.mrpack")
        ));
        assert!(!copy_matching_pack(&d.path().join("missing"), &want, &dest));
    }

    #[test]
    fn offline_the_module_that_ran_last_stands_in_for_a_new_default() {
        let d = tempfile::tempdir().unwrap();
        let entry = versions::Entry {
            id: "1.20.4".into(),
            major: "1.20".into(),
            module: "fabric".into(),
            assets: Some(versions::AssetsRef {
                id: "12".into(),
                url: "https://piston-meta.mojang.com/x".into(),
                sha1: "aa".into(),
            }),
        };
        assert!(last_that_ran(&entry, d.path()).is_none(), "never ran here");
        std::fs::write(
            d.path().join("launch-1.20.4-lunar.json"),
            api::tests::SAMPLE,
        )
        .unwrap();
        let (old, fetched) = last_that_ran(&entry, d.path()).unwrap();
        assert_eq!((old.module.as_str(), old.assets.as_ref()), ("lunar", None));
        assert_eq!(old.loader(), Loader::OptiFine);
        assert_eq!(old.major, "1.20");
        assert!(!fetched.live);
    }

    #[test]
    fn a_claimed_instance_cannot_be_claimed_twice() {
        let d = tempfile::tempdir().unwrap();
        let c = Claim::take(d.path(), "dup-test", None).unwrap();
        assert!(Claim::take(d.path(), "dup-test", None).is_err());
        drop(c);
        assert!(Claim::take(d.path(), "dup-test", None).is_ok());
    }

    #[test]
    fn saved_loader_needs_the_same_revision() {
        assert_eq!(
            saved_loader("abc 0.18.2\n", "abc").as_deref(),
            Some("0.18.2")
        );
        assert_eq!(saved_loader("abc 0.18.2", "def"), None);
        assert_eq!(
            saved_loader("0.18.2", "abc"),
            None,
            "old format without revision"
        );
        assert_eq!(saved_loader("abc ../x", "abc"), None);
    }

    #[test]
    fn loader_versions_are_checked() {
        assert!(valid_loader_version("0.18.2"));
        assert!(valid_loader_version("0.16.14+build.1"));
        assert!(!valid_loader_version(""));
        assert!(!valid_loader_version("0.18 -Dx=y"));
        assert!(!valid_loader_version("../x"));
    }

    #[test]
    fn dead_port_has_no_listener() {
        let port = dead_port().unwrap();
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        assert!(std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err());
    }
}
