//! Brings a version's files up to date in Lunar's own folders, the same files and layout the
//! official launcher writes, so both launchers keep sharing them.
//!
//! Every file is checked by SHA-1 (the API's `size` is not reliable) and only what changed is
//! downloaded. Checked hashes are cached by path, length and mtime so a launch does not re-hash
//! hundreds of megabytes. Names from Lunar are joined with `paths::join_under`, temp files are
//! unique per write, archives are extracted into a staging folder and moved into place only when
//! complete, and the Java runtime is accepted only when Azul Systems signed it.

use crate::error::{Error, Result};
use crate::lunar::api::{ArtifactKind, LaunchMeta};
use crate::lunar::install::LunarInstall;
use crate::paths::join_under;
use crate::signature;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Parallel downloads at most.
const PARALLEL: usize = 6;

/// Hosts a Java runtime may come from (Lunar points at Azul's CDN, with its own cache as fallback).
const JRE_HOSTS: &[&str] = &["cdn.azul.com", "jre-cache.lunarclientprod.com"];

/// Progress for the UI: a stage label and counts.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub done: usize,
    pub total: usize,
}

pub type OnProgress = Arc<dyn Fn(Progress) + Send + Sync>;

/// A file that must exist at `path` with `sha1`, downloadable from `url`.
#[derive(Debug, Clone)]
struct Wanted {
    path: PathBuf,
    sha1: String,
    url: String,
}

/// SHA-1 cache: path -> (length, mtime in nanoseconds, sha1).
#[derive(Default, Serialize, Deserialize)]
pub struct HashCache {
    entries: HashMap<String, (u64, u128, String)>,
}

impl HashCache {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, serde_json::to_string(self)?.as_bytes())
    }

    /// SHA-1 of the file, from the cache when length and mtime did not change. `None` when the
    /// file does not exist.
    pub fn sha1_of(&mut self, file: &Path) -> Option<String> {
        let (len, mtime) = stamp(file)?;
        let key = file.display().to_string();
        if let Some((l, mt, sha)) = self.entries.get(&key)
            && *l == len
            && *mt == mtime
        {
            return Some(sha.clone());
        }
        let sha = sha1_file(file).ok()?;
        self.entries.insert(key, (len, mtime, sha.clone()));
        Some(sha)
    }

    /// Forgets the files that are gone.
    pub fn prune(&mut self) {
        self.entries.retain(|file, _| Path::new(file).exists());
    }

    /// Records the SHA-1 of a file with the stamp it had when we verified it.
    pub fn record_stamped(&mut self, file: &Path, sha1: &str, (len, mtime): (u64, u128)) {
        self.entries
            .insert(file.display().to_string(), (len, mtime, sha1.to_string()));
    }

    /// Records the SHA-1 of a file we just wrote ourselves (already verified).
    pub fn record(&mut self, file: &Path, sha1: &str) {
        if let Some((len, mtime)) = stamp(file) {
            self.entries
                .insert(file.display().to_string(), (len, mtime, sha1.to_string()));
        }
    }
}

/// Length and modification time (nanoseconds) of a file.
fn stamp(file: &Path) -> Option<(u64, u128)> {
    let meta = std::fs::metadata(file).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), mtime))
}

pub fn sha1_file(file: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(file)?;
    let mut h = sha1_smol::Sha1::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.digest().to_string())
}

/// Parses Lunar's index format: one `name sha1 size mtime` per line. Lines whose name could
/// leave the target folder are dropped later by `join_under`.
pub fn parse_index(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split(' ');
            let name = it.next()?.trim();
            let sha = it.next()?.trim();
            (!name.is_empty() && sha.len() == 40 && sha.chars().all(|c| c.is_ascii_hexdigit()))
                .then(|| (name.to_string(), sha.to_string()))
        })
        .collect()
}

/// Makes every file of `meta` present and current: artifacts, JRE, game UI and textures.
/// `cache_dir` keeps the SHA-1 cache and the last UI and texture indexes, so a version that is
/// complete on disk still starts without network. `online` is false when `meta` came from the
/// offline cache: cosmetic textures are then not even tried.
pub async fn ensure_version(
    http: &reqwest::Client,
    li: &LunarInstall,
    meta: &LaunchMeta,
    raw_meta: &serde_json::Value,
    app_dir: &Path,
    online: bool,
    on: &OnProgress,
) -> Result<PathBuf> {
    let cache_file = hash_cache_file(app_dir);
    let mut cache = HashCache::load(&cache_file);
    let done = update_version(http, li, meta, raw_meta, app_dir, online, on, &mut cache).await;
    // Saved however it went: a failure near the end never costs hashing everything again.
    let saved = cache.save(&cache_file);
    let build_dir = done?;
    saved?;
    Ok(build_dir)
}

/// The SHA-1 cache of the app folder.
pub fn hash_cache_file(app_dir: &Path) -> PathBuf {
    app_dir.join("cache").join("sha1-cache.json")
}

