//! The versions Lunar offers and how each one is named on disk.
//!
//! The launch API picks the loader itself (OptiFine up to 1.20.6, Fabric from 1.21), so the
//! module we send only has to be a valid one. Measured on 2026-12-14, see docs/lunar-launch.md.

use snl_protocol::VersionView;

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

/// Every version the launch API answered for, oldest first.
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

pub fn loader(version: &str) -> Option<Loader> {
    CATALOG
        .iter()
        .find(|(id, _)| *id == version)
        .map(|(_, l)| *l)
}

pub fn views() -> Vec<VersionView> {
    CATALOG
        .iter()
        .rev()
        .map(|(id, l)| VersionView {
            id: (*id).to_string(),
            loader: l.name().to_string(),
        })
        .collect()
}

/// Folder under `profiles/` that Lunar uses for a version: `1.21.11` -> `1.21`, `26.2` -> `26`.
pub fn profile_major(version: &str) -> String {
    let mut parts = version.split('.');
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_major_matches_lunar_folders() {
        assert_eq!(profile_major("1.21.11"), "1.21");
        assert_eq!(profile_major("1.21"), "1.21");
        assert_eq!(profile_major("1.8.9"), "1.8");
        assert_eq!(profile_major("1.7.10"), "1.7");
        assert_eq!(profile_major("26.2"), "26");
    }

    #[test]
    fn loader_split_is_at_1_21() {
        assert_eq!(loader("1.20.6"), Some(Loader::OptiFine));
        assert_eq!(loader("1.21"), Some(Loader::Fabric));
        assert_eq!(loader("26.2").map(Loader::module), Some("fabric"));
        assert_eq!(loader("1.99"), None);
    }

    #[test]
    fn views_are_newest_first() {
        let v = views();
        assert_eq!(v.first().map(|x| x.id.as_str()), Some("26.2"));
        assert_eq!(v.last().map(|x| x.id.as_str()), Some("1.7.10"));
    }
}
