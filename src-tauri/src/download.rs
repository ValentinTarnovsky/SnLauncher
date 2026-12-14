//! Brings a version's files up to date in Lunar's own folders, the same files and layout the
//! official launcher writes, so both launchers keep sharing them.
//!
//! Every file is checked by SHA-1 (the API's `size` is not reliable) and only what changed is
//! downloaded. Checked hashes are cached by path, length and mtime so a launch does not re-hash
//! hundreds of megabytes.

use crate::error::{Error, Result};
use crate::lunar::api::{ArtifactKind, LaunchMeta};
use crate::lunar::install::LunarInstall;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

/// Parallel downloads at most.
const PARALLEL: usize = 6;

/// Progress for the UI: a stage label and counts.
#[derive(Debug, Clone, Serialize)]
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

/// SHA-1 cache: path -> (length, mtime seconds, sha1).
#[derive(Default, Serialize, Deserialize)]
pub struct HashCache {
    entries: HashMap<String, (u64, u64, String)>,
}

impl HashCache {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_string(self)?)?;
        Ok(())
    }

    /// SHA-1 of the file, from the cache when length and mtime did not change. `None` when the
    /// file does not exist.
    pub fn sha1_of(&mut self, file: &Path) -> Option<String> {
        let meta = std::fs::metadata(file).ok()?;
        let mtime = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs();
        let key = file.display().to_string();
        if let Some((len, mt, sha)) = self.entries.get(&key)
            && *len == meta.len()
            && *mt == mtime
        {
            return Some(sha.clone());
        }
        let sha = sha1_file(file).ok()?;
        self.entries.insert(key, (meta.len(), mtime, sha.clone()));
        Some(sha)
    }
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

/// Parses Lunar's index format: one `name sha1 size mtime` per line.
pub fn parse_index(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.split(' ');
            let name = it.next()?.trim();
            let sha = it.next()?.trim();
            (!name.is_empty() && sha.len() == 40 && !name.contains(".."))
                .then(|| (name.to_string(), sha.to_string()))
        })
        .collect()
}

