//! Where Lunar keeps its files, and the checks SnLauncher runs on them before a launch.

use super::api::{ArtifactKind, LaunchMeta};
use crate::error::{Error, Result};
use crate::paths::{check_hex, join_under};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Port of the official launcher's IPC server; the game connects to it when no `--ipcPort`
/// is given, which is what lets it refresh expired Microsoft tokens.
pub const OFFICIAL_IPC_PORT: u16 = 28190;

#[derive(Debug, Clone)]
pub struct LunarInstall {
    pub root: PathBuf,
}

impl LunarInstall {
    /// `%USERPROFILE%\.lunarclient`, when Lunar has downloaded its game files there.
    pub fn detect() -> Option<Self> {
        let home = std::env::var_os("USERPROFILE")?;
        Self::at(PathBuf::from(home).join(".lunarclient"))
    }

    pub fn at(root: PathBuf) -> Option<Self> {
        root.join("offline")
            .join("multiver")
            .is_dir()
            .then_some(Self { root })
    }

    pub fn multiver(&self) -> PathBuf {
        self.root.join("offline").join("multiver")
    }
    pub fn accounts_path(&self) -> PathBuf {
        self.root
            .join("settings")
            .join("game")
            .join("accounts.json")
    }
    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("shared").join("assets")
    }
    pub fn textures_dir(&self) -> PathBuf {
        self.root.join("textures")
    }
    pub fn profile_dir(&self, major: &str) -> PathBuf {
        self.root.join("profiles").join(major)
    }
    pub fn ui_dir(&self, meta: &LaunchMeta) -> Result<PathBuf> {
        Ok(self.root.join("ui").join(check_hex(&meta.ui.source_sha1)?))
    }

    /// `jre/<folderChecksum>/<executablePathInArchive...>`, every part checked.
    pub fn java(&self, meta: &LaunchMeta) -> Result<PathBuf> {
        let root = self
            .root
            .join("jre")
            .join(check_hex(&meta.jre.folder_checksum)?);
        join_under(&root, &meta.jre.executable_path_in_archive.join("/"))
    }

    /// Lunar's installation id (sent to its API and passed to the game, like the official
    /// launcher does). A fresh random one when the file is missing.
    pub fn installation_id(&self) -> String {
        std::fs::read_to_string(self.root.join("launcher-cache").join("installation-id"))
            .map(|s| s.trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
    }

    /// Class path jars, the JRE, the UI and the natives zips the version needs but that are
    /// not on disk. Empty means ready to launch. Content is checked by SHA-1 in `download`; the
    /// API's `size` field is not reliable, so it is not used here.
    pub fn missing_files(&self, meta: &LaunchMeta, build_dir: &Path) -> Vec<String> {
        let mv = build_dir;
        let mut missing: Vec<String> = meta
            .artifacts(ArtifactKind::ClassPath)
            .chain(meta.artifacts(ArtifactKind::Natives))
            .filter(|a| !mv.join(&a.name).is_file())
            .map(|a| a.name.clone())
            .collect();
        if !self.java(meta).is_ok_and(|j| j.is_file()) {
            missing.push("Java de Lunar".into());
        }
        if !self
            .ui_dir(meta)
            .is_ok_and(|u| u.join("index.html").is_file())
        {
            missing.push("interfaz de Lunar".into());
        }
        missing
    }

    /// Fabric Loader version, read from a base modpack Lunar keeps in the version's profile:
    /// `lunar-modpack-fabric-<version>.mrpack` (1.21.x) or `lunar-modpack.mrpack` (26.x), or any
    /// other `.mrpack` there whose `dependencies.minecraft` is this version.
    pub fn fabric_loader_version(&self, version: &str, major: &str) -> Result<String> {
        let dir = self.profile_dir(major);
        let mut candidates = vec![dir.join(format!("lunar-modpack-fabric-{version}.mrpack"))];
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "mrpack") && !candidates.contains(&p) {
                    candidates.push(p);
                }
            }
        }
        for p in candidates {
            if let Ok(Some(loader)) = loader_from_mrpack(&p, version) {
                return Ok(loader);
            }
        }
        Err(Error::MissingFiles {
            version: version.to_string(),
            missing: "modpack base de Fabric".into(),
        })
    }

    /// Asset index id for `version`, checked against the indexes Lunar already downloaded.
    pub fn asset_index(&self, version: &str) -> Result<String> {
        let id =
            known_asset_index(version).ok_or_else(|| Error::UnknownVersion(version.to_string()))?;
        if self
            .assets_dir()
            .join("indexes")
            .join(format!("{id}.json"))
            .is_file()
        {
            Ok(id.to_string())
        } else {
            Err(Error::MissingFiles {
                version: version.to_string(),
                missing: format!("índice de assets {id}"),
            })
        }
    }
}

/// Fabric Loader version from a `.mrpack`, when the pack is for `version`.
pub fn loader_from_mrpack(path: &Path, version: &str) -> Result<Option<String>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut index = String::new();
    zip.by_name("modrinth.index.json")?
        .read_to_string(&mut index)?;
    let doc: serde_json::Value = serde_json::from_str(&index)?;
    if doc
        .pointer("/dependencies/minecraft")
        .and_then(|v| v.as_str())
        != Some(version)
    {
        return Ok(None);
    }
    Ok(doc
        .pointer("/dependencies/fabric-loader")
        .and_then(|v| v.as_str())
        .map(str::to_string))
}

