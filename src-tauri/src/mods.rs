//! An instance's Fabric mods: the jars in `<mods dir>/fabric-<version>`, where Lunar loads them
//! from (`-Dichor.fabric.localModPath` points at `<mods dir>`). A mod is switched off by
//! renaming `x.jar` to `x.jar.disabled`, which Fabric skips.

use crate::error::{Error, Result};
use crate::lock::{FileLock, lock_path};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

const DISABLED: &str = ".disabled";
/// Biggest `fabric.mod.json` (or nested jar) read from a mod.
const MAX_ENTRY: u64 = 4 * 1024 * 1024;

/// The folder Lunar loads a version's mods from, inside an instance's mods dir.
pub fn version_dir(mods_root: &Path, version: &str) -> PathBuf {
    mods_root.join(format!("fabric-{version}"))
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ModView {
    /// File name, `.jar` or `.jar.disabled`.
    pub file: String,
    pub enabled: bool,
    pub id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub size: u64,
    /// What may keep it from loading, in Spanish; empty when nothing.
    pub warnings: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FabricMod {
    id: Option<String>,
    name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    #[serde(default)]
    depends: HashMap<String, serde_json::Value>,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    jars: Vec<NestedJar>,
}

#[derive(Debug, Deserialize)]
struct NestedJar {
    file: String,
}

/// What a jar declares: itself, and the ids its nested jars provide.
struct JarInfo {
    meta: Option<FabricMod>,
    nested_ids: Vec<String>,
}

fn read_entry<R: Read + std::io::Seek>(z: &mut zip::ZipArchive<R>, name: &str) -> Option<Vec<u8>> {
    let f = z.by_name(name).ok()?;
    if f.size() > MAX_ENTRY {
        return None;
    }
    let mut b = Vec::new();
    f.take(MAX_ENTRY).read_to_end(&mut b).ok()?;
    Some(b)
}

fn parse_meta(bytes: &[u8]) -> Option<FabricMod> {
    // Some mods write comments or trailing commas; a strict parse failing just means "unknown".
    serde_json::from_slice(bytes).ok()
}

fn inspect(path: &Path) -> JarInfo {
    let Ok(f) = std::fs::File::open(path) else {
        return JarInfo {
            meta: None,
            nested_ids: Vec::new(),
        };
    };
    let Ok(mut z) = zip::ZipArchive::new(std::io::BufReader::new(f)) else {
        return JarInfo {
            meta: None,
            nested_ids: Vec::new(),
        };
    };
    let meta = read_entry(&mut z, "fabric.mod.json").and_then(|b| parse_meta(&b));
    let mut nested_ids = Vec::new();
    for j in meta.as_ref().map(|m| m.jars.as_slice()).unwrap_or_default() {
        let Some(bytes) = read_entry(&mut z, &j.file) else {
            continue;
        };
        let Ok(mut inner) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
            continue;
        };
        if let Some(m) = read_entry(&mut inner, "fabric.mod.json").and_then(|b| parse_meta(&b)) {
            nested_ids.extend(m.id);
            nested_ids.extend(m.provides);
        }
    }
    JarInfo { meta, nested_ids }
}

/// `x.jar` -> `x`, `x.JAR.disabled` -> `x` (any case), with whether it was switched off.
fn split_name(file: &str) -> Option<(&str, bool)> {
    let lower = file.to_ascii_lowercase();
    if lower.ends_with(".jar.disabled") {
        Some((&file[..file.len() - ".jar.disabled".len()], true))
    } else if lower.ends_with(".jar") {
        Some((&file[..file.len() - ".jar".len()], false))
    } else {
        None
    }
}

/// A file name this module handles: a plain name ending in `.jar` or `.jar.disabled`.
fn check_file(file: &str) -> Result<()> {
    let plain = !file.is_empty()
        && !file.contains(['/', '\\', ':'])
        && file != "."
        && file != ".."
        && split_name(file).is_some_and(|(stem, _)| !stem.is_empty());
    if plain {
        Ok(())
    } else {
        Err(Error::Invalid(format!("{file} no es un mod (.jar).")))
    }
}

/// Every mod in `dir` (a version folder), sorted by name, with warnings for `mc_version`.
pub fn list(dir: &Path, mc_version: &str) -> Result<Vec<ModView>> {
    // A folder not made yet has no mods; one that cannot be read is an error, not "none".
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut found: Vec<(ModView, JarInfo)> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let file = e.file_name().to_str()?.to_string();
            check_file(&file).ok()?;
            let info = inspect(&e.path());
            let m = info.meta.as_ref();
            let view = ModView {
                enabled: !split_name(&file).is_some_and(|(_, off)| off),
                id: m.and_then(|m| m.id.clone()),
                name: m.and_then(|m| m.name.clone()),
                version: m.and_then(|m| m.version.clone()),
                description: m.and_then(|m| m.description.clone()),
                size: e.metadata().map(|m| m.len()).unwrap_or(0),
                warnings: Vec::new(),
                file,
            };
            Some((view, info))
        })
        .collect();
    // What the enabled mods provide, to spot missing dependencies.
    let mut present: HashSet<String> = HashSet::new();
    let mut by_id: HashMap<String, Vec<String>> = HashMap::new();
    for (v, info) in found.iter().filter(|(v, _)| v.enabled) {
        if let Some(m) = &info.meta {
            present.extend(m.id.clone());
            present.extend(m.provides.iter().cloned());
            if let Some(id) = &m.id {
                by_id.entry(id.clone()).or_default().push(v.file.clone());
            }
        }
        present.extend(info.nested_ids.iter().cloned());
    }
    // With Fabric API's jar in the folder its real modules are known (nested jars); before
    // Lunar downloads it, its module names are assumed.
    let api_present = present.contains("fabric-api");
    let mc = parse_version(mc_version);
    for (v, info) in &mut found {
        let Some(m) = &info.meta else {
            v.warnings
                .push("No es un mod de Fabric: no se va a cargar.".into());
            continue;
        };
        if let (Some(mc), Some(range)) = (&mc, m.depends.get("minecraft"))
            && !predicate_any(range, mc)
        {
            v.warnings
                .push(format!("Es para Minecraft {}.", predicate_text(range)));
        }
        if v.enabled
            && let Some(id) = &m.id
            && let Some(files) = by_id.get(id)
            && files.len() > 1
        {
            let others: Vec<&str> = files
                .iter()
                .filter(|f| **f != v.file)
                .map(String::as_str)
                .collect();
            v.warnings
                .push(format!("Repetido: {} es el mismo mod.", others.join(", ")));
        }
        if v.enabled {
            let mut missing: Vec<&str> = m
                .depends
                .keys()
                .map(String::as_str)
                .filter(|d| !(builtin(d) && !api_present) && !builtin_always(d))
                .filter(|d| !present.contains(*d))
                .collect();
            missing.sort_unstable();
            if !missing.is_empty() {
                v.warnings
                    .push(format!("Le falta: {}.", missing.join(", ")));
            }
        }
    }
    let mut out: Vec<ModView> = found.into_iter().map(|(v, _)| v).collect();
    out.sort_by_key(|v| {
        v.name
            .clone()
            .unwrap_or_else(|| v.file.clone())
            .to_lowercase()
    });
    Ok(out)
}

