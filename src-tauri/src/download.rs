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
        write_atomic(path, serde_json::to_string(self)?.as_bytes())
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
/// complete on disk still starts without network.
pub async fn ensure_version(
    http: &reqwest::Client,
    li: &LunarInstall,
    meta: &LaunchMeta,
    raw_meta: &serde_json::Value,
    cache_dir: &Path,
    on: &OnProgress,
) -> Result<()> {
    let cache_file = cache_dir.join("sha1-cache.json");
    let mut cache = HashCache::load(&cache_file);

    // 1. Artifacts: class path, natives and external files, all in multiver.
    let mv = li.multiver();
    let mut wanted = Vec::new();
    for a in meta
        .launch_type_data
        .artifacts
        .iter()
        .filter(|a| a.kind != ArtifactKind::Other)
    {
        wanted.push(Wanted {
            path: join_under(&mv, &a.name)?,
            sha1: a.sha1.clone(),
            url: a.url.clone(),
        });
    }
    fetch_all(
        http,
        &mut cache,
        wanted,
        "Actualizando archivos del juego",
        on,
    )
    .await?;

    // 2. Java.
    let java = li.java(meta)?;
    if !java.is_file() {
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
        let mut last_err = Error::Invalid("Ninguna URL de Java es confiable.".into());
        let mut bytes = None;
        for url in urls.filter(|u| jre_host_ok(u)) {
            match get_bytes(http, url).await {
                Ok(b) => {
                    bytes = Some(b);
                    break;
                }
                Err(e) => last_err = e,
            }
        }
        let bytes = bytes.ok_or(last_err)?;
        let dest = java_root(li, meta)?;
        install_archive(&bytes, &dest, |staged| {
            let rel = java
                .strip_prefix(&dest)
                .map_err(|_| Error::Invalid("Ruta de Java inesperada.".into()))?;
            let exe = staged.join(rel);
            let jvm = exe.parent().map(|bin| bin.join("server").join("jvm.dll"));
            let signed = signature::is_azul(&exe)
                && exe
                    .parent()
                    .is_some_and(|bin| signature::is_azul(&bin.join("java.exe")))
                && jvm.is_some_and(|j| signature::is_azul(&j));
            if signed {
                Ok(())
            } else {
                Err(Error::Invalid(
                    "El Java descargado no tiene la firma de Azul Systems; no lo uso.".into(),
                ))
            }
        })?;
    }

    // 3. Game UI: source zip, then its assets.
    let ui_dir = li.ui_dir(meta)?;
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
        install_archive(&bytes, &ui_dir, |staged| {
            if staged.join("index.html").is_file() {
                Ok(())
            } else {
                Err(Error::Invalid(
                    "La interfaz descargada está incompleta.".into(),
                ))
            }
        })?;
    }
    if let Some(entries) = indexed(http, raw_meta, "ui/assets", cache_dir, "ui-index").await? {
        let assets = ui_dir.join("assets");
        let wanted = to_wanted(&assets, entries)?;
        fetch_all(http, &mut cache, wanted, "Actualizando la interfaz", on).await?;
    }

    // 4. Textures (cosmetics and the like).
    if let Some(entries) = indexed(http, raw_meta, "textures", cache_dir, "textures-index").await? {
        let wanted = to_wanted(&li.textures_dir(), entries)?;
        fetch_all(http, &mut cache, wanted, "Actualizando texturas", on).await?;
    }

    cache.save(&cache_file)?;
    Ok(())
}

fn java_root(li: &LunarInstall, meta: &LaunchMeta) -> Result<PathBuf> {
    Ok(li
        .root
        .join("jre")
        .join(crate::paths::check_hex(&meta.jre.folder_checksum)?))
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
    let saved = cache_dir.join(format!("{name}.txt"));
    let text = match get_text(http, index_url).await {
        Ok(t) => {
            write_atomic(&saved, t.as_bytes())?;
            t
        }
        Err(e) => std::fs::read_to_string(&saved).map_err(|_| e)?,
    };
    Ok(Some((base.to_string(), parse_index(&text))))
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

/// Writes through a uniquely named temp file and a rename, so a reader never sees half a file
/// and two writers never share a temp file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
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
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Extracts `bytes` (a zip) into a staging folder next to `dest`, lets `check` validate it, and
/// only then moves it to `dest`. An interrupted install leaves no half-filled `dest`.
fn install_archive(
    bytes: &[u8],
    dest: &Path,
    check: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let parent = dest
        .parent()
        .ok_or_else(|| Error::Invalid("Ruta sin carpeta.".into()))?;
    std::fs::create_dir_all(parent)?;
    let staged = parent.join(format!(
        ".{}.{}.snl-staging",
        file_label(dest),
        uuid::Uuid::new_v4().simple()
    ));
    let result = extract_zip(bytes, &staged)
        .and_then(|()| check(&staged))
        .and_then(|()| {
            if dest.exists() {
                // Someone else (another launch, the official launcher) finished first.
                std::fs::remove_dir_all(&staged)?;
                Ok(())
            } else {
                std::fs::rename(&staged, dest).map_err(Error::from)
            }
        });
    if result.is_err() && staged.exists() {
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

        let rejected = install_archive(&bytes, &dest, |_| Err(Error::Invalid("no".into())));
        assert!(rejected.is_err());
        assert!(!dest.exists());
        assert_eq!(
            std::fs::read_dir(d.path().join("ui")).unwrap().count(),
            0,
            "staging cleaned up"
        );

        install_archive(&bytes, &dest, |s| {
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
}
