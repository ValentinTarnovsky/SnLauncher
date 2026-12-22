//! Content-addressed store for Lunar's game files, plus one folder per build.
//!
//! Different versions ship different files under the SAME name (26.2's `lunar.jar` is not
//! 1.21.11's), so a single shared folder breaks as soon as two versions run at once. Here every
//! file lives once under `store/<sha1>`, and each build gets `builds/<key>/` made of hard links
//! named the way the game expects. A file Lunar already has with the right SHA-1 is linked from
//! its folder instead of downloaded. Nothing here writes into Lunar's folders.

use crate::download::{self, HashCache};
use crate::error::{Error, Result};
use crate::lock::{FileLock, lock_path};
use crate::lunar::api::{ArtifactKind, LaunchMeta};
use crate::paths::{check_hex, join_under};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct Store {
    pub root: PathBuf,
    app_dir: PathBuf,
}

impl Store {
    pub fn new(app_dir: &Path) -> Self {
        Self {
            root: app_dir.join("store"),
            app_dir: app_dir.to_path_buf(),
        }
    }

    /// Where the file with this SHA-1 lives.
    pub fn path_of(&self, sha1: &str) -> Result<PathBuf> {
        let sha = check_hex(sha1)?;
        Ok(self.root.join(&sha[..2.min(sha.len())]).join(sha))
    }

    /// Puts a file Lunar already has into the store when its SHA-1 matches, as an independent
    /// COPY (verified again after copying): Lunar may later change its file in place, and that
    /// must never reach a build in use. Returns `true` when the store now has it.
    pub fn adopt(&self, cache: &mut HashCache, existing: &Path, sha1: &str) -> Result<bool> {
        let dest = self.path_of(sha1)?;
        if cache.sha1_of(&dest).as_deref() == Some(sha1) {
            return Ok(true);
        }
        if cache.sha1_of(existing).as_deref() != Some(sha1) {
            return Ok(false);
        }
        if let Some(dir) = dest.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = dest.with_extension(format!("{}.snl-part", uuid::Uuid::new_v4().simple()));
        copy_new(existing, &tmp)?;
        if download::sha1_file(&tmp).ok().as_deref() != Some(sha1) {
            let _ = std::fs::remove_file(&tmp);
            return Ok(false);
        }
        let renamed = std::fs::rename(&tmp, &dest);
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = renamed {
            // Fine only if another process put the right file there meanwhile.
            if download::sha1_file(&dest).ok().as_deref() != Some(sha1) {
                return Err(e.into());
            }
        }
        cache.record(&dest, sha1);
        Ok(true)
    }

    /// The folder for this build: every class path, natives and external file under its own
    /// name, as hard links into the store. A folder that exists is checked file by file and
    /// rebuilt if anything is missing or changed. Building and publishing hold a lock per build
    /// shared by every SnLauncher process.
    pub fn build_dir(
        &self,
        cache: &mut HashCache,
        builds_root: &Path,
        meta: &LaunchMeta,
    ) -> Result<PathBuf> {
        let artifacts: Vec<_> = meta
            .launch_type_data
            .artifacts
            .iter()
            .filter(|a| a.kind != ArtifactKind::Other)
            .collect();
        let mut seen = HashSet::new();
        for a in &artifacts {
            if !seen.insert(a.name.to_lowercase().replace('\\', "/")) {
                return Err(Error::Invalid(format!(
                    "Lunar repite el archivo {} en la misma versión.",
                    a.name
                )));
            }
        }
        let key = build_key(meta);
        let dir = builds_root.join(&key);
        let _lock = FileLock::acquire(&build_lock(&self.app_dir, &key), Duration::from_secs(120))?;

        let intact = dir.join(DONE).is_file()
            && artifacts.iter().all(|a| {
                join_under(&dir, &a.name)
                    .ok()
                    .and_then(|p| cache.sha1_of(&p))
                    .as_deref()
                    == Some(a.sha1.as_str())
            });
        if intact {
            crate::cleanup::mark_used(&dir.join(DONE));
            return Ok(dir);
        }

        std::fs::create_dir_all(builds_root)?;
        let staged = builds_root.join(format!(
            ".{key}.{}.snl-staging",
            uuid::Uuid::new_v4().simple()
        ));
        let result = (|| -> Result<()> {
            for a in &artifacts {
                let to = join_under(&staged, &a.name)?;
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let from = self.path_of(&a.sha1)?;
                if std::fs::hard_link(&from, &to).is_err() {
                    copy_new(&from, &to)?;
                }
            }
            std::fs::write(staged.join(DONE), b"")?;
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            std::fs::rename(&staged, &dir)?;
            Ok(())
        })();
        if staged.exists() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        result?;
        for a in &artifacts {
            if let Ok(p) = join_under(&dir, &a.name) {
                cache.record(&p, &a.sha1);
            }
        }
        Ok(dir)
    }
}