#[allow(clippy::too_many_arguments)]
async fn update_version(
    http: &reqwest::Client,
    li: &LunarInstall,
    meta: &LaunchMeta,
    raw_meta: &serde_json::Value,
    app_dir: &Path,
    online: bool,
    on: &OnProgress,
    cache: &mut HashCache,
) -> Result<PathBuf> {
    let cache_dir = app_dir.join("cache");

    // 1. Artifacts (class path, natives, external files) into the content-addressed store:
    // linked from Lunar's own folder when it already has the right file, else downloaded.
    let store = Store::new(app_dir);
    let mv = li.multiver();
    let mut wanted = Vec::new();
    let artifacts: Vec<_> = meta
        .launch_type_data
        .artifacts
        .iter()
        .filter(|a| a.kind != ArtifactKind::Other)
        .collect();
    let total = artifacts.len();
    for (i, a) in artifacts.into_iter().enumerate() {
        // Hashing the files Lunar already has can take a while the first time.
        on(Progress {
            stage: "Revisando archivos del juego",
            done: i,
            total,
        });
        let existing = join_under(&mv, &a.name)?;
        if store.adopt(cache, &existing, &a.sha1)? {
            continue;
        }
        wanted.push(Wanted {
            path: store.path_of(&a.sha1)?,
            sha1: a.sha1.clone(),
            url: a.url.clone(),
        });
    }
    on(Progress {
        stage: "Revisando archivos del juego",
        done: total,
        total,
    });
    fetch_all(
        http,
        cache,
        wanted,
        "Actualizando archivos del juego",
        on,
        Effort::All,
    )
    .await?;
    let build_dir = store.build_dir(cache, &app_dir.join("builds"), meta)?;

    // 2. Java.
    let java = li.java(meta)?;
    if java_ok(&java).is_err() {
        on(Progress {
            stage: "Descargando Java",
            done: 0,
            total: 1,
        });
        let dl = raw_meta
            .pointer("/jre/download")
            .ok_or_else(|| Error::Invalid("La API no dio el Java.".into()))?;
        let urls = ["url", "fallbackUrl"]
            .iter()
            .filter_map(|k| dl.get(*k).and_then(|v| v.as_str()));
        let dest = java_root(li, meta)?;
        let rel = java
            .strip_prefix(&dest)
            .map_err(|_| Error::Invalid("Ruta de Java inesperada.".into()))?
            .to_path_buf();
        // Each candidate is installed and checked before it counts: a server that answers 200
        // with a broken archive must not hide the fallback.
        let mut last_err = Error::Invalid("Ninguna URL de Java es confiable.".into());
        let mut installed = false;
        let jre_http = jre_client()?;
        for url in urls.filter(|u| jre_host_ok(u)) {
            let attempt = match get_bytes(&jre_http, url).await {
                Ok(bytes) => install_archive(&bytes, &dest, &[], |root| java_ok(&root.join(&rel))),
                Err(e) => Err(e),
            };
            match attempt {
                Ok(()) => {
                    installed = true;
                    break;
                }
                Err(e) => last_err = e,
            }
        }
        if !installed {
            return Err(last_err);
        }
    }

    // 3. Game UI: source zip, then its assets. A UI folder counts as complete only with our
    // marker, which lists every file of the source zip; one without it (made by the official
    // launcher, or interrupted) is checked against the zip and replaced if anything is missing.
    let ui_dir = li.ui_dir(meta)?;
    if !ui_marked_complete(&ui_dir) {
        on(Progress {
            stage: "Verificando la interfaz de Lunar",
            done: 0,
            total: 1,
        });
        let url = raw_meta
            .pointer("/ui/sourceUrl")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let bytes = get_bytes(http, url).await?;
        if sha1_bytes(&bytes) != meta.ui.source_sha1 {
            return Err(Error::Invalid(
                "La interfaz descargada no coincide con su sha1.".into(),
            ));
        }
        let listing = zip_listing(&bytes)?;
        // `assets` is downloaded apart from the source zip and re-verified file by file below:
        // a repair keeps it instead of leaving the UI without assets.
        install_archive(&bytes, &ui_dir, &["assets"], |dir| {
            if files_match(dir, &listing) {
                Ok(())
            } else {
                Err(Error::Invalid(
                    "La interfaz está incompleta o dañada.".into(),
                ))
            }
        })?;
        let marker: String = listing
            .iter()
            .map(|(n, sha)| format!("{sha} {n}\n"))
            .collect();
        write_atomic(&ui_dir.join(UI_MARKER), marker.as_bytes())?;
    }
    if let Some(entries) = indexed(http, raw_meta, "ui/assets", &cache_dir, "ui-index").await? {
        let assets = ui_dir.join("assets");
        let wanted = to_wanted(&assets, entries)?;
        fetch_all(
            http,
            cache,
            wanted,
            "Actualizando la interfaz",
            on,
            Effort::All,
        )
        .await?;
    }

    // 4. Textures (cosmetics and the like). Cosmetic only: if they cannot be updated (offline,
    // index unavailable or damaged, too slow) the game starts with the textures already on disk.
    let textures = if online {
        let deadline = std::time::Instant::now() + TEXTURES_BUDGET;
        let work = async {
            match indexed(http, raw_meta, "textures", &cache_dir, "textures-index").await? {
                Some(entries) => {
                    let wanted = to_wanted(&li.textures_dir(), entries)?;
                    fetch_all(
                        http,
                        cache,
                        wanted,
                        "Actualizando texturas",
                        on,
                        Effort::Best { until: deadline },
                    )
                    .await
                }
                None => Ok(0),
            }
        };
        match tokio::time::timeout(TEXTURES_BUDGET, work).await {
            Ok(r) => r,
            Err(_) => Err(Error::Invalid("Texturas: tiempo agotado.".into())),
        }
    } else {
        Err(Error::Invalid("Sin conexión.".into()))
    };
    if textures.is_ok_and(|skipped| skipped == 0) {
        return Ok(build_dir);
    }
    on(Progress {
        stage: "Texturas sin actualizar (se usan las que ya hay)",
        done: 0,
        total: 0,
    });
    Ok(build_dir)
}

