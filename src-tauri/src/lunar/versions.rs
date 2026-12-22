//! The versions Lunar offers and how each one is named on disk.
//!
//! The list comes from Lunar's metadata API (`GET /launcher/metadata/versions/lunar`, the one
//! the official launcher reads), saved in `cache/versions-lunar.json` so it also works
//! offline. Each version runs with the module Lunar marks as its default (`fabric` for most,
//! `lunar` for 1.8.9 and other OptiFine versions) and names its asset index. Until a list was
//! ever read, the built-in `CATALOG` (measured on 2026-12-14) stands in.

use crate::error::Result;
use serde::{Deserialize, Serialize};
use snl_protocol::VersionView;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

const METADATA_URL: &str = "https://api.lunarclientprod.com/launcher/metadata/versions/lunar";
const CACHE_FILE: &str = "versions-lunar.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loader {
    OptiFine,
    Fabric,
}

impl Loader {
    /// `module` value for the launch API.
    pub fn module(self) -> &'static str {
        match self {
            Loader::OptiFine => "lunar",
            Loader::Fabric => "fabric",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Loader::OptiFine => "optifine",
            Loader::Fabric => "fabric",
        }
    }
}

/// The modules SnLauncher runs.
pub const MODULES: [&str; 2] = ["fabric", "lunar"];

/// Built-in list, oldest first: used until Lunar's own list was read once.
pub const CATALOG: &[(&str, Loader)] = &[
    ("1.7.10", Loader::OptiFine),
    ("1.8.9", Loader::OptiFine),
    ("1.12.2", Loader::OptiFine),
    ("1.16.5", Loader::OptiFine),
    ("1.17.1", Loader::OptiFine),
    ("1.18.2", Loader::OptiFine),
    ("1.19.2", Loader::OptiFine),
    ("1.19.4", Loader::OptiFine),
    ("1.20.1", Loader::OptiFine),
    ("1.20.4", Loader::OptiFine),
    ("1.20.6", Loader::OptiFine),
    ("1.21", Loader::Fabric),
    ("1.21.1", Loader::Fabric),
    ("1.21.4", Loader::Fabric),
    ("1.21.5", Loader::Fabric),
    ("1.21.8", Loader::Fabric),
    ("1.21.10", Loader::Fabric),
    ("1.21.11", Loader::Fabric),
    ("26.1", Loader::Fabric),
    ("26.2", Loader::Fabric),
];

/// The asset index a version uses (Mojang's, named by the API).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetsRef {
    pub id: String,
    pub url: String,
    pub sha1: String,
}

/// One version of Lunar's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    /// Lunar's `profiles/` folder for it (`1.21`, `26`).
    pub major: String,
    /// The module it runs with.
    pub module: String,
    pub assets: Option<AssetsRef>,
}

static LIVE: RwLock<Option<Vec<Entry>>> = RwLock::new(None);

#[derive(Deserialize)]
struct Metadata {
    versions: Vec<MajorVersion>,
}

#[derive(Deserialize)]
struct MajorVersion {
    id: String,
    #[serde(default)]
    subversions: Vec<SubVersion>,
}

#[derive(Deserialize)]
struct SubVersion {
    id: String,
    #[serde(default)]
    modules: Vec<Module>,
    #[serde(default)]
    assets: Option<AssetsRef>,
}

#[derive(Deserialize)]
struct Module {
    id: String,
    #[serde(default)]
    default: bool,
}

/// Lunar's answer as entries. The module is Lunar's default for the version when it is one
/// SnLauncher runs (`fabric`, `lunar`), else `fabric` or `lunar` when offered.
pub fn parse_metadata(text: &str) -> Option<Vec<Entry>> {
    let m: Metadata = serde_json::from_str(text).ok()?;
    let mut out = Vec::new();
    for major in m.versions {
        for sub in major.subversions {
            let known = |id: &str| MODULES.contains(&id);
            let module = sub
                .modules
                .iter()
                .find(|x| x.default && known(&x.id))
                .or_else(|| sub.modules.iter().find(|x| x.id == "fabric"))
                .or_else(|| sub.modules.iter().find(|x| x.id == "lunar"))
                .map(|x| x.id.clone());
            let Some(module) = module else {
                continue;
            };
            // Version ids and majors name folders and files: only plain ones.
            if !valid_version(&sub.id) || !valid_version(&major.id) {
                continue;
            }
            // An index id names a file: a bad one counts as none. Without an asset index
            // SnLauncher could not start it.
            let assets = sub.assets.filter(|a| valid_version(&a.id));
            if assets.is_none() && crate::lunar::install::known_asset_index(&sub.id).is_none() {
                continue;
            }
            out.push(Entry {
                id: sub.id,
                major: major.id.clone(),
                module,
                assets,
            });
        }
    }
    (!out.is_empty()).then_some(out)
}