/// The lock held while the build `key` is made, checked or deleted.
pub fn build_lock(app_dir: &Path, key: &str) -> PathBuf {
    lock_path(app_dir, &format!("build-{key}"))
}

/// Copies to a path that must not exist yet, so a copy never writes through an existing hard
/// link into the store or into Lunar's own file.
fn copy_new(from: &Path, to: &Path) -> Result<()> {
    let mut src = std::fs::File::open(from)?;
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::io::copy(&mut src, &mut dst)?;
    Ok(())
}

pub const DONE: &str = ".snl-complete";

/// First 16 hex digits of the SHA-1 over every artifact's name and checksum.
pub fn build_key(meta: &LaunchMeta) -> String {
    let mut h = sha1_smol::Sha1::new();
    for a in meta
        .launch_type_data
        .artifacts
        .iter()
        .filter(|a| a.kind != ArtifactKind::Other)
    {
        h.update(a.name.as_bytes());
        h.update(b" ");
        h.update(a.sha1.as_bytes());
        h.update(b"\n");
    }
    h.digest().to_string()[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::api;

    const HELLO: &str = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d";

    fn meta_all_hello() -> LaunchMeta {
        let mut meta = api::parse(api::tests::SAMPLE).unwrap();
        for a in &mut meta.launch_type_data.artifacts {
            a.sha1 = HELLO.into();
        }
        meta
    }

    #[test]
    fn adopt_links_only_matching_files_and_builds_a_named_folder() {
        let app = tempfile::tempdir().unwrap();
        let lunar = tempfile::tempdir().unwrap();
        let store = Store::new(app.path());
        let mut cache = HashCache::default();

        let good = lunar.path().join("common.jar");
        std::fs::write(&good, b"hello").unwrap();
        assert!(store.adopt(&mut cache, &good, HELLO).unwrap());
        assert!(
            !store
                .adopt(
                    &mut cache,
                    &good,
                    "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed"
                )
                .unwrap()
        );
        assert_eq!(
            std::fs::read(store.path_of(HELLO).unwrap()).unwrap(),
            b"hello"
        );
        assert_eq!(
            std::fs::read(&good).unwrap(),
            b"hello",
            "Lunar's file untouched"
        );

        let meta = meta_all_hello();
        let builds = app.path().join("builds");
        let dir = store.build_dir(&mut cache, &builds, &meta).unwrap();
        assert_eq!(std::fs::read(dir.join("lunar.jar")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read(dir.join("hypixel").join("quickplay.json")).unwrap(),
            b"hello"
        );
        assert!(
            !dir.join("future.bin").exists(),
            "unknown kinds are skipped"
        );
        assert_eq!(store.build_dir(&mut cache, &builds, &meta).unwrap(), dir);
        assert_eq!(
            std::fs::read_dir(&builds).unwrap().count(),
            1,
            "no staging left"
        );
    }

    #[test]
    fn a_changed_build_file_is_rebuilt_from_the_store() {
        let app = tempfile::tempdir().unwrap();
        let store = Store::new(app.path());
        let mut cache = HashCache::default();
        download::write_atomic(&store.path_of(HELLO).unwrap(), b"hello").unwrap();
        let meta = meta_all_hello();
        let builds = app.path().join("builds");
        let dir = store.build_dir(&mut cache, &builds, &meta).unwrap();

        // Replace one link with different content (as if something wrote through it).
        std::fs::remove_file(dir.join("lunar.jar")).unwrap();
        std::fs::write(dir.join("lunar.jar"), b"tampered").unwrap();
        let dir2 = store.build_dir(&mut cache, &builds, &meta).unwrap();
        assert_eq!(std::fs::read(dir2.join("lunar.jar")).unwrap(), b"hello");
    }

    #[test]
    fn duplicate_names_are_refused() {
        let app = tempfile::tempdir().unwrap();
        let store = Store::new(app.path());
        let mut meta = meta_all_hello();
        meta.launch_type_data.artifacts[1].name = "COMMON.JAR".into();
        assert!(
            store
                .build_dir(&mut HashCache::default(), &app.path().join("builds"), &meta)
                .is_err()
        );
    }

    #[test]
    fn copy_new_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&a, b"one").unwrap();
        std::fs::write(&b, b"two").unwrap();
        assert!(copy_new(&a, &b).is_err());
        assert_eq!(std::fs::read(&b).unwrap(), b"two");
    }

    #[test]
    fn build_key_changes_with_any_checksum() {
        let mut meta = api::parse(api::tests::SAMPLE).unwrap();
        let a = build_key(&meta);
        meta.launch_type_data.artifacts[1].sha1 = "ff".into();
        assert_ne!(a, build_key(&meta));
    }
}