/// A runtime is usable when javaw.exe, java.exe and the server jvm.dll are there and carry
/// Azul Systems' signature (true of every JRE Lunar ships), and the class library
/// (`lib/modules`) and `release` file an interrupted extraction would miss are present.
fn java_ok(javaw: &Path) -> Result<()> {
    let bad =
        || Error::Invalid("El Java no está completo o no tiene la firma de Azul Systems.".into());
    let bin = javaw.parent().ok_or_else(bad)?;
    let home = bin.parent().ok_or_else(bad)?;
    let signed = [
        javaw.to_path_buf(),
        bin.join("java.exe"),
        bin.join("server").join("jvm.dll"),
    ];
    // Files an interrupted extraction could leave out while the signed binaries are there.
    let needed = [
        "jli.dll",
        "java.dll",
        "jimage.dll",
        "zip.dll",
        "net.dll",
        "nio.dll",
    ];
    let layout = home.join("release").is_file()
        && std::fs::metadata(home.join("lib").join("modules")).is_ok_and(|m| m.len() > 1_000_000)
        && needed.iter().all(|d| bin.join(d).is_file());
    if layout && signed.iter().all(|f| f.is_file() && signature::is_azul(f)) {
        Ok(())
    } else {
        Err(bad())
    }
}

const UI_MARKER: &str = ".snl-ui-complete";

/// Longest a launch waits for cosmetic textures; what is not done by then is fetched next time.
const TEXTURES_BUDGET: std::time::Duration = std::time::Duration::from_secs(120);

/// Longest a launch waits for sounds and languages, a few hundred MB the first time a version
/// runs; the rest comes with the next launch.
const ASSETS_BUDGET: std::time::Duration = std::time::Duration::from_secs(300);

/// `true` when our marker is there and every file it lists has its recorded SHA-1.
fn ui_marked_complete(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join(UI_MARKER)) else {
        return false;
    };
    let listing: Option<Vec<(String, String)>> = text
        .lines()
        .map(|l| {
            l.split_once(' ')
                .map(|(sha, n)| (n.to_string(), sha.to_string()))
        })
        .collect();
    listing.is_some_and(|l| !l.is_empty() && files_match(dir, &l))
}

/// Every `(name, sha1)` exists under `dir` with that SHA-1.
fn files_match(dir: &Path, listing: &[(String, String)]) -> bool {
    listing.iter().all(|(name, sha)| {
        join_under(dir, name)
            .ok()
            .and_then(|p| sha1_file(&p).ok())
            .is_some_and(|got| got == *sha)
    })
}

/// Names and SHA-1s of the files in a zip.
fn zip_listing(bytes: &[u8]) -> Result<Vec<(String, String)>> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i)?;
        if !e.is_file() {
            continue;
        }
        let Some(name) = e.enclosed_name() else {
            continue;
        };
        let name = name.to_string_lossy().replace('\\', "/");
        let mut buf = Vec::new();
        e.read_to_end(&mut buf)?;
        out.push((name, sha1_bytes(&buf)));
    }
    Ok(out)
}

fn java_root(li: &LunarInstall, meta: &LaunchMeta) -> Result<PathBuf> {
    Ok(li
        .root
        .join("jre")
        .join(crate::paths::check_hex(&meta.jre.folder_checksum)?))
}

/// A client for the Java download whose redirects must stay on HTTPS and on `JRE_HOSTS`.
fn jre_client() -> Result<reqwest::Client> {
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > 5 {
            attempt.error("demasiadas redirecciones")
        } else if jre_host_ok(attempt.url().as_str()) {
            attempt.follow()
        } else {
            attempt.error("redirección a un host no permitido")
        }
    });
    Ok(reqwest::Client::builder()
        .user_agent(concat!("SnLauncher/", env!("CARGO_PKG_VERSION")))
        .redirect(policy)
        .connect_timeout(std::time::Duration::from_secs(15))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()?)
}

fn jre_host_ok(url: &str) -> bool {
    url.strip_prefix("https://")
        .and_then(|rest| rest.split('/').next())
        .is_some_and(|host| JRE_HOSTS.contains(&host))
}

/// An index (`<key>/indexUrl` + `<key>/baseUrl`): live when the network answers, else the copy
/// saved by the last successful launch. `None` when the API gives no index.
async fn indexed(
    http: &reqwest::Client,
    raw: &serde_json::Value,
    key: &str,
    cache_dir: &Path,
    name: &str,
) -> Result<Option<(String, Vec<(String, String)>)>> {
    let (Some(index_url), Some(base)) = (
        raw.pointer(&format!("/{key}/indexUrl"))
            .and_then(|v| v.as_str()),
        raw.pointer(&format!("/{key}/baseUrl"))
            .and_then(|v| v.as_str()),
    ) else {
        return Ok(None);
    };
    let want_sha = index_sha(raw, key);
    let valid = |t: &str| {
        want_sha
            .as_deref()
            .is_none_or(|w| sha1_bytes(t.as_bytes()) == w)
    };
    let Some(file) = index_file(raw, key, name) else {
        return Ok(None);
    };
    let saved = cache_dir.join(file);
    let text = match get_text(http, index_url).await {
        Ok(t) if valid(&t) => {
            write_atomic(&saved, t.as_bytes())?;
            t
        }
        live => {
            let cached = std::fs::read_to_string(&saved).ok().filter(|t| valid(t));
            match (cached, live) {
                (Some(t), _) => t,
                (None, Err(e)) => return Err(e),
                (None, Ok(_)) => {
                    return Err(Error::Invalid(format!(
                        "El índice {name} llegó dañado (sha1 distinto)."
                    )));
                }
            }
        }
    };
    Ok(Some((base.to_string(), parse_index(&text))))
}

fn index_sha(raw: &serde_json::Value, key: &str) -> Option<String> {
    raw.pointer(&format!("/{key}/indexSha1"))
        .and_then(|v| v.as_str())
        .map(str::to_lowercase)
}