fn builtin() -> Vec<Entry> {
    CATALOG
        .iter()
        .map(|(id, l)| Entry {
            id: (*id).to_string(),
            major: computed_major(id),
            module: l.module().to_string(),
            assets: None,
        })
        .collect()
}

/// The list in use: Lunar's when it was read, else the built-in one.
pub fn entries() -> Vec<Entry> {
    LIVE.read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_else(builtin)
}

/// `1.21.11`, `26.4.1-rc-2`: starts with a digit, then letters, digits, `.`, `-` or `_`,
/// never `..`; safe as a folder or file name.
pub fn valid_version(v: &str) -> bool {
    v.len() <= 32
        && v.starts_with(|c: char| c.is_ascii_digit())
        && !v.contains("..")
        && !v.ends_with('.')
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn entry(version: &str) -> Option<Entry> {
    entry_in(&entries(), version)
}

/// One version as the list says now: a launch reads it once and uses only that, so a refresh
/// in the middle never mixes two answers.
pub fn lookup(version: &str) -> Option<Entry> {
    entry(version)
}

impl Entry {
    pub fn loader(&self) -> Loader {
        loader_of(self)
    }
}

fn entry_in(list: &[Entry], version: &str) -> Option<Entry> {
    list.iter().find(|e| e.id == version).cloned()
}

fn loader_of(e: &Entry) -> Loader {
    if e.module == "fabric" {
        Loader::Fabric
    } else {
        Loader::OptiFine
    }
}

pub fn loader(version: &str) -> Option<Loader> {
    entry(version).as_ref().map(loader_of)
}

/// The module to ask the launch API for.
pub fn module(version: &str) -> Option<String> {
    entry(version).map(|e| e.module)
}

/// The asset index Lunar's list names for `version` (none from the built-in list).
pub fn assets(version: &str) -> Option<AssetsRef> {
    entry(version).and_then(|e| e.assets)
}

fn sort_key(id: &str) -> (Vec<u64>, bool) {
    let (core, pre) = match id.split_once('-') {
        Some((c, _)) => (c, true),
        None => (id, false),
    };
    (
        core.split('.').map(|p| p.parse().unwrap_or(0)).collect(),
        // A release sorts above its own pre-releases.
        !pre,
    )
}

/// Every version, newest first.
pub fn views() -> Vec<VersionView> {
    views_of(entries())
}

fn views_of(mut list: Vec<Entry>) -> Vec<VersionView> {
    list.sort_by_key(|e| std::cmp::Reverse(sort_key(&e.id)));
    list.into_iter()
        .map(|e| VersionView {
            loader: loader_of(&e).name().to_string(),
            id: e.id,
        })
        .collect()
}

/// Folder under `profiles/` that Lunar uses for a version: `1.21.11` -> `1.21`, `26.2` -> `26`.
pub fn profile_major(version: &str) -> String {
    entry(version)
        .map(|e| e.major)
        .filter(|m| valid_version(m))
        .unwrap_or_else(|| computed_major(version))
}

fn computed_major(version: &str) -> String {
    let mut parts = version.split(['.', '-']);
    let first = parts.next().unwrap_or(version);
    if first == "1" {
        match parts.next() {
            Some(minor) => format!("1.{minor}"),
            None => "1".to_string(),
        }
    } else {
        first.to_string()
    }
}

fn cache_file(app_dir: &Path) -> PathBuf {
    app_dir.join("cache").join(CACHE_FILE)
}

/// Uses the list saved last time, if any (at startup, before the network answers).
/// Whether Lunar's list (fresh or saved) is in use, rather than the built-in fallback.
pub fn has_live() -> bool {
    LIVE.read().unwrap_or_else(|e| e.into_inner()).is_some()
}

pub fn load_cached(app_dir: &Path) {
    if let Some(list) = std::fs::read_to_string(cache_file(app_dir))
        .ok()
        .and_then(|t| parse_metadata(&t))
    {
        *LIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(list);
    }
}

/// Reads Lunar's current list and saves it; on failure the list in use stays.
pub async fn refresh(app_dir: &Path, installation_id: &str) -> Result<usize> {
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()?;
    let url = reqwest::Url::parse_with_params(
        METADATA_URL,
        &[
            ("installation_id", installation_id),
            ("os", "win32"),
            ("os_release", "10.0"),
            ("arch", "x64"),
            ("launcher_version", crate::lunar::api::LAUNCHER_VERSION),
            ("branch", "master"),
        ],
    )
    .map_err(|e| crate::error::Error::Invalid(e.to_string()))?;
    let text = http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    let list = parse_metadata(&text).ok_or_else(|| {
        crate::error::Error::Invalid(
            "Lunar respondió una lista de versiones que no entiendo.".into(),
        )
    })?;
    crate::download::write_atomic(&cache_file(app_dir), text.as_bytes())?;
    let n = list.len();
    *LIVE.write().unwrap_or_else(|e| e.into_inner()) = Some(list);
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"launchResolution":true,"branchReset":false,"recommendedLibraries":[],
      "versions":[
        {"id":"26","subversions":[
          {"id":"26.3","default":true,"assets":{"id":"34","url":"https://piston-meta.mojang.com/v1/packages/abc/34.json","sha1":"abc"},
           "modules":[{"id":"lunar-noOF","default":false},{"id":"fabric","default":true}]},
          {"id":"26.4.1-rc-2","modules":[{"id":"fabric","default":true}]}]},
        {"id":"1.8","subversions":[{"id":"1.8.9","modules":[{"id":"lunar","default":true},{"id":"forge","default":false}],
          "assets":{"id":"1.8","url":"https://x/1.8.json","sha1":"def"}}]},
        {"id":"1.20","subversions":[{"id":"1.20.6","modules":[{"id":"lunar-noOF","default":true},{"id":"lunar","default":false},{"id":"fabric","default":false}]}]},
        {"id":"9","subversions":[{"id":"9.0","modules":[{"id":"vanilla","default":true}]}]}
      ]}"#;

    #[test]
    fn lunar_list_drives_versions_modules_and_assets() {
        let list = parse_metadata(SAMPLE).unwrap();
        assert_eq!(
            list.len(),
            3,
            "left out: no module SnLauncher runs, and no asset index (26.4.1-rc-2)"
        );
        assert!(valid_version("26.4.1-rc-2") && valid_version("1.21.11"));
        assert!(!valid_version("..") && !valid_version("1/2") && !valid_version(".1"));
        assert!(!valid_version("1..2") && !valid_version("26."));
        let e = |id: &str| list.iter().find(|x| x.id == id).unwrap().clone();
        assert_eq!(
            (e("26.3").major.as_str(), e("26.3").module.as_str()),
            ("26", "fabric")
        );
        assert_eq!(e("26.3").assets.unwrap().id, "34");
        assert_eq!(e("1.8.9").module, "lunar");
        assert_eq!(
            e("1.20.6").module,
            "fabric",
            "an unknown default falls back to fabric"
        );
        assert!(parse_metadata("{}").is_none());
        assert!(parse_metadata(r#"{"versions":[]}"#).is_none());

        // (Pure functions over the list: the shared list in use is left alone, other tests
        // read it at the same time.)
        assert_eq!(
            entry_in(&list, "26.3").as_ref().map(loader_of),
            Some(Loader::Fabric)
        );
        assert_eq!(
            entry_in(&list, "1.8.9").as_ref().map(loader_of),
            Some(Loader::OptiFine)
        );
        assert!(
            entry_in(&list, "1.21.11").is_none(),
            "only what Lunar lists"
        );
        let ids: Vec<String> = views_of(list).into_iter().map(|v| v.id).collect();
        assert_eq!(ids, ["26.3", "1.20.6", "1.8.9"]);
        // The built-in list until Lunar's was read.
        assert_eq!(
            entry_in(&builtin(), "1.21.11").map(|e| e.module).as_deref(),
            Some("fabric")
        );
        assert_eq!(
            views_of(builtin()).first().map(|v| v.id.as_str()),
            Some("26.2")
        );
    }

    #[test]
    fn profile_major_matches_lunar_folders() {
        assert_eq!(computed_major("1.21.11"), "1.21");
        assert_eq!(computed_major("1.21"), "1.21");
        assert_eq!(computed_major("1.8.9"), "1.8");
        assert_eq!(computed_major("1.7.10"), "1.7");
        assert_eq!(computed_major("26.2"), "26");
        assert_eq!(computed_major("26.4.1-rc-2"), "26");
    }

    #[test]
    fn releases_sort_above_their_pre_releases() {
        let mut ids = ["26.4", "26.4.1-rc-2", "26.4.1", "1.21.11", "26.10"];
        ids.sort_by_key(|a| std::cmp::Reverse(sort_key(a)));
        assert_eq!(ids, ["26.10", "26.4.1", "26.4.1-rc-2", "26.4", "1.21.11"]);
    }
}
