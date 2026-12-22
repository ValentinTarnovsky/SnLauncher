//! Native libraries: SnLauncher extracts the version's NATIVES zips into its own folder, keyed
//! by their checksums, instead of guessing which `natives/<hash>` folder Lunar made.

use crate::error::Result;
use crate::lock::{FileLock, lock_path};
use crate::lunar::api::{ArtifactKind, LaunchMeta};
use crate::paths::join_under;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const DONE_MARKER: &str = ".snl-complete";

/// Folder name for a set of natives: the first 16 hex digits of the SHA-1 of their checksums.
pub fn key(meta: &LaunchMeta) -> String {
    let mut h = sha1_smol::Sha1::new();
    for a in meta.artifacts(ArtifactKind::Natives) {
        h.update(a.sha1.as_bytes());
        h.update(b"\n");
    }
    h.digest().to_string()[..16].to_string()
}

/// Extracts every NATIVES zip of `meta` from `multiver` into `root/<key>` once, and returns
/// that folder. Extraction happens in a uniquely named staging folder that is renamed into
/// place only when complete, so two launches at once never see or delete each other's work.
pub fn ensure(meta: &LaunchMeta, multiver: &Path, root: &Path) -> Result<PathBuf> {
    let key = key(meta);
    let dir = root.join(&key);
    if intact(&dir) {
        crate::cleanup::mark_used(&dir.join(DONE_MARKER));
        return Ok(dir);
    }
    std::fs::create_dir_all(root)?;
    // Publication is shared by every SnLauncher process: one at a time per natives set.
    let app_dir = root.parent().unwrap_or(root);
    let _lock = FileLock::acquire(
        &lock_path(app_dir, &format!("natives-{key}")),
        Duration::from_secs(120),
    )?;
    if intact(&dir) {
        return Ok(dir);
    }
    let staged = root.join(format!(
        ".{key}.{}.snl-staging",
        uuid::Uuid::new_v4().simple()
    ));
    let result = extract_all(meta, multiver, &staged).and_then(|()| {
        if intact(&dir) {
            return Ok(()); // another launch finished first
        }
        if dir.exists() {
            // A folder without the marker is a leftover from an older, non-staged extraction.
            std::fs::remove_dir_all(&dir)?;
        }
        match std::fs::rename(&staged, &dir) {
            Ok(()) => Ok(()),
            Err(_) if dir.join(DONE_MARKER).is_file() => Ok(()),
            Err(e) => Err(e.into()),
        }
    });
    if staged.exists() {
        let _ = std::fs::remove_dir_all(&staged);
    }
    result.map(|()| dir)
}

/// `true` when the folder's manifest exists and every file in it has its recorded SHA-1.
fn intact(dir: &Path) -> bool {
    let Ok(manifest) = std::fs::read_to_string(dir.join(DONE_MARKER)) else {
        return false;
    };
    !manifest.is_empty()
        && manifest.lines().all(|l| match l.split_once(' ') {
            Some((sha, rel)) => {
                join_under(dir, rel)
                    .ok()
                    .and_then(|p| crate::download::sha1_file(&p).ok())
                    .as_deref()
                    == Some(sha)
            }
            None => false,
        })
}

fn walk(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            out.extend(walk(&p)?);
        } else {
            out.push(p);
        }
    }
    Ok(out)
}

fn extract_all(meta: &LaunchMeta, multiver: &Path, out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    for a in meta.artifacts(ArtifactKind::Natives) {
        let zip_path = join_under(multiver, &a.name)?;
        let mut zip = zip::ZipArchive::new(std::fs::File::open(zip_path)?)?;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            // enclosed_name rejects absolute paths and `..` (zip slip).
            let Some(rel) = entry.enclosed_name() else {
                continue;
            };
            let out = out_dir.join(rel);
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
    }
    // Manifest of every extracted file and its SHA-1, checked before the folder is reused.
    let mut manifest = String::new();
    for entry in walk(out_dir)? {
        let rel = entry
            .strip_prefix(out_dir)
            .expect("inside")
            .to_string_lossy()
            .replace('\\', "/");
        manifest.push_str(&format!("{} {rel}\n", crate::download::sha1_file(&entry)?));
    }
    std::fs::write(out_dir.join(DONE_MARKER), manifest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::api;
    use std::io::Write;

    #[test]
    fn extracts_once_and_skips_unsafe_paths() {
        let mv = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let f = std::fs::File::create(mv.path().join("client-natives.zip")).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default();
        z.start_file("lib.dll", o).unwrap();
        z.write_all(b"dll").unwrap();
        z.start_file("resources/icu.dat", o).unwrap();
        z.write_all(b"icu").unwrap();
        z.start_file("../escape.dll", o).unwrap();
        z.write_all(b"bad").unwrap();
        z.finish().unwrap();

        let meta = api::parse(api::tests::SAMPLE).unwrap();
        let dir = ensure(&meta, mv.path(), root.path()).unwrap();
        assert_eq!(std::fs::read(dir.join("lib.dll")).unwrap(), b"dll");
        assert_eq!(
            std::fs::read(dir.join("resources").join("icu.dat")).unwrap(),
            b"icu"
        );
        assert!(!root.path().join("escape.dll").exists());
        assert_eq!(dir.file_name().unwrap().len(), 16);

        // A damaged file is noticed and the folder is extracted again.
        std::fs::write(dir.join("lib.dll"), b"broken").unwrap();
        assert_eq!(ensure(&meta, mv.path(), root.path()).unwrap(), dir);
        assert_eq!(std::fs::read(dir.join("lib.dll")).unwrap(), b"dll");

        // Second call reuses the folder: removing the zip must not matter.
        std::fs::remove_file(mv.path().join("client-natives.zip")).unwrap();
        assert_eq!(ensure(&meta, mv.path(), root.path()).unwrap(), dir);
        // No staging folders left behind.
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }
}
