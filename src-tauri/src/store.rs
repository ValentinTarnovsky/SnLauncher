//! Content-addressed store for Lunar's game files, plus one folder per build.
//!
//! Different versions ship different files under the SAME name (26.2's `lunar.jar` is not
//! 1.21.11's), so a single shared folder breaks as soon as two versions run at once. Here every
//! file lives once under `store/<sha1>`, and each build gets `builds/<key>/` made of hard links
//! named the way the game expects. A file Lunar already has with the right SHA-1 is linked from
//! its folder instead of downloaded. Nothing here writes into Lunar's folders.

use crate::download::{self, HashCache};
use crate::error::Result;
use crate::lunar::api::{ArtifactKind, LaunchMeta};
use crate::paths::{check_hex, join_under};
use std::path::{Path, PathBuf};

pub struct Store {
    pub root: PathBuf,
}

impl Store {
    pub fn new(app_dir: &Path) -> Self {
        Self {
            root: app_dir.join("store"),
        }
    }

    /// Where the file with this SHA-1 lives.
    pub fn path_of(&self, sha1: &str) -> Result<PathBuf> {
        let sha = check_hex(sha1)?;
        Ok(self.root.join(&sha[..2.min(sha.len())]).join(sha))
    }

    /// Puts a file Lunar already has into the store when its SHA-1 matches: a hard link (same
    /// disk, no extra space) or a copy. Returns `true` when the store now has it.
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
        if std::fs::hard_link(existing, &tmp).is_err() {
            std::fs::copy(existing, &tmp)?;
        }
        match std::fs::rename(&tmp, &dest) {
            Ok(()) => {}
            Err(_) if dest.is_file() => {
                let _ = std::fs::remove_file(&tmp);
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e.into());
            }
        }
        cache.record(&dest, sha1);
        Ok(true)
    }

    /// The folder for this build: every class path, natives and external file under its own
    /// name, as hard links into the store. Built in a staging folder and renamed into place.
    pub fn build_dir(&self, builds_root: &Path, meta: &LaunchMeta) -> Result<PathBuf> {
        let key = build_key(meta);
        let dir = builds_root.join(&key);
        if dir.join(DONE).is_file() {
            return Ok(dir);
        }
        std::fs::create_dir_all(builds_root)?;
        let staged = builds_root.join(format!(
            ".{key}.{}.snl-staging",
            uuid::Uuid::new_v4().simple()
        ));
        let result = (|| -> Result<()> {
            for a in meta
                .launch_type_data
                .artifacts
                .iter()
                .filter(|a| a.kind != ArtifactKind::Other)
            {
                let to = join_under(&staged, &a.name)?;
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let from = self.path_of(&a.sha1)?;
                if std::fs::hard_link(&from, &to).is_err() {
                    std::fs::copy(&from, &to)?;
                }
            }
            std::fs::write(staged.join(DONE), b"")?;
            if dir.join(DONE).is_file() {
                return Ok(());
            }
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            std::fs::rename(&staged, &dir).or_else(|e| {
                if dir.join(DONE).is_file() {
                    Ok(())
                } else {
                    Err(e)
                }
            })?;
            Ok(())
        })();
        if staged.exists() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        result.map(|()| dir)
    }
}

const DONE: &str = ".snl-complete";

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

/// Writes `bytes` (already verified as `sha1`) into the store.
pub fn put(store: &Store, cache: &mut HashCache, sha1: &str, bytes: &[u8]) -> Result<()> {
    let dest = store.path_of(sha1)?;
    download::write_atomic(&dest, bytes)?;
    cache.record(&dest, sha1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::api;

    #[test]
    fn adopt_links_only_matching_files_and_builds_a_named_folder() {
        let app = tempfile::tempdir().unwrap();
        let lunar = tempfile::tempdir().unwrap();
        let store = Store::new(app.path());
        let mut cache = HashCache::default();

        // "hello" has SHA-1 aaf4c6...; a file with other content must not be adopted.
        let good = lunar.path().join("common.jar");
        std::fs::write(&good, b"hello").unwrap();
        assert!(
            store
                .adopt(
                    &mut cache,
                    &good,
                    "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d"
                )
                .unwrap()
        );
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
            std::fs::read(
                store
                    .path_of("aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d")
                    .unwrap()
            )
            .unwrap(),
            b"hello"
        );
        // Lunar's file is untouched.
        assert_eq!(std::fs::read(&good).unwrap(), b"hello");

        let mut meta = api::parse(api::tests::SAMPLE).unwrap();
        for a in &mut meta.launch_type_data.artifacts {
            a.sha1 = "aaf4c61ddcc5e8a2dabede0f3b482cd9aea9434d".into();
        }
        let dir = store.build_dir(&app.path().join("builds"), &meta).unwrap();
        assert_eq!(std::fs::read(dir.join("lunar.jar")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read(dir.join("hypixel").join("quickplay.json")).unwrap(),
            b"hello"
        );
        assert!(
            !dir.join("future.bin").exists(),
            "unknown kinds are skipped"
        );
        assert_eq!(
            store.build_dir(&app.path().join("builds"), &meta).unwrap(),
            dir
        );
        assert_eq!(
            std::fs::read_dir(app.path().join("builds"))
                .unwrap()
                .count(),
            1,
            "no staging left"
        );
    }

    #[test]
    fn build_key_changes_with_any_checksum() {
        let mut meta = api::parse(api::tests::SAMPLE).unwrap();
        let a = build_key(&meta);
        meta.launch_type_data.artifacts[1].sha1 = "ff".into();
        assert_ne!(a, build_key(&meta));
    }
}
