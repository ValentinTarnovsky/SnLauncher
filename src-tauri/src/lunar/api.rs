//! Lunar's launch API: which files, JRE and JVM flags a version needs.
//!
//! `POST https://api.lunarclientprod.com/launcher/launch` (docs/lunar-launch.md). Each answer is
//! cached on disk so a version that worked once still starts without network.

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const LAUNCH_URL: &str = "https://api.lunarclientprod.com/launcher/launch";
/// Launcher version we report, the one measured in the spike.
pub const LAUNCHER_VERSION: &str = "3.8.7";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchMeta {
    pub launch_type_data: LaunchTypeData,
    pub jre: Jre,
    pub ui: Ui,
    #[serde(default)]
    pub base_modpack: Option<BaseModpack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchTypeData {
    pub artifacts: Vec<Artifact>,
    pub main_class: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ArtifactKind {
    #[serde(rename = "CLASS_PATH")]
    ClassPath,
    #[serde(rename = "NATIVES")]
    Natives,
    #[serde(rename = "EXTERNAL_FILE")]
    ExternalFile,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub name: String,
    pub sha1: String,
    pub url: String,
    #[serde(rename = "type")]
    pub kind: ArtifactKind,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Jre {
    pub folder_checksum: String,
    pub executable_path_in_archive: Vec<String>,
    #[serde(default)]
    pub extra_arguments: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Ui {
    pub source_sha1: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseModpack {
    pub version: String,
    #[serde(default)]
    pub mrpack_url: Option<String>,
    /// SHA-256 of the `.mrpack`.
    #[serde(default)]
    pub hash: Option<String>,
}

impl LaunchMeta {
    pub fn artifacts(&self, kind: ArtifactKind) -> impl Iterator<Item = &Artifact> {
        self.launch_type_data
            .artifacts
            .iter()
            .filter(move |a| a.kind == kind)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    success: bool,
    #[serde(flatten)]
    meta: Option<serde_json::Value>,
}

/// Asks the API for `version`, caching the answer in `cache_dir`. Falls back to the cached
/// answer when the network fails.
pub async fn fetch(
    client: &reqwest::Client,
    version: &str,
    module: &str,
    installation_id: &str,
    cache_dir: &Path,
) -> Result<Fetched> {
    let (text, live) = match fetch_live(client, version, module, installation_id).await {
        Ok(raw) => (raw, true),
        Err(live_err) => {
            // Only an answer for this very module: another module's files would not match.
            let legacy = crate::lunar::versions::CATALOG
                .iter()
                .any(|(v, l)| *v == version && l.module() == module)
                .then(|| cache_dir.join(format!("launch-{version}.json")));
            let cached = std::fs::read_to_string(cache_path(cache_dir, version, module))
                .or_else(|e| match &legacy {
                    Some(old) => std::fs::read_to_string(old),
                    None => Err(e),
                })
                .map_err(|_| match live_err {
                    Error::Http(_) => Error::MetaUnavailable(version.to_string()),
                    other => other,
                })?;
            (cached, false)
        }
    };
    let meta = parse(&text).ok_or_else(|| Error::UnknownVersion(version.to_string()))?;
    Ok(Fetched {
        meta,
        raw: serde_json::from_str(&text)?,
        text,
        live,
        module: module.to_string(),
    })
}

fn cache_path(cache_dir: &Path, version: &str, module: &str) -> std::path::PathBuf {
    cache_dir.join(format!("launch-{version}-{module}.json"))
}

/// The parsed answer plus the raw JSON, which still holds the download URLs.
pub struct Fetched {
    pub meta: LaunchMeta,
    pub raw: serde_json::Value,
    text: String,
    /// `false` when it came from the cache (no network).
    pub live: bool,
    module: String,
}

impl Fetched {
    /// Saves this answer as the last one whose files are all on disk. Call it only after the
    /// install succeeded, so an offline launch never picks a build that is half downloaded.
    pub fn remember(&self, version: &str, cache_dir: &Path) -> Result<()> {
        if self.live {
            crate::download::write_atomic(
                &cache_path(cache_dir, version, &self.module),
                self.text.as_bytes(),
            )?;
        }
        Ok(())
    }
}

async fn fetch_live(
    client: &reqwest::Client,
    version: &str,
    module: &str,
    installation_id: &str,
) -> Result<String> {
    let body = serde_json::json!({
        "hwid": "0",
        "installation_id": installation_id,
        "os": "win32",
        "arch": "x64",
        "os_release": "10.0",
        "launcher_version": LAUNCHER_VERSION,
        "branch": "master",
        "launch_type": "OFFLINE",
        "version": version,
        "module": module,
    });
    let raw = client
        .post(LAUNCH_URL)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;
    parse(&raw).ok_or_else(|| Error::UnknownVersion(version.to_string()))?;
    Ok(raw)
}

/// Parses an API answer; `None` when Lunar says it failed.
pub fn parse(raw: &str) -> Option<LaunchMeta> {
    let env: Envelope = serde_json::from_str(raw).ok()?;
    if !env.success {
        return None;
    }
    serde_json::from_value(env.meta?).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A trimmed API answer with the real shape and fake names, sums and URLs.
    pub const SAMPLE: &str = r#"{"success":true,"updateAssets":true,
      "launchTypeData":{"mainClass":"com.moonsworth.lunar.genesis.Genesis","artifacts":[
        {"name":"common.jar","sha1":"aa","url":"https://x/a","differentialUrl":"https://x/da","type":"CLASS_PATH","size":10,"mtime":1},
        {"name":"lunar.jar","sha1":"bb","url":"https://x/b","type":"CLASS_PATH","size":20,"mtime":1},
        {"name":"client-natives.zip","sha1":"cc","url":"https://x/c","type":"NATIVES","size":30,"mtime":1},
        {"name":"hypixel/quickplay.json","sha1":"dd","url":"https://x/d","type":"EXTERNAL_FILE","size":40,"mtime":1},
        {"name":"future.bin","sha1":"ee","url":"https://x/e","type":"SOMETHING_NEW","size":1,"mtime":1}]},
      "jre":{"download":{"url":"https://x/jre.zip","extension":"zip"},"folderChecksum":"abc123",
        "executablePathInArchive":["zulu21","bin","javaw.exe"],"extraArguments":["-Xflag1","-Dlunar.webosr.url=file:index.html"]},
      "ui":{"sourceSha1":"def999","assets":{}},"textures":{"indexUrl":"https://x/t"},
      "baseModpack":{"version":"0.0.28","hash":"h","mrpackUrl":"https://x/m.mrpack"},"canaryToken":"c"}"#;

    #[test]
    fn parses_the_api_shape() {
        let m = parse(SAMPLE).unwrap();
        assert_eq!(
            m.launch_type_data.main_class,
            "com.moonsworth.lunar.genesis.Genesis"
        );
        let cp: Vec<_> = m
            .artifacts(ArtifactKind::ClassPath)
            .map(|a| a.name.as_str())
            .collect();
        assert_eq!(cp, ["common.jar", "lunar.jar"]);
        assert_eq!(m.artifacts(ArtifactKind::Natives).count(), 1);
        assert_eq!(m.artifacts(ArtifactKind::Other).count(), 1);
        assert_eq!(m.jre.folder_checksum, "abc123");
        assert_eq!(m.ui.source_sha1, "def999");
        assert_eq!(m.base_modpack.unwrap().version, "0.0.28");
    }

    #[test]
    fn failed_answer_is_none() {
        assert!(parse(r#"{"success":false}"#).is_none());
        assert!(parse("not json").is_none());
    }
}