/// The name of the saved copy of an index: one per expected checksum (or per URL when there is
/// none), so a newer index published at the same URL never replaces the copy an older build
/// still expects.
fn index_file(raw: &serde_json::Value, key: &str, name: &str) -> Option<String> {
    let url = raw.pointer(&format!("/{key}/indexUrl"))?.as_str()?;
    let sha = index_sha(raw, key)
        .and_then(|s| s.get(..16).map(str::to_string))
        .unwrap_or_else(|| sha1_bytes(url.as_bytes())[..16].to_string());
    Some(format!("{name}-{sha}.txt"))
}

/// The saved indexes that starting `raw` (an API answer) offline needs.
pub fn index_files(raw: &serde_json::Value) -> Vec<String> {
    [("ui/assets", "ui-index"), ("textures", "textures-index")]
        .iter()
        .filter_map(|(key, name)| index_file(raw, key, name))
        .collect()
}

fn to_wanted(dir: &Path, (base, entries): (String, Vec<(String, String)>)) -> Result<Vec<Wanted>> {
    entries
        .into_iter()
        .map(|(name, sha)| {
            Ok(Wanted {
                path: join_under(dir, &name)?,
                url: format!("{base}{sha}"),
                sha1: sha,
            })
        })
        .collect()
}

/// How much a stage insists on its files.
#[derive(Debug, Clone, Copy)]
enum Effort {
    /// The game needs every one: the first that fails ends the stage.
    All,
    /// The game plays without them: the ones that fail are skipped, and what is not here by
    /// `until` is left for the next launch.
    Best { until: std::time::Instant },
}

/// Failed connections in a row that say the network is down. Twice as many once a server has
/// answered: a hiccup is not worth giving the rest up.
const GIVE_UP: usize = 12;

/// Downloads every file of `wanted` that is missing or different, and returns how many were
/// left out (none with `Effort::All`). Checking the files on disk (which hashes the ones the
/// cache does not know) counts against the time of `Effort::Best` too, and yields now and then
/// so a surrounding timeout can fire.
async fn fetch_all(
    http: &reqwest::Client,
    cache: &mut HashCache,
    wanted: Vec<Wanted>,
    stage: &'static str,
    on: &OnProgress,
    effort: Effort,
) -> Result<usize> {
    let count = wanted.len();
    let mut todo: Vec<Wanted> = Vec::new();
    for (i, w) in wanted.into_iter().enumerate() {
        if let Effort::Best { until } = effort {
            if std::time::Instant::now() >= until {
                return Ok(todo.len() + count - i);
            }
            if i % 64 == 63 {
                tokio::task::yield_now().await;
            }
        }
        if cache.sha1_of(&w.path).as_deref() != Some(w.sha1.as_str()) {
            todo.push(w);
        }
    }
    let total = todo.len();
    if total == 0 {
        return Ok(0);
    }
    on(Progress {
        stage,
        done: 0,
        total,
    });
    let done = Arc::new(Mutex::new(0usize));
    let sem = Arc::new(tokio::sync::Semaphore::new(PARALLEL));
    let mut set = tokio::task::JoinSet::new();
    for w in todo {
        let (http, sem, done, on) = (http.clone(), sem.clone(), done.clone(), on.clone());
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.expect("semaphore open");
            let r = fetch_one(&http, &w).await;
            let n = {
                let mut d = done.lock().expect("not poisoned");
                *d += 1;
                *d
            };
            on(Progress {
                stage,
                done: n,
                total,
            });
            r
        });
    }
    let (mut fetched, mut unreachable, mut answered) = (0usize, 0usize, false);
    let mut first_err = None;
    loop {
        let next = match effort {
            Effort::All => set.join_next().await,
            Effort::Best { until } => {
                match tokio::time::timeout_at(until.into(), set.join_next()).await {
                    Ok(next) => next,
                    // Out of time. What is on disk already stays.
                    Err(_) => break,
                }
            }
        };
        let Some(r) = next else { break };
        let err = match r {
            Ok(Ok((path, sha1, st))) => {
                fetched += 1;
                (answered, unreachable) = (true, 0);
                if let Some(st) = st {
                    cache.record_stamped(&path, &sha1, st);
                }
                continue;
            }
            Err(e) if e.is_cancelled() => continue,
            Ok(Err(e)) => e,
            Err(e) => Error::Invalid(format!("Descarga interrumpida: {e}")),
        };
        // A missing or damaged file, or one the disk refused, says nothing about the others.
        if matches!(&err, Error::Http(e) if e.status().is_none()) {
            unreachable += 1;
        } else {
            (answered, unreachable) = (true, 0);
        }
        let give_up = if answered { 2 * GIVE_UP } else { GIVE_UP };
        match effort {
            // The stage fails anyway: waiting for the rest (each up to the connect timeout
            // when the network is down) would only delay the error. Files already written
            // stay. Abort once, at the first failure; the loop then only drains the
            // cancelled tasks.
            Effort::All if first_err.is_none() => {
                first_err = Some(err);
                set.abort_all();
            }
            Effort::All => {}
            Effort::Best { .. } if unreachable >= give_up => break,
            Effort::Best { .. } => {}
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(total - fetched),
    }
}

/// Downloads, verifies and writes one file; returns the path, SHA-1 and the file's stamp taken
/// right after our own write, so the cache never pairs our checksum with someone else's file.
async fn fetch_one(
    http: &reqwest::Client,
    w: &Wanted,
) -> Result<(PathBuf, String, Option<(u64, u128)>)> {
    let bytes = get_bytes(http, &w.url).await?;
    if sha1_bytes(&bytes) != w.sha1 {
        return Err(Error::Invalid(format!(
            "{} llegó dañado (sha1 distinto).",
            file_label(&w.path)
        )));
    }
    let st = write_atomic_stamped(&w.path, &bytes)?;
    Ok((w.path.clone(), w.sha1.clone(), st))
}