/// Dependencies the game, the loader or Fabric API provide (Lunar downloads Fabric API on
/// start). Fabric API's own modules are `fabric-<name>-v<n>` plus a few fixed ids; anything
/// else named `fabric-...` (Fabric Language Kotlin, say) is a mod of its own.
fn builtin(id: &str) -> bool {
    let api_module = id.starts_with("fabric-")
        && id
            .rsplit_once("-v")
            .is_some_and(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
    builtin_always(id) || matches!(id, "fabric-api" | "fabric-api-base") || api_module
}

/// What the game and the loader always provide.
fn builtin_always(id: &str) -> bool {
    matches!(id, "minecraft" | "java" | "fabricloader" | "fabric")
}

/// Switches a mod on (`x.jar`) or off (`x.jar.disabled`). Returns its new file name.
pub fn set_enabled(dir: &Path, file: &str, on: bool) -> Result<String> {
    check_file(file)?;
    let from = dir.join(file);
    if !from.is_file() {
        return Err(Error::Invalid(format!("No existe el mod {file}.")));
    }
    let (stem, _) = split_name(file).expect("checked above");
    let to_name = if on {
        format!("{stem}.jar")
    } else {
        format!("{stem}.jar{DISABLED}")
    };
    if to_name == file {
        return Ok(to_name);
    }
    let to = dir.join(&to_name);
    if to.exists() {
        return Err(Error::Invalid(format!(
            "Ya hay un {to_name} en la carpeta: sacá uno de los dos."
        )));
    }
    std::fs::rename(&from, &to).map_err(|e| {
        // A jar Java has open cannot be renamed on Windows.
        if e.raw_os_error() == Some(32) {
            Error::Invalid("El mod está en uso: cerrá el cliente y probá de nuevo.".into())
        } else {
            e.into()
        }
    })?;
    Ok(to_name)
}

/// A mod by file name (with or without `.jar`), mod id or name; ambiguous names are refused.
pub fn find(list: &[ModView], wanted: &str) -> Result<String> {
    // `x`, `x.jar` and `x.jar.disabled` (any case) all name the same mod, on or off.
    let base = |f: &str| {
        let l = f.trim().to_lowercase();
        let l = l.strip_suffix(".disabled").unwrap_or(&l).to_string();
        l.strip_suffix(".jar").unwrap_or(&l).to_string()
    };
    let w = base(wanted);
    if let Some(m) = list.iter().find(|m| base(&m.file) == w) {
        return Ok(m.file.clone());
    }
    let plain = wanted.trim().to_lowercase();
    let hits: Vec<&ModView> = list
        .iter()
        .filter(|m| {
            m.id.as_deref().is_some_and(|i| i.to_lowercase() == plain)
                || m.name.as_deref().is_some_and(|n| n.to_lowercase() == plain)
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.file.clone()),
        [] => Err(Error::Invalid(format!(
            "No hay un mod {wanted} en esa instancia."
        ))),
        many => Err(Error::Invalid(format!(
            "Hay varios mods {wanted}: usá el archivo ({}).",
            many.iter()
                .map(|m| m.file.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// How an import went, jar by jar: one that fails never hides what the others did.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
pub struct Added {
    /// Names of the jars copied.
    pub added: Vec<String>,
    pub failed: Vec<NotAdded>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct NotAdded {
    pub file: String,
    pub error: String,
}

/// Copies jars into `dir` (the extension written as `.jar`). A jar with the same name is
/// replaced (an update), and a switched-off copy of it goes only once the new one is in;
/// anything that is not a `.jar` file is refused.
pub fn add(dir: &Path, sources: &[PathBuf]) -> Result<Added> {
    std::fs::create_dir_all(dir)?;
    let mut out = Added::default();
    for src in sources {
        match add_one(dir, src) {
            Ok(name) => out.added.push(name),
            Err(e) => out.failed.push(NotAdded {
                file: src
                    .file_name()
                    .unwrap_or(src.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                error: e.to_string(),
            }),
        }
    }
    Ok(out)
}

fn add_one(dir: &Path, src: &Path) -> Result<String> {
    let name = src
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| match split_name(n) {
            Some((stem, false)) if !stem.is_empty() => Some(format!("{stem}.jar")),
            _ => None,
        })
        .ok_or_else(|| Error::Invalid(format!("{} no es un mod (.jar).", src.display())))?;
    if !src.is_file() {
        return Err(Error::Invalid(format!("No encontré {}.", src.display())));
    }
    let in_use = |e: std::io::Error| {
        if e.raw_os_error() == Some(5) || e.raw_os_error() == Some(32) {
            Error::Invalid(format!(
                "{name} está en uso: cerrá el cliente para reemplazarlo."
            ))
        } else {
            e.into()
        }
    };
    // Copied beside it under a name of its own first: a copy that fails halfway never
    // replaces a good jar, and two imports never share a staging file.
    let part = dir.join(format!(".{name}.{}.part", uuid::Uuid::new_v4().simple()));
    if let Err(e) = std::fs::copy(src, &part) {
        let _ = std::fs::remove_file(&part);
        return Err(e.into());
    }
    // Its disabled copy steps aside first: when that or the swap fails, all is as before.
    let twin = dir.join(format!("{name}{DISABLED}"));
    let aside = part.with_extension("old");
    let has_twin = twin.exists();
    let ready = if has_twin {
        std::fs::rename(&twin, &aside)
    } else {
        Ok(())
    };
    if let Err(e) = ready.and_then(|()| std::fs::rename(&part, dir.join(&name))) {
        if has_twin {
            let _ = std::fs::rename(&aside, &twin);
        }
        let _ = std::fs::remove_file(&part);
        return Err(in_use(e));
    }
    if has_twin {
        let _ = std::fs::remove_file(&aside);
    }
    Ok(name)
}

/// Holds `dir` for one change: renames and imports go one at a time, also between instances
/// that share Lunar's folder and between SnLauncher processes.
pub fn lock(app_dir: &Path, dir: &Path) -> Result<FileLock> {
    let key = dir.to_string_lossy().to_lowercase();
    let key = sha1_smol::Sha1::from(key).digest().to_string();
    FileLock::acquire(
        &lock_path(app_dir, &format!("mods-{}", &key[..16])),
        std::time::Duration::from_secs(30),
    )
}

// Fabric version predicates ("1.21.11", ">=1.21.9 <1.22", "~1.21", "1.21.x", arrays of
// them), enough to tell whether a mod is meant for a Minecraft version.

/// `1.21.11` -> [1, 21, 11]; a pre-release suffix (`-rc.1`) is ignored.
fn parse_version(s: &str) -> Option<Vec<u64>> {
    let core = s.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

fn cmp(a: &[u64], b: &[u64]) -> Ordering {
    let n = a.len().max(b.len());
    (0..n)
        .map(|i| {
            a.get(i)
                .copied()
                .unwrap_or(0)
                .cmp(&b.get(i).copied().unwrap_or(0))
        })
        .find(|o| *o != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

/// One term (`>=1.21.9`, `1.21.x`, `~1.21`): `None` when it cannot be read (counts as a match,
/// never a false warning).
fn term(t: &str, v: &[u64]) -> Option<bool> {
    let t = t.trim();
    if t.is_empty() || t == "*" {
        return Some(true);
    }
    let (op, rest) = [">=", "<=", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| t.strip_prefix(op).map(|r| (*op, r)))
        .unwrap_or(("", t));
    let core = rest.split(['-', '+']).next()?;
    let parts: Vec<&str> = core.split('.').collect();
    let wild = parts.iter().position(|p| matches!(*p, "x" | "X" | "*"));
    let nums: Vec<u64> = parts[..wild.unwrap_or(parts.len())]
        .iter()
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    // Only wildcards (`*`, `~x`, `>=x`): any version.
    if nums.is_empty() {
        return Some(true);
    }
    let prefix_eq = |n: &[u64]| v.len() >= n.len() && v[..n.len()] == *n;
    Some(match (op, wild) {
        ("" | "=", Some(_)) => prefix_eq(&nums),
        ("" | "=", None) => cmp(v, &nums) == Ordering::Equal,
        (">=", _) => cmp(v, &nums) != Ordering::Less,
        ("<=", _) => cmp(v, &nums) != Ordering::Greater,
        (">", _) => cmp(v, &nums) == Ordering::Greater,
        ("<", _) => cmp(v, &nums) == Ordering::Less,
        ("~", _) => {
            // ~1.21.11: same major.minor, at least that patch.
            let keep = nums.len().clamp(1, 2);
            cmp(v, &nums) != Ordering::Less && prefix_eq(&nums[..keep])
        }
        ("^", _) => cmp(v, &nums) != Ordering::Less && prefix_eq(&nums[..1.min(nums.len())]),
        _ => return None,
    })
}

/// A predicate string: every space-separated term must match; `||` separates alternatives.
fn predicate(p: &str, v: &[u64]) -> bool {
    p.split("||")
        .any(|alt| alt.split_whitespace().all(|t| term(t, v).unwrap_or(true)))
}

/// `depends.minecraft`: a string or an array of strings (any may match).
fn predicate_any(value: &serde_json::Value, v: &[u64]) -> bool {
    match value {
        serde_json::Value::String(s) => predicate(s, v),
        serde_json::Value::Array(a) => {
            a.is_empty() || a.iter().any(|x| x.as_str().is_none_or(|s| predicate(s, v)))
        }
        _ => true,
    }
}

fn predicate_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str())
            .collect::<Vec<_>>()
            .join(" o "),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_are_found_by_their_jar_name_on_or_off() {
        let m = |file: &str, id: &str| ModView {
            file: file.into(),
            enabled: !file.ends_with(".disabled"),
            id: Some(id.into()),
            name: Some(id.to_uppercase()),
            version: None,
            description: None,
            size: 0,
            warnings: Vec::new(),
        };
        let list = [
            m("example-1.0.jar.disabled", "example"),
            m("Other.jar", "other"),
        ];
        for w in [
            "example-1.0.jar",
            "EXAMPLE-1.0.JAR",
            "example-1.0",
            "example-1.0.jar.disabled",
            "example",
        ] {
            assert_eq!(find(&list, w).unwrap(), "example-1.0.jar.disabled", "{w}");
        }
        assert_eq!(find(&list, "other.jar").unwrap(), "Other.jar");
        assert!(find(&list, "missing").is_err());
    }
    use std::io::Write;

    #[test]
    fn changes_to_one_folder_wait_for_each_other() {
        let app = tempfile::tempdir().unwrap();
        let dir = app.path().join("Mods");
        let held = lock(app.path(), &dir).unwrap();
        let (root, same) = (app.path().to_path_buf(), app.path().join("mods"));
        let waiting = std::thread::spawn(move || lock(&root, &same).is_ok());
        lock(app.path(), &app.path().join("other")).expect("another folder is free");
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert!(!waiting.is_finished(), "same folder, whatever its case");
        drop(held);
        assert!(waiting.join().unwrap());
    }

    fn jar(dir: &Path, file: &str, meta: Option<&str>) {
        let f = std::fs::File::create(dir.join(file)).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        if let Some(m) = meta {
            z.start_file("fabric.mod.json", opts).unwrap();
            z.write_all(m.as_bytes()).unwrap();
        }
        z.start_file("a.class", opts).unwrap();
        z.write_all(b"x").unwrap();
        z.finish().unwrap();
    }

    #[test]
    fn with_fabric_api_installed_only_its_real_modules_count() {
        let d = tempfile::tempdir().unwrap();
        jar(
            d.path(),
            "perm.jar",
            Some(
                r#"{"id":"perm","depends":{"fabric-permissions-api-v0":"*","fabric-lifecycle-events-v1":"*"}}"#,
            ),
        );
        // Before Lunar downloads Fabric API its module names are assumed.
        let w = |dir: &Path| {
            list(dir, "1.21.11")
                .unwrap()
                .into_iter()
                .find(|m| m.file == "perm.jar")
                .unwrap()
                .warnings
        };
        assert!(w(d.path()).is_empty());
        // With it, a third-party library named like a module is missing; its real modules are not.
        jar(
            d.path(),
            "fabric-api.jar",
            Some(r#"{"id":"fabric-api","provides":["fabric-lifecycle-events-v1"]}"#),
        );
        assert_eq!(w(d.path()), ["Le falta: fabric-permissions-api-v0."]);
        // A folder that cannot be read is an error, a missing one is empty.
        assert!(list(&d.path().join("perm.jar"), "1.21.11").is_err());
        assert!(list(&d.path().join("nope"), "1.21.11").unwrap().is_empty());
    }

    #[test]
    fn predicates_follow_fabric() {
        let v = parse_version("1.21.11").unwrap();
        for (p, ok) in [
            ("1.21.11", true),
            ("1.21.10", false),
            (">=1.21.9 <1.22", true),
            (">=1.21.9- <1.22-", true),
            ("~1.21.10", true),
            ("~1.21.12", false),
            ("~1.20", false),
            ("1.21.x", true),
            ("1.20.x", false),
            ("*", true),
            ("^1.20.0", true),
            (">1.21.11", false),
            ("1.20.1 || 1.21.11", true),
            ("~*", true),
            ("~x", true),
            ("^X", true),
            (">=*", true),
        ] {
            assert_eq!(predicate(p, &v), ok, "{p}");
        }
        let arr = serde_json::json!(["1.20.1", "1.21.x"]);
        assert!(predicate_any(&arr, &v));
        assert_eq!(predicate_text(&arr), "1.20.1 o 1.21.x");
        assert!(predicate(
            "1.21.11-rc.1",
            &parse_version("1.21.11").unwrap()
        ));
        assert!(predicate("nonsense!!", &v), "unreadable terms never warn");
    }

    #[test]
    fn a_jar_that_cannot_take_its_place_changes_nothing() {
        use std::os::windows::fs::OpenOptionsExt;
        let (d, src) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let new = src.path().join("a.jar");
        std::fs::write(&new, "new").unwrap();
        let names = || {
            let mut v: Vec<String> = std::fs::read_dir(d.path())
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let both = ["a.jar", "a.jar.disabled"];
        for f in both {
            std::fs::write(d.path().join(f), "old").unwrap();
        }
        for held in both {
            // Open with no sharing, as a program that uses it does.
            let open = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(d.path().join(held))
                .unwrap();
            let r = add(d.path(), std::slice::from_ref(&new)).unwrap();
            assert_eq!((r.added.len(), r.failed.len()), (0, 1), "{held}");
            drop(open);
            assert_eq!(names(), both, "{held}");
            assert_eq!(std::fs::read(d.path().join("a.jar")).unwrap(), b"old");
        }
        let r = add(d.path(), &[new]).unwrap();
        assert_eq!(r.added, ["a.jar"]);
        assert_eq!(names(), ["a.jar"]);
        assert_eq!(std::fs::read(d.path().join("a.jar")).unwrap(), b"new");
    }

    #[test]
    fn mods_are_listed_switched_and_warned_about() {
        let d = tempfile::tempdir().unwrap();
        let dir = version_dir(d.path(), "1.21.11");
        std::fs::create_dir_all(&dir).unwrap();
        jar(
            &dir,
            "sodium.jar",
            Some(
                r#"{"id":"sodium","name":"Sodium","version":"0.6","depends":{"minecraft":"~1.21.11","fabricloader":">=0.16","fabric-api":"*"}}"#,
            ),
        );
        jar(
            &dir,
            "old.jar",
            Some(r#"{"id":"old","name":"Old Mod","depends":{"minecraft":"1.20.1"}}"#),
        );
        jar(
            &dir,
            "needs.jar",
            Some(
                r#"{"id":"needs","name":"Needs","depends":{"cloth-config":"*","bundled":"*"},"jars":[{"file":"META-INF/jars/inner.jar"}]}"#,
            ),
        );
        jar(
            &dir,
            "sodium-copy.jar",
            Some(r#"{"id":"sodium","name":"Sodium"}"#),
        );
        jar(&dir, "plain.jar", None);
        std::fs::write(dir.join("notes.txt"), "x").unwrap();

        let list = list(&dir, "1.21.11").unwrap();
        let get = |f: &str| list.iter().find(|m| m.file == f).unwrap().clone();
        assert_eq!(list.len(), 5, "only jars");
        assert_eq!(get("old.jar").warnings, ["Es para Minecraft 1.20.1."]);
        assert!(get("sodium.jar").warnings[0].starts_with("Repetido: sodium-copy.jar"));
        assert_eq!(
            get("needs.jar").warnings,
            ["Le falta: bundled, cloth-config."]
        );
        assert!(builtin("fabric-lifecycle-events-v1") && builtin("fabric-api"));
        assert!(!builtin("fabric-language-kotlin"));
        assert_eq!(
            get("plain.jar").warnings,
            ["No es un mod de Fabric: no se va a cargar."]
        );
        assert_eq!(get("sodium.jar").version.as_deref(), Some("0.6"));

        // Off and on again; a disabled copy no longer counts as a duplicate.
        assert_eq!(
            set_enabled(&dir, "sodium-copy.jar", false).unwrap(),
            "sodium-copy.jar.disabled"
        );
        let after = super::list(&dir, "1.21.11").unwrap();
        let s = after.iter().find(|m| m.file == "sodium.jar").unwrap();
        assert!(s.warnings.is_empty(), "{:?}", s.warnings);
        assert!(
            !after
                .iter()
                .find(|m| m.file == "sodium-copy.jar.disabled")
                .unwrap()
                .enabled
        );
        assert_eq!(
            set_enabled(&dir, "sodium-copy.jar.disabled", true).unwrap(),
            "sodium-copy.jar"
        );
        assert!(set_enabled(&dir, "../x.jar", true).is_err());
        assert!(set_enabled(&dir, "missing.jar", true).is_err());

        // Adding: jars only, same name replaces (and drops a disabled twin).
        let src = tempfile::tempdir().unwrap();
        jar(
            src.path(),
            "old.jar",
            Some(r#"{"id":"old","name":"Old Mod","depends":{"minecraft":"1.21.x"}}"#),
        );
        std::fs::write(src.path().join("readme.md"), "x").unwrap();
        set_enabled(&dir, "old.jar", false).unwrap();
        // One that is no mod and one that is not there: the good one goes in all the same.
        let batch = ["readme.md", "old.jar", "nope.jar"].map(|f| src.path().join(f));
        let done = add(&dir, &batch).unwrap();
        assert_eq!(done.added, ["old.jar"]);
        let failed: Vec<&str> = done.failed.iter().map(|f| f.file.as_str()).collect();
        assert_eq!(failed, ["readme.md", "nope.jar"]);
        let now = super::list(&dir, "1.21.11").unwrap();
        let old = now.iter().find(|m| m.id.as_deref() == Some("old")).unwrap();
        assert!(old.enabled && old.warnings.is_empty());
        assert!(!dir.join("old.jar.disabled").exists());

        // An upper-case extension is written as .jar and can be switched like any other.
        jar(
            src.path(),
            "Loud.JAR",
            Some(r#"{"id":"loud","name":"Loud"}"#),
        );
        assert_eq!(
            add(&dir, &[src.path().join("Loud.JAR")]).unwrap().added,
            ["Loud.jar"]
        );
        assert_eq!(
            set_enabled(&dir, "Loud.jar", false).unwrap(),
            "Loud.jar.disabled"
        );
        assert!(
            super::list(&dir, "1.21.11")
                .unwrap()
                .iter()
                .any(|m| m.file == "Loud.jar.disabled")
        );
        assert!(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".part"))
        );
    }
}
