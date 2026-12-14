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

    pub fn instance_dir(&self, instance_id: &str) -> PathBuf {
        self.app_dir.join("instances").join(instance_id)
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

#[derive(Debug, Clone)]
pub struct Started {
    pub pid: u32,
    pub created: u64,
    /// Command line with the token hidden.
    pub command: String,
    pub stdout_log: PathBuf,
    pub account: String,
}

pub async fn launch(ctx: &Ctx, req: &Request<'_>) -> Result<Started> {
    let li = &ctx.install;
    let loader =
        versions::loader(req.version).ok_or_else(|| Error::UnknownVersion(req.version.into()))?;
    let fetched = api::fetch(
        &ctx.http,
        req.version,
        loader.module(),
        &li.installation_id(),
        &ctx.app_dir.join("cache"),
    )
    .await?;
    let meta = &fetched.meta;
    download::ensure_version(
        &ctx.http,
        li,
        meta,
        &fetched.raw,
        &ctx.app_dir.join("cache").join("sha1-cache.json"),
        &req.on_progress,
    )
    .await?;

    let missing = li.missing_files(meta);
    if !missing.is_empty() {
        return Err(Error::MissingFiles {
            version: req.version.into(),
            missing: missing.join(", "),
        });
    }
    let major = versions::profile_major(req.version);
    let asset_index = li.asset_index(req.version)?;

    let lunar_accounts = Accounts::read(&li.accounts_path()).map_err(|_| Error::NoAccount)?;
    let account_id = match (req.isolated, req.account) {
        (true, Some(name)) => Some(
            lunar_accounts
                .id_by_name(name)
                .ok_or_else(|| Error::Invalid(format!("Lunar no tiene la cuenta {name}.")))?,
        ),
        _ => None,
    };
    let session = lunar_accounts
        .session(account_id.as_deref())
        .ok_or(Error::NoAccount)?;
    if accounts::is_expired(&session.expires_at, &accounts::iso_in(120))
        && !install::official_launcher_open()
    {
        return Err(Error::SessionExpired(session.name.clone()));
    }

    let inst_dir = ctx.instance_dir(req.instance_id);
    let (data_dir, mods_dir, logs_dir) = if req.isolated {
        let data = inst_dir.join("data");
        isolation::prepare(&li.root, &data, &major, account_id.as_deref())?;
        let logs = data.join("profiles").join(&major).join("logs");
        (data, inst_dir.join("mods"), logs)
    } else {
        let prof = li.profile_dir(&major);
        (li.root.clone(), prof.join("mods"), prof.join("logs"))
    };
    std::fs::create_dir_all(&logs_dir)?;
    let log_config = inst_dir.join("log4j2.xml");
    std::fs::create_dir_all(&inst_dir)?;
    std::fs::write(&log_config, launch::log4j_config(&logs_dir))?;

    let natives_dir = natives::ensure(meta, &li.multiver(), &ctx.app_dir.join("natives"))?;
    let loader_version = match loader {
        Loader::Fabric => Some(li.fabric_loader_version(req.version, &major)?),
        Loader::OptiFine => None,
    };
    if loader == Loader::Fabric {
        std::fs::create_dir_all(&mods_dir)?;
    }

    let java = li.java(meta);
    let game_dir = minecraft_dir();
    let plan = launch::build(&Inputs {
        java: &java,
        meta,
        version: req.version,
        instance_id: req.instance_id,
        ram_mb: req.ram_mb,
        session: &session,
        installation_id: &li.installation_id(),
        data_dir: &data_dir,
        game_dir: &game_dir,
        multiver: &li.multiver(),
        natives_dir: &natives_dir,
        ui_dir: &li.ui_dir(meta),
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

    // The official launcher makes a refreshed account active in Lunar's real file. Undo that
    // for an isolated instance that starts with an account other than Lunar's active one.
    if let (Some(id), Some(prev)) = (account_id.as_deref(), lunar_accounts.active_id())
        && id != prev
    {
        guard_active_account(li.accounts_path(), id.to_string(), prev.to_string());
    }

    let stdout_log = inst_dir.join("logs").join("stdout.log");
    let pid = launch::spawn(&plan, &stdout_log)?;
    let created = procs::query(pid).map(|p| p.created).unwrap_or_default();
    Ok(Started {
        pid,
        created,
        command: plan.display(&session.access_token),
        stdout_log,
        account: session.name,
    })
}

/// `%APPDATA%\.minecraft`, the game dir the official launcher uses too.
pub fn minecraft_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(".minecraft")
}

/// Watches Lunar's `accounts.json` for three minutes; if it becomes `instance_account` active,
/// puts `previous` back, touching nothing but that one value.
fn guard_active_account(path: PathBuf, instance_account: String, previous: String) {
    std::thread::spawn(move || {
        for _ in 0..90 {
            std::thread::sleep(Duration::from_secs(2));
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(acc) = Accounts::parse(&text) else {
                continue;
            };
            if acc.active_id() == Some(instance_account.as_str()) {
                if let Ok(fixed) = accounts::replace_active_in_text(&text, &previous) {
                    let _ = write_atomic(&path, &fixed);
                }
                return;
            }
        }
    });
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("json.snl-tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