/// Hosts the asset index and objects may come from (Mojang's).
fn assets_host_ok(url: &str) -> bool {
    url.starts_with("https://piston-meta.mojang.com/")
        || url.starts_with("https://launchermeta.mojang.com/")
}

const ASSET_OBJECTS: &str = "https://resources.download.minecraft.net";

/// Makes sure a version's asset index and its objects (sounds, languages) are in Lunar's shared
/// assets folder, downloading what is missing with SHA-1 checks; Lunar's official launcher uses
/// the same files. Returns the index id for `--assetIndex`. Offline, an index already on disk
/// is enough.
pub async fn ensure_assets(
    http: &reqwest::Client,
    li: &LunarInstall,
    index: &crate::lunar::versions::AssetsRef,
    version: &str,
    app_dir: &Path,
    on: &OnProgress,
) -> Result<String> {
    if !crate::lunar::versions::valid_version(&index.id) {
        return Err(Error::Invalid(format!(
            "Lunar nombró un índice de assets inválido: {:?}",
            index.id
        )));
    }
    let want = index.sha1.to_lowercase();
    let file = li
        .assets_dir()
        .join("indexes")
        .join(format!("{}.json", index.id));
    let on_disk = std::fs::read(&file).ok();
    let text = match on_disk {
        Some(b) if sha1_bytes(&b) == want => String::from_utf8_lossy(&b).into_owned(),
        on_disk => {
            if !assets_host_ok(&index.url) {
                return Err(Error::Invalid(format!(
                    "El índice de assets {} viene de un lugar inesperado.",
                    index.id
                )));
            }
            on(Progress {
                stage: "Bajando el índice de assets",
                done: 0,
                total: 0,
            });
            match get_bytes(http, &index.url).await {
                Ok(bytes) if sha1_bytes(&bytes) == want => {
                    write_atomic(&file, &bytes)?;
                    String::from_utf8_lossy(&bytes).into_owned()
                }
                Ok(_) => {
                    return Err(Error::Invalid(format!(
                        "El índice de assets {} llegó dañado (sha1 distinto).",
                        index.id
                    )));
                }
                // Offline with an older copy of the same index: good enough to play.
                Err(_) => match on_disk {
                    Some(b) => String::from_utf8_lossy(&b).into_owned(),
                    None => {
                        return Err(Error::MissingFiles {
                            version: version.to_string(),
                            missing: format!("índice de assets {}", index.id),
                        });
                    }
                },
            }
        }
    };
    let wanted = missing_objects(&li.assets_dir().join("objects"), &text)?;
    if !wanted.is_empty() {
        let cache_file = hash_cache_file(app_dir);
        let mut cache = HashCache::load(&cache_file);
        // Missing sounds or languages never keep the game from starting: one that cannot be
        // had is skipped, and the next start tries again.
        let effort = Effort::Best {
            until: std::time::Instant::now() + ASSETS_BUDGET,
        };
        let stage = "Bajando sonidos e idiomas";
        let left_out = fetch_all(http, &mut cache, wanted, stage, on, effort).await;
        cache.save(&cache_file)?;
        if left_out? > 0 {
            on(Progress {
                stage: "Faltan algunos sonidos o idiomas (se bajan la próxima vez)",
                done: 0,
                total: 0,
            });
        }
    }
    Ok(index.id.clone())
}

/// The objects an asset index lists that are not on disk with their size (a present object is
/// named by its hash, so its size is enough to trust it).
fn missing_objects(objects_dir: &Path, index_json: &str) -> Result<Vec<Wanted>> {
    let doc: serde_json::Value = serde_json::from_str(index_json)?;
    let Some(objects) = doc.get("objects").and_then(|o| o.as_object()) else {
        return Ok(Vec::new());
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for o in objects.values() {
        let (Some(hash), size) = (
            o.get("hash").and_then(|h| h.as_str()),
            o.get("size").and_then(|s| s.as_u64()),
        ) else {
            continue;
        };
        let hash = hash.to_lowercase();
        if hash.len() != 40
            || !hash.chars().all(|c| c.is_ascii_hexdigit())
            || !seen.insert(hash.clone())
        {
            continue;
        }
        let path = objects_dir.join(&hash[..2]).join(&hash);
        let ok = std::fs::metadata(&path).is_ok_and(|m| size.is_none_or(|s| m.len() == s));
        if !ok {
            out.push(Wanted {
                url: format!("{ASSET_OBJECTS}/{}/{hash}", &hash[..2]),
                sha1: hash,
                path,
            });
        }
    }
    Ok(out)
}

fn file_label(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// Times a download is tried before it counts as failed.
const TRIES: u32 = 3;

async fn get_bytes(http: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let mut wait = std::time::Duration::from_millis(400);
    let mut tried = 0;
    loop {
        let e = match get_once(http, url).await {
            Ok(bytes) => return Ok(bytes),
            Err(e) => e,
        };
        tried += 1;
        // With no connection at all once more is enough: offline should not feel slow.
        let tries = if e.is_connect() { 2 } else { TRIES };
        if tried >= tries || !worth_retrying(&e) {
            return Err(e.into());
        }
        tokio::time::sleep(wait).await;
        wait *= 3;
    }
}

async fn get_once(http: &reqwest::Client, url: &str) -> reqwest::Result<Vec<u8>> {
    let answer = http.get(url).send().await?.error_for_status()?;
    Ok(answer.bytes().await?.to_vec())
}

/// A cut or slow connection and a busy server may go well a moment later; any other answer
/// (404, 403) will be the same.
fn worth_retrying(e: &reqwest::Error) -> bool {
    e.status()
        .is_none_or(|s| s.is_server_error() || s.as_u16() == 429 || s.as_u16() == 408)
}

async fn get_text(http: &reqwest::Client, url: &str) -> Result<String> {
    let bytes = get_bytes(http, url).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn sha1_bytes(b: &[u8]) -> String {
    sha1_smol::Sha1::from(b).digest().to_string()
}

/// Writes through a uniquely named temp file and a rename, so a reader never sees half a file
/// and two writers never share a temp file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_atomic_stamped(path, bytes).map(|_| ())
}

/// `write_atomic` that also returns the stamp of OUR file, read from the temp file before the
/// rename (a rename keeps length and modification time), so it can never be another writer's.
fn write_atomic_stamped(path: &Path, bytes: &[u8]) -> Result<Option<(u64, u128)>> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::Invalid("Ruta sin carpeta.".into()))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}.snl-part",
        file_label(path),
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::write(&tmp, bytes)?;
    let st = stamp(&tmp);
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(st)
}