/// Mojang's asset index id per version, checked on 2026-12-14 against each version's manifest
/// (`piston-meta.mojang.com/mc/game/version_manifest_v2.json` -> version -> `assetIndex.id`).
pub fn known_asset_index(version: &str) -> Option<&'static str> {
    Some(match version {
        "1.7.10" => "1.7.10",
        "1.8.9" => "1.8",
        "1.12.2" => "1.12",
        "1.16.5" => "1.16",
        "1.17.1" => "1.17",
        "1.18.2" => "1.18",
        "1.19.2" => "1.19",
        "1.19.4" => "3",
        "1.20.1" => "5",
        "1.20.4" => "12",
        "1.20.6" => "16",
        "1.21" | "1.21.1" => "17",
        "1.21.4" => "19",
        "1.21.5" => "24",
        "1.21.8" => "26",
        "1.21.10" => "27",
        "1.21.11" => "29",
        "26.1" => "30",
        "26.2" => "32",
        _ => return None,
    })
}

/// `true` when the official Lunar launcher is listening for the game.
pub fn official_launcher_open() -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], OFFICIAL_IPC_PORT));
    TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok()
}

/// The official launcher executable, to open it when a session needs refreshing.
pub fn official_launcher_exe() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let p = Path::new(&local)
        .join("Programs")
        .join("lunarclient")
        .join("Lunar Client.exe");
    p.is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lunar::api;
    use std::io::Write;

    fn fake_install() -> (tempfile::TempDir, LunarInstall) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("offline").join("multiver")).unwrap();
        let li = LunarInstall::at(dir.path().to_path_buf()).unwrap();
        (dir, li)
    }

    #[test]
    fn detect_needs_multiver() {
        let dir = tempfile::tempdir().unwrap();
        assert!(LunarInstall::at(dir.path().to_path_buf()).is_none());
    }

    #[test]
    fn missing_files_checks_presence() {
        let (_d, li) = fake_install();
        let meta = api::parse(api::tests::SAMPLE).unwrap();
        let mv = li.multiver();
        // Size differs from the API on purpose: presence is what counts here.
        std::fs::write(mv.join("common.jar"), vec![0u8; 3]).unwrap();
        let missing = li.missing_files(&meta, &mv);
        assert!(!missing.contains(&"common.jar".to_string()));
        assert!(missing.contains(&"lunar.jar".to_string()));
        assert!(missing.contains(&"client-natives.zip".to_string()));
        assert!(missing.contains(&"Java de Lunar".to_string()));
        assert!(missing.contains(&"interfaz de Lunar".to_string()));
    }

    fn write_mrpack(path: &Path, mc: &str, loader: &str) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        z.start_file(
            "modrinth.index.json",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        z.write_all(
            format!(r#"{{"dependencies":{{"fabric-loader":"{loader}","minecraft":"{mc}"}}}}"#)
                .as_bytes(),
        )
        .unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn fabric_loader_comes_from_the_matching_modpack() {
        let (_d, li) = fake_install();
        let p121 = li.profile_dir("1.21");
        std::fs::create_dir_all(&p121).unwrap();
        write_mrpack(
            &p121.join("lunar-modpack-fabric-1.21.11.mrpack"),
            "1.21.11",
            "0.20.1",
        );
        assert_eq!(
            li.fabric_loader_version("1.21.11", "1.21").unwrap(),
            "0.20.1"
        );
        assert!(matches!(
            li.fabric_loader_version("1.21.8", "1.21"),
            Err(Error::MissingFiles { .. })
        ));

        // 26.x keeps an unversioned name; a pack for another version is ignored.
        let p26 = li.profile_dir("26");
        std::fs::create_dir_all(&p26).unwrap();
        write_mrpack(&p26.join("lunar-modpack.mrpack"), "26.2", "0.19.3");
        write_mrpack(&p26.join("base-modpack.mrpack"), "26.1", "0.18.0");
        assert_eq!(li.fabric_loader_version("26.2", "26").unwrap(), "0.19.3");
        assert_eq!(li.fabric_loader_version("26.1", "26").unwrap(), "0.18.0");
    }

    #[test]
    fn asset_index_must_exist_on_disk() {
        let (_d, li) = fake_install();
        assert!(matches!(
            li.asset_index("1.21.11"),
            Err(Error::MissingFiles { .. })
        ));
        let idx = li.assets_dir().join("indexes");
        std::fs::create_dir_all(&idx).unwrap();
        std::fs::write(idx.join("29.json"), "{}").unwrap();
        assert_eq!(li.asset_index("1.21.11").unwrap(), "29");
        assert!(matches!(
            li.asset_index("9.9"),
            Err(Error::UnknownVersion(_))
        ));
    }

    #[test]
    fn every_catalog_version_has_an_asset_index() {
        for (v, _) in crate::lunar::versions::CATALOG {
            assert!(known_asset_index(v).is_some(), "{v}");
        }
    }
}