/// Makes every file of `meta` present and current: artifacts, JRE, game UI and textures.
pub async fn ensure_version(
    http: &reqwest::Client,
    li: &LunarInstall,
    meta: &LaunchMeta,
    raw_meta: &serde_json::Value,
    cache_file: &Path,
    on: &OnProgress,
) -> Result<()> {
    let mut cache = HashCache::load(cache_file);

    // 1. Artifacts: class path, natives and external files, all in multiver.
    let mv = li.multiver();
    let wanted: Vec<Wanted> = meta
        .launch_type_data
        .artifacts
        .iter()
        .filter(|a| a.kind != ArtifactKind::Other)
        .map(|a| Wanted {
            path: mv.join(&a.name),
            sha1: a.sha1.clone(),
            url: a.url.clone(),
        })
        .collect();
    fetch_all(
        http,
        &mut cache,
        wanted,
        "Actualizando archivos del juego",
        on,
    )
    .await?;

    // 2. Java.
    let java = li.java(meta);
    if !java.is_file() {
        on(Progress {
            stage: "Descargando Java",
            done: 0,
            total: 1,
        });
        let jre = raw_meta
            .pointer("/jre/download")
            .ok_or_else(|| Error::Invalid("La API no dio el Java".into()))?;
        let url = jre.get("url").and_then(|v| v.as_str()).unwrap_or_default();
        let bytes = get_bytes(http, url).await?;
        let dest = li.root.join("jre").join(&meta.jre.folder_checksum);
        extract_zip(&bytes, &dest)?;
        if !java.is_file() {
            return Err(Error::Invalid(
                "El Java descargado no tiene javaw.exe donde Lunar dice.".into(),
            ));
        }
    }

    // 3. Game UI: source zip, then its assets.
    let ui_dir = li.ui_dir(meta);
    if !ui_dir.join("index.html").is_file() {
        on(Progress {
            stage: "Descargando la interfaz de Lunar",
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
        extract_zip(&bytes, &ui_dir)?;
    }
    if let (Some(index), Some(base)) = (
        raw_meta
            .pointer("/ui/assets/indexUrl")
            .and_then(|v| v.as_str()),
        raw_meta
            .pointer("/ui/assets/baseUrl")
            .and_then(|v| v.as_str()),
    ) {
        let text = get_text(http, index).await?;
        let assets = ui_dir.join("assets");
        let wanted = parse_index(&text)
            .into_iter()
            .map(|(name, sha)| Wanted {
                path: assets.join(&name),
                url: format!("{base}{sha}"),
                sha1: sha,
            })
            .collect();
        fetch_all(http, &mut cache, wanted, "Actualizando la interfaz", on).await?;
    }

    // 4. Textures (cosmetics and the like).
    if let (Some(index), Some(base)) = (
        raw_meta
            .pointer("/textures/indexUrl")
            .and_then(|v| v.as_str()),
        raw_meta
            .pointer("/textures/baseUrl")
            .and_then(|v| v.as_str()),
    ) {
        let text = get_text(http, index).await?;
        let tex = li.textures_dir();
        let wanted = parse_index(&text)
            .into_iter()
            .map(|(name, sha)| Wanted {
                path: tex.join(&name),
                url: format!("{base}{sha}"),
                sha1: sha,
            })
            .collect();
        fetch_all(http, &mut cache, wanted, "Actualizando texturas", on).await?;
    }

    cache.save(cache_file)?;
    Ok(())
}

async fn fetch_all(
    http: &reqwest::Client,
    cache: &mut HashCache,
    wanted: Vec<Wanted>,
    stage: &'static str,
    on: &OnProgress,
) -> Result<()> {
    let todo: Vec<Wanted> = wanted
        .into_iter()
        .filter(|w| cache.sha1_of(&w.path).as_deref() != Some(w.sha1.as_str()))
        .collect();
    let total = todo.len();
    if total == 0 {
        return Ok(());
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
    let mut first_err = None;
    while let Some(r) = set.join_next().await {
        match r {
            Ok(Ok(())) => {}
            Ok(Err(e)) => first_err = first_err.or(Some(e)),
            Err(e) => {
                first_err =
                    first_err.or(Some(Error::Invalid(format!("Descarga interrumpida: {e}"))))
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

async fn fetch_one(http: &reqwest::Client, w: &Wanted) -> Result<()> {
    let bytes = get_bytes(http, &w.url).await?;
    if sha1_bytes(&bytes) != w.sha1 {
        return Err(Error::Invalid(format!(
            "{} llegó dañado (sha1 distinto).",
            file_label(&w.path)
        )));
    }
    write_atomic(&w.path, &bytes)
}

fn file_label(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
}

async fn get_bytes(http: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    Ok(http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?
        .to_vec())
}

async fn get_text(http: &reqwest::Client, url: &str) -> Result<String> {
    Ok(http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?)
}

fn sha1_bytes(b: &[u8]) -> String {
    sha1_smol::Sha1::from(b).digest().to_string()
}

/// Writes through a temp file and a rename, so a reader never sees half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!(
        "{}snl-part",
        path.extension()
            .map(|e| format!("{}.", e.to_string_lossy()))
            .unwrap_or_default()
    ));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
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

    #[test]
    fn index_parsing_skips_bad_lines() {
        let text = "assets/a.png 0123456789012345678901234567890123456789 10 1\n\
                    bad-line\n\
                    ../escape 0123456789012345678901234567890123456789 1 1\n\
                    b.ttf abc 1 1\n";
        assert_eq!(
            parse_index(text),
            vec![(
                "assets/a.png".to_string(),
                "0123456789012345678901234567890123456789".to_string()
            )]
        );
    }

    #[test]
    fn hash_cache_rehashes_only_after_a_change() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("x.bin");
        std::fs::write(&f, b"hello").unwrap();
        let mut c = HashCache::default();
        let first = c.sha1_of(&f).unwrap();
        assert_eq!(first, "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d");
        // Same length and mtime: the cache answers (even if the content were swapped).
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
    fn write_atomic_leaves_no_part_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("a.jar");
        write_atomic(&p, b"data").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"data");
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }
}