/// Extracts `bytes` (a zip) into a staging folder next to `dest`, lets `check` validate it, and
/// only then moves it to `dest`. An interrupted install leaves no half-filled `dest`. When
/// `dest` already exists it is kept only if it passes `check` too; an incomplete one (left by
/// an interrupted install, ours or the official launcher's) is replaced; the subfolders named in
/// `carry` move from the replaced folder into the new one (when the archive has none of them).
fn install_archive(
    bytes: &[u8],
    dest: &Path,
    carry: &[&str],
    check: impl Fn(&Path) -> Result<()>,
) -> Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| Error::Invalid("Ruta sin carpeta.".into()))?;
    std::fs::create_dir_all(parent)?;
    let label = file_label(dest);
    let staged = parent.join(format!(
        ".{label}.{}.snl-staging",
        uuid::Uuid::new_v4().simple()
    ));
    let result = extract_zip(bytes, &staged)
        .and_then(|()| check(&staged))
        .and_then(|()| {
            if dest.exists() {
                if check(dest).is_ok() {
                    // Someone else (another launch, the official launcher) finished first.
                    std::fs::remove_dir_all(&staged)?;
                    return Ok(());
                }
                let old = parent.join(format!(
                    ".{label}.{}.snl-old",
                    uuid::Uuid::new_v4().simple()
                ));
                std::fs::rename(dest, &old)?;
                let moved = carry
                    .iter()
                    .filter(|n| old.join(n).is_dir() && !staged.join(n).exists())
                    .try_for_each(|n| std::fs::rename(old.join(n), staged.join(n)))
                    .and_then(|()| std::fs::rename(&staged, dest));
                if let Err(e) = moved {
                    // Put the previous folder back as it was.
                    for n in carry {
                        if staged.join(n).exists() && !old.join(n).exists() {
                            let _ = std::fs::rename(staged.join(n), old.join(n));
                        }
                    }
                    let _ = std::fs::rename(&old, dest);
                    return Err(e.into());
                }
                let _ = std::fs::remove_dir_all(&old);
                Ok(())
            } else {
                std::fs::rename(&staged, dest).map_err(Error::from)
            }
        });
    if staged.exists() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    result
}

fn extract_zip(bytes: &[u8], dest: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    std::fs::create_dir_all(dest)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out = dest.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn ui_marker_detects_missing_files() {
        let d = tempfile::tempdir().unwrap();
        let ui = d.path().join("ui");
        let bytes = zip_with(&[("index.html", b"<html>"), ("static/app.js", b"js")]);
        let listing = zip_listing(&bytes).unwrap();
        assert_eq!(listing.len(), 2);
        install_archive(&bytes, &ui, &[], |_| Ok(())).unwrap();
        let marker: String = listing
            .iter()
            .map(|(n, sha)| format!("{sha} {n}\n"))
            .collect();
        std::fs::write(ui.join(UI_MARKER), marker).unwrap();
        assert!(ui_marked_complete(&ui));
        std::fs::write(ui.join("static").join("app.js"), b"JS").unwrap(); // same size, other bytes
        assert!(!ui_marked_complete(&ui));
        std::fs::remove_file(ui.join("static").join("app.js")).unwrap();
        assert!(!ui_marked_complete(&ui));
    }

    #[test]
    fn sha256_matches_a_known_value() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn index_parsing_skips_bad_lines() {
        let text = "assets/a.png 0123456789012345678901234567890123456789 10 1\n\
                    bad-line\n\
                    b.ttf abc 1 1\n\
                    c.ttf zz23456789012345678901234567890123456789 1 1\n";
        assert_eq!(
            parse_index(text),
            vec![(
                "assets/a.png".to_string(),
                "0123456789012345678901234567890123456789".to_string()
            )]
        );
    }

    #[test]
    fn index_entries_cannot_leave_their_folder() {
        let d = tempfile::tempdir().unwrap();
        let sha = "0123456789012345678901234567890123456789".to_string();
        assert!(
            to_wanted(
                d.path(),
                ("https://x/".into(), vec![("ok/a.png".into(), sha.clone())])
            )
            .is_ok()
        );
        for bad in ["../x", r"C:\Windows\x", "/etc/x", "a:b"] {
            assert!(
                to_wanted(
                    d.path(),
                    ("https://x/".into(), vec![(bad.into(), sha.clone())])
                )
                .is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn jre_only_from_known_https_hosts() {
        assert!(jre_host_ok("https://cdn.azul.com/zulu/bin/zulu17.zip"));
        assert!(jre_host_ok("https://jre-cache.lunarclientprod.com/a.zip"));
        assert!(!jre_host_ok("http://cdn.azul.com/zulu/bin/zulu17.zip"));
        assert!(!jre_host_ok("https://cdn.azul.com.evil.example/zulu.zip"));
        assert!(!jre_host_ok("https://evil.example/cdn.azul.com/zulu.zip"));
    }

    #[test]
    fn hash_cache_rehashes_only_after_a_change() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.bin");
        std::fs::write(&f, b"hello").unwrap();
        let mut c = HashCache::default();
        let first = c.sha1_of(&f).unwrap();
        assert_eq!(first, "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d");
        assert_eq!(c.sha1_of(&f).unwrap(), first);
        std::fs::write(&f, b"hello world").unwrap();
        assert_eq!(
            c.sha1_of(&f).unwrap(),
            "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed"
        );
        assert!(c.sha1_of(&d.path().join("missing")).is_none());

        let saved = d.path().join("cache.json");
        c.save(&saved).unwrap();
        assert_eq!(
            HashCache::load(&saved).sha1_of(&f).unwrap(),
            "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed"
        );
    }

    #[test]
    fn only_missing_asset_objects_are_wanted() {
        let d = tempfile::tempdir().unwrap();
        let objects = d.path().join("objects");
        let have = "aa".repeat(20);
        let short = "bb".repeat(20);
        let gone = "cc".repeat(20);
        std::fs::create_dir_all(objects.join("aa")).unwrap();
        std::fs::write(objects.join("aa").join(&have), b"12345").unwrap();
        std::fs::create_dir_all(objects.join("bb")).unwrap();
        std::fs::write(objects.join("bb").join(&short), b"1").unwrap();
        let index = format!(
            r#"{{"objects":{{"a.ogg":{{"hash":"{have}","size":5}},"b.ogg":{{"hash":"{short}","size":9}},
            "c.json":{{"hash":"{gone}","size":3}},"dup.json":{{"hash":"{gone}","size":3}},
            "bad":{{"hash":"../../x","size":1}}}}}}"#
        );
        let w = missing_objects(&objects, &index).unwrap();
        let mut hashes: Vec<&str> = w.iter().map(|x| x.sha1.as_str()).collect();
        hashes.sort_unstable();
        assert_eq!(hashes, [short.as_str(), gone.as_str()]);
        let c = w.iter().find(|x| x.sha1 == gone).unwrap();
        assert_eq!(
            c.url,
            format!("https://resources.download.minecraft.net/cc/{gone}")
        );
        assert_eq!(c.path, objects.join("cc").join(&gone));
        assert!(assets_host_ok(
            "https://piston-meta.mojang.com/v1/packages/x/29.json"
        ));
        assert!(!assets_host_ok("https://evil.example/29.json"));
    }

    /// A server on this PC: `/ok/..` answers its own path, `/gone/..` 404, `/busy/..` 503 the
    /// first time, `/slow/..` never. Returns its address and what it was asked for.
    fn server() -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || {
                    let mut r = BufReader::new(conn.try_clone().unwrap());
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let path = line.split(' ').nth(1).unwrap_or("").to_string();
                    let mut h = String::new();
                    while r.read_line(&mut h).is_ok_and(|n| n > 2) {
                        h.clear();
                    }
                    let before = {
                        let mut log = log.lock().unwrap();
                        log.push(path.clone());
                        log.iter().filter(|p| **p == path).count() - 1
                    };
                    if path.starts_with("/slow/") {
                        std::thread::sleep(std::time::Duration::from_secs(30));
                    }
                    let status = if path.starts_with("/gone/") {
                        "404 Not Found"
                    } else if path.starts_with("/busy/") && before == 0 {
                        "503 Service Unavailable"
                    } else {
                        "200 OK"
                    };
                    let mut c = conn;
                    let _ = write!(
                        c,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{path}",
                        path.len()
                    );
                });
            }
        });
        (base, asked)
    }

    fn from_server(dir: &Path, base: &str, path: &str) -> Wanted {
        Wanted {
            path: dir.join(path.replace('/', "_")),
            sha1: sha1_bytes(path.as_bytes()),
            url: format!("{base}{path}"),
        }
    }

    fn quiet() -> OnProgress {
        Arc::new(|_| {})
    }

    #[tokio::test]
    async fn what_the_game_can_do_without_is_skipped_and_the_rest_arrives() {
        let (base, asked) = server();
        let d = tempfile::tempdir().unwrap();
        let mut paths: Vec<String> = (0..20).map(|n| format!("/ok/{n}")).collect();
        paths.insert(0, "/gone/1".into());
        paths.insert(9, "/busy/1".into());
        let wanted = || -> Vec<Wanted> {
            paths
                .iter()
                .map(|p| from_server(d.path(), &base, p))
                .collect()
        };
        let http = reqwest::Client::new();
        let mut cache = HashCache::default();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let best = Effort::Best { until };
        let left = fetch_all(&http, &mut cache, wanted(), "x", &quiet(), best).await;
        assert_eq!(left.unwrap(), 1, "only the one the server does not have");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 21);
        let times = |p: &str| asked.lock().unwrap().iter().filter(|x| *x == p).count();
        assert_eq!(times("/busy/1"), 2, "a busy server is asked again");
        assert_eq!(times("/gone/1"), 1, "a missing file is not");

        // The files the game needs: one missing ends the stage.
        let r = fetch_all(&http, &mut cache, wanted(), "x", &quiet(), Effort::All).await;
        assert!(r.is_err());
    }

    #[tokio::test]
    async fn files_the_server_lacks_never_stop_the_others() {
        let (base, _) = server();
        let d = tempfile::tempdir().unwrap();
        let wanted: Vec<Wanted> = (0..60)
            .map(|n| format!("/gone/{n}"))
            .chain(["/ok/1".to_string(), "/ok/2".to_string()])
            .map(|p| from_server(d.path(), &base, &p))
            .collect();
        let best = Effort::Best {
            until: std::time::Instant::now() + std::time::Duration::from_secs(20),
        };
        let http = reqwest::Client::new();
        let mut cache = HashCache::default();
        let left = fetch_all(&http, &mut cache, wanted, "x", &quiet(), best).await;
        assert_eq!(left.unwrap(), 60);
    }

    #[tokio::test]
    async fn optional_files_never_hold_a_launch_past_their_time() {
        let (base, _) = server();
        let d = tempfile::tempdir().unwrap();
        let wanted = ["/ok/1", "/slow/1", "/slow/2"]
            .map(|p| from_server(d.path(), &base, p))
            .to_vec();
        let start = std::time::Instant::now();
        let best = Effort::Best {
            until: start + std::time::Duration::from_secs(1),
        };
        let http = reqwest::Client::new();
        let left = fetch_all(
            &http,
            &mut HashCache::default(),
            wanted,
            "x",
            &quiet(),
            best,
        )
        .await;
        assert_eq!(left.unwrap(), 2);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn with_no_network_optional_files_give_up_soon() {
        // A port nobody listens on.
        let port = {
            let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap().port()
        };
        let d = tempfile::tempdir().unwrap();
        let base = format!("http://127.0.0.1:{port}");
        // One arrives first: the network went down after it.
        let (up, _) = server();
        let wanted: Vec<Wanted> = std::iter::once(from_server(d.path(), &up, "/ok/first"))
            .chain((0..3000).map(|n| from_server(d.path(), &base, &format!("/ok/{n}"))))
            .collect();
        let start = std::time::Instant::now();
        let best = Effort::Best {
            until: start + std::time::Duration::from_secs(60),
        };
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_millis(300))
            .build()
            .unwrap();
        let left = fetch_all(
            &http,
            &mut HashCache::default(),
            wanted,
            "x",
            &quiet(),
            best,
        )
        .await;
        assert_eq!(left.unwrap(), 3000);
        assert!(start.elapsed() < std::time::Duration::from_secs(20));
    }

    #[test]
    fn write_atomic_leaves_no_part_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("a.jar");
        write_atomic(&p, b"data").unwrap();
        write_atomic(&p, b"data2").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"data2");
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    fn zip_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }

    #[test]
    fn archive_lands_only_when_complete_and_valid() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("ui").join("abc");
        let bytes = zip_with(&[("index.html", b"<html>"), ("static/app.js", b"js")]);

        let rejected = install_archive(&bytes, &dest, &[], |_| Err(Error::Invalid("no".into())));
        assert!(rejected.is_err());
        assert!(!dest.exists());
        assert_eq!(
            std::fs::read_dir(d.path().join("ui")).unwrap().count(),
            0,
            "staging cleaned up"
        );

        install_archive(&bytes, &dest, &[], |s| {
            assert!(s.join("index.html").is_file());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            std::fs::read(dest.join("static").join("app.js")).unwrap(),
            b"js"
        );
        assert_eq!(std::fs::read_dir(d.path().join("ui")).unwrap().count(), 1);
    }

    #[test]
    fn incomplete_destination_is_replaced_and_complete_one_kept() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("ui").join("abc");
        let check = |p: &Path| {
            if p.join("index.html").is_file() {
                Ok(())
            } else {
                Err(Error::Invalid("incompleta".into()))
            }
        };
        std::fs::create_dir_all(dest.join("static")).unwrap(); // interrupted install: no index.html
        install_archive(&zip_with(&[("index.html", b"new")]), &dest, &[], check).unwrap();
        assert_eq!(std::fs::read(dest.join("index.html")).unwrap(), b"new");

        install_archive(&zip_with(&[("index.html", b"newer")]), &dest, &[], check).unwrap();
        assert_eq!(
            std::fs::read(dest.join("index.html")).unwrap(),
            b"new",
            "complete one is kept"
        );
        assert_eq!(
            std::fs::read_dir(d.path().join("ui")).unwrap().count(),
            1,
            "no leftovers"
        );
    }

    #[test]
    fn repair_carries_the_named_subfolders() {
        let d = tempfile::tempdir().unwrap();
        let dest = d.path().join("ui").join("abc");
        std::fs::create_dir_all(dest.join("assets").join("img")).unwrap();
        std::fs::write(dest.join("assets").join("img").join("a.png"), b"A").unwrap();
        std::fs::write(dest.join("stale.js"), b"old").unwrap(); // no index.html: damaged
        let check = |p: &Path| {
            if p.join("index.html").is_file() {
                Ok(())
            } else {
                Err(Error::Invalid("incompleta".into()))
            }
        };
        install_archive(
            &zip_with(&[("index.html", b"new")]),
            &dest,
            &["assets"],
            check,
        )
        .unwrap();
        assert_eq!(std::fs::read(dest.join("index.html")).unwrap(), b"new");
        assert_eq!(
            std::fs::read(dest.join("assets").join("img").join("a.png")).unwrap(),
            b"A"
        );
        assert!(!dest.join("stale.js").exists());
        assert_eq!(std::fs::read_dir(d.path().join("ui")).unwrap().count(), 1);
    }

    #[test]
    fn record_updates_the_cache_after_a_download() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.bin");
        std::fs::write(&f, b"old").unwrap();
        let mut c = HashCache::default();
        c.sha1_of(&f).unwrap();
        write_atomic(&f, b"new").unwrap();
        c.record(&f, "manual-entry");
        assert_eq!(c.sha1_of(&f).unwrap(), "manual-entry");
    }
}
