//! Instances: a named way to start one version, saved as `instances/<id>/instance.json` in the
//! app folder. The same folder holds what the runner keeps for it (logs, mods, data).

use crate::download::write_atomic;
use crate::error::{Error, Result};
use crate::lock::{FileLock, lock_path};
use crate::lunar::versions;
use crate::paths::check_id;
use serde::{Deserialize, Serialize};
use snl_protocol::InstanceDraft;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE: &str = "instance.json";

/// The first instance, made on the very first start: Lunar's own folders and mods.
pub const DEFAULT_ID: &str = "principal";
pub const DEFAULT_NAME: &str = "Principal";
pub const DEFAULT_VERSION: &str = "1.21.11";
pub const DEFAULT_RAM_MB: u32 = 4096;
pub const DEFAULT_WIDTH: u32 = 1280;
pub const DEFAULT_HEIGHT: u32 = 720;

pub const MIN_RAM_MB: u32 = 1024;
pub const MAX_RAM_MB: u32 = 32768;

/// Creating and editing go one at a time, inside this process (`WRITE`) and across processes
/// (a lock file), and a new id is reserved by creating its folder exclusively.
static WRITE: Mutex<()> = Mutex::new(());

fn write_lock(app_dir: &Path) -> Result<(std::sync::MutexGuard<'static, ()>, FileLock)> {
    let w = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let f = FileLock::acquire(
        &lock_path(app_dir, "instances"),
        std::time::Duration::from_secs(10),
    )?;
    Ok((w, f))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    /// Random, never reused (empty in files from before it existed).
    #[serde(default)]
    pub uid: String,
    /// Goes up with every change (see `update`).
    #[serde(default)]
    pub rev: u64,
    pub id: String,
    pub name: String,
    pub version: String,
    pub ram_mb: u32,
    #[serde(default)]
    pub isolated: bool,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    /// Unix seconds; keeps the home screen in creation order.
    #[serde(default)]
    pub created_at: u64,
    /// Server to join right away.
    #[serde(default)]
    pub server: Option<String>,
    /// The preset that manages this instance, when it is one of a preset's clients.
    #[serde(default)]
    pub preset: Option<String>,
}

fn default_width() -> u32 {
    DEFAULT_WIDTH
}

fn default_height() -> u32 {
    DEFAULT_HEIGHT
}

fn root(app_dir: &Path) -> PathBuf {
    app_dir.join("instances")
}

/// `instances/<id>/instance.json`.
pub fn config_file(app_dir: &Path, id: &str) -> Result<PathBuf> {
    file_of(app_dir, id)
}

fn file_of(app_dir: &Path, id: &str) -> Result<PathBuf> {
    Ok(root(app_dir).join(check_id(id)?).join(FILE))
}

/// Every saved instance, oldest first. Folders without a readable `instance.json` are skipped.
pub fn list(app_dir: &Path) -> Vec<Instance> {
    let Ok(entries) = std::fs::read_dir(root(app_dir)) else {
        return Vec::new();
    };
    let mut out: Vec<Instance> = entries
        .flatten()
        .filter_map(|e| {
            let id = e.file_name().to_str()?.to_string();
            get(app_dir, &id).ok()
        })
        .collect();
    out.sort_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
    out
}

pub fn get(app_dir: &Path, id: &str) -> Result<Instance> {
    let file = file_of(app_dir, id)?;
    let text =
        std::fs::read_to_string(&file).map_err(|_| Error::UnknownInstance(id.to_string()))?;
    let inst: Instance = serde_json::from_str(&text)?;
    if inst.id != id {
        return Err(Error::UnknownInstance(id.to_string()));
    }
    Ok(inst)
}

/// Checks a draft before it is saved; `total_ram_mb` is the PC's physical memory.
pub fn validate(d: &InstanceDraft, total_ram_mb: u64) -> Result<()> {
    let name = d.name.trim();
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "El nombre tiene que tener entre 1 y 40 caracteres.".into(),
        ));
    }
    if versions::loader(&d.version).is_none() {
        return Err(Error::UnknownVersion(d.version.clone()));
    }
    let max = u64::from(MAX_RAM_MB).min(total_ram_mb.max(u64::from(MIN_RAM_MB)));
    if d.ram_mb < MIN_RAM_MB || u64::from(d.ram_mb) > max {
        return Err(Error::Invalid(format!(
            "La RAM tiene que estar entre {} y {} MB.",
            MIN_RAM_MB, max
        )));
    }
    if !(640..=7680).contains(&d.width) || !(360..=4320).contains(&d.height) {
        return Err(Error::Invalid(
            "El tamaño de ventana tiene que estar entre 640x360 y 7680x4320.".into(),
        ));
    }
    if let Some(server) = d.server.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && !valid_server(server)
    {
        return Err(Error::Invalid(format!(
            "{server} no es un server válido: usá host o host:puerto."
        )));
    }
    if let Some(acc) = &d.account {
        if !d.isolated {
            return Err(Error::Invalid(
                "Solo una instancia con carpeta propia puede fijar una cuenta.".into(),
            ));
        }
        if !valid_mc_name(acc) {
            return Err(Error::Invalid(format!(
                "{acc} no es un nombre de Minecraft válido."
            )));
        }
    }
    Ok(())
}

/// Minecraft account names: 3 to 16 letters, digits or underscores.
fn valid_mc_name(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Folder-safe id from a name: `Test Gens 2` -> `test-gens-2`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out: String = out.trim_end_matches('-').chars().take(40).collect();
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "instancia".into()
    } else if reserved(&out) {
        format!("{out}-instancia")
    } else {
        out
    }
}

/// Windows device names, which cannot be folder names.
fn reserved(s: &str) -> bool {
    matches!(s, "con" | "prn" | "aux" | "nul")
        || ((s.starts_with("com") || s.starts_with("lpt"))
            && s.len() == 4
            && s.as_bytes()[3].is_ascii_digit())
}

/// Reserves `base`, or `base-2`, `base-3`..., by creating its folder: only one caller can
/// create a given folder, so two creations never share an id.
fn reserve_id(app_dir: &Path, base: &str) -> Result<String> {
    std::fs::create_dir_all(root(app_dir))?;
    for n in 1..10_000 {
        let id = if n == 1 {
            base.to_string()
        } else {
            format!("{base}-{n}")
        };
        match std::fs::create_dir(root(app_dir).join(&id)) {
            Ok(()) => return Ok(id),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Invalid(
        "No queda un nombre libre para la instancia.".into(),
    ))
}

fn save(app_dir: &Path, inst: &Instance) -> Result<()> {
    let file = file_of(app_dir, &inst.id)?;
    std::fs::create_dir_all(file.parent().expect("instance folder"))?;
    write_atomic(&file, serde_json::to_string_pretty(inst)?.as_bytes())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn apply(inst: &mut Instance, d: &InstanceDraft) {
    inst.name = d.name.trim().to_string();
    inst.version = d.version.clone();
    inst.ram_mb = d.ram_mb;
    inst.isolated = d.isolated;
    inst.account = if d.isolated { d.account.clone() } else { None };
    inst.width = d.width;
    inst.height = d.height;
    inst.server = d
        .server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
}

/// `host` or `host:port` with a sensible host and a port from 1 to 65535.
pub fn valid_server(s: &str) -> bool {
    let (host, port) = match s.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (s, None),
    };
    let host_ok = !host.is_empty()
        && host.len() <= 253
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0));
    host_ok && port_ok
}

pub fn create(app_dir: &Path, d: &InstanceDraft, total_ram_mb: u64) -> Result<Instance> {
    validate(d, total_ram_mb)?;
    let _w = write_lock(app_dir)?;
    let id = reserve_id(app_dir, &slug(&d.name))?;
    let mut inst = Instance {
        uid: new_uid(),
        rev: 0,
        id: id.clone(),
        name: String::new(),
        version: String::new(),
        ram_mb: 0,
        isolated: false,
        account: None,
        width: DEFAULT_WIDTH,
        height: DEFAULT_HEIGHT,
        created_at: now(),
        server: None,
        preset: None,
    };
    apply(&mut inst, d);
    if let Err(e) = save(app_dir, &inst) {
        let _ = std::fs::remove_dir(root(app_dir).join(&id));
        return Err(e);
    }
    Ok(inst)
}

/// The uid in an instance's settings file, `None` when it cannot be read.
pub fn uid_in(file: &Path) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str::<Instance>(&text).ok().map(|i| i.uid)
}

/// Gives a uid to the instances saved before uids existed, once, before anything refers to them.
/// One that cannot be saved stays as it was.
pub fn ensure_uids(app_dir: &Path) {
    if list(app_dir).iter().all(|i| !i.uid.is_empty()) {
        return;
    }
    let Ok(_w) = write_lock(app_dir) else {
        return;
    };
    for mut inst in list(app_dir) {
        if inst.uid.is_empty() {
            inst.uid = new_uid();
            let _ = save(app_dir, &inst);
        }
    }
}

fn new_uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The instance `id` as long as it is still the one with `uid`.
fn get_same(app_dir: &Path, id: &str, uid: &str) -> Result<Instance> {
    let inst = get(app_dir, id)?;
    if inst.uid != uid {
        return Err(Error::Invalid(
            "Esta instancia cambió o se borró desde otra ventana. Cerrá el editor y volvé a abrirlo."
                .into(),
        ));
    }
    Ok(inst)
}

/// Changes take effect on the next launch; a running client keeps what it started with.
/// `uid` must still match, and so must `rev`: an editor left open never overwrites a newer
/// instance, nor a change made since it read this one.
pub fn update(
    app_dir: &Path,
    id: &str,
    uid: &str,
    rev: u64,
    d: &InstanceDraft,
    total_ram_mb: u64,
) -> Result<Instance> {
    validate(d, total_ram_mb)?;
    let _w = write_lock(app_dir)?;
    let mut inst = get_same(app_dir, id, uid)?;
    refuse_managed(&inst)?;
    if inst.rev != rev {
        return Err(Error::Invalid(
            "La instancia cambió mientras la editabas. Revisá los valores y guardá de nuevo."
                .into(),
        ));
    }
    if inst.uid.is_empty() {
        inst.uid = new_uid();
    }
    inst.rev += 1;
    apply(&mut inst, d);
    save(app_dir, &inst)?;
    Ok(inst)
}

/// Deletes instance `id` if it is still the one with `uid`, through `remove` (which takes the
/// instance's claim), holding the same lock as creating and editing.
pub fn delete(
    app_dir: &Path,
    id: &str,
    uid: &str,
    remove: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let _w = write_lock(app_dir)?;
    refuse_managed(&get_same(app_dir, id, uid)?)?;
    remove()
}

/// A preset's client is changed and deleted through its preset only.
fn refuse_managed(inst: &Instance) -> Result<()> {
    match &inst.preset {
        Some(p) => Err(Error::Invalid(format!(
            "{} es un cliente del preset {p}: cambialo desde el preset.",
            inst.name
        ))),
        None => Ok(()),
    }
}

/// Deletes one of a preset's clients (when its preset drops it or is deleted).
pub fn delete_managed(
    app_dir: &Path,
    inst: &Instance,
    remove: impl FnOnce() -> Result<()>,
) -> Result<()> {
    delete_managed_all(app_dir, std::slice::from_ref(inst), remove)
}

/// Deletes several of a preset's clients at once (the preset itself is going): `remove`
/// deletes them all or none, under the same lock as creating and editing.
pub fn delete_managed_all(
    app_dir: &Path,
    list: &[Instance],
    remove: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let _w = write_lock(app_dir)?;
    for inst in list {
        let now = get_same(app_dir, &inst.id, &inst.uid)?;
        if now.preset.is_none() {
            return Err(Error::Invalid(format!("{} no es de un preset.", inst.name)));
        }
    }
    remove()
}

/// Creates or updates instance `id` as one of preset `preset`'s clients (a fixed id, so the
/// same slot keeps its folder, logs and in-game options from one run to the next).
pub fn upsert_managed(
    app_dir: &Path,
    id: &str,
    preset: &str,
    d: &InstanceDraft,
    total_ram_mb: u64,
) -> Result<Instance> {
    validate(d, total_ram_mb)?;
    let _w = write_lock(app_dir)?;
    let mut inst = match get(app_dir, id) {
        Ok(inst) if inst.preset.as_deref() == Some(preset) => inst,
        Ok(_) => {
            return Err(Error::Invalid(format!(
                "Ya existe una instancia {id} que no es de este preset."
            )));
        }
        Err(_) => Instance {
            uid: new_uid(),
            rev: 0,
            id: check_id(id)?.to_string(),
            name: String::new(),
            version: String::new(),
            ram_mb: 0,
            isolated: true,
            account: None,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            created_at: now(),
            server: None,
            preset: Some(preset.to_string()),
        },
    };
    if inst.uid.is_empty() {
        inst.uid = new_uid();
    }
    inst.rev += 1;
    apply(&mut inst, d);
    save(app_dir, &inst)?;
    Ok(inst)
}

/// Changes only the instance's RAM, under the same lock as any edit (so a concurrent editor
/// never loses its fields); refused for a preset's client.
pub fn set_ram(app_dir: &Path, id: &str, ram_mb: u32, total_ram_mb: u64) -> Result<Instance> {
    let _w = write_lock(app_dir)?;
    let mut inst = get(app_dir, id)?;
    refuse_managed(&inst)?;
    let draft = InstanceDraft {
        name: inst.name.clone(),
        version: inst.version.clone(),
        ram_mb,
        isolated: inst.isolated,
        account: inst.account.clone(),
        width: inst.width,
        height: inst.height,
        server: inst.server.clone(),
    };
    validate(&draft, total_ram_mb)?;
    inst.ram_mb = ram_mb;
    inst.rev += 1;
    save(app_dir, &inst)?;
    Ok(inst)
}

/// Writes `inst` back as it was (undoing a preset change that failed halfway).
pub fn restore(app_dir: &Path, inst: &Instance) -> Result<()> {
    let _w = write_lock(app_dir)?;
    save(app_dir, inst)
}

/// Removes an instance folder made a moment ago that holds only its settings (undoing a
/// preset change that failed halfway); anything else in it keeps it.
pub fn remove_fresh(app_dir: &Path, id: &str) -> Result<()> {
    let _w = write_lock(app_dir)?;
    let file = file_of(app_dir, id)?;
    std::fs::remove_file(&file)?;
    std::fs::remove_dir(file.parent().expect("instance folder"))?;
    Ok(())
}

/// The default RAM within what the PC allows.
fn default_ram(total_ram_mb: u64) -> u32 {
    let max = u64::from(MAX_RAM_MB).min(total_ram_mb / 512 * 512);
    u32::try_from(u64::from(DEFAULT_RAM_MB).min(max))
        .unwrap_or(DEFAULT_RAM_MB)
        .max(MIN_RAM_MB)
}

/// On the very first start (no `instances` folder yet) makes "Principal": the default
/// version in Lunar's own folders, with Lunar's mods and active account.
pub fn ensure_default(app_dir: &Path, total_ram_mb: u64) -> Result<()> {
    if root(app_dir).exists() {
        return Ok(());
    }
    let _w = write_lock(app_dir)?;
    if root(app_dir).exists() {
        return Ok(());
    }
    save(
        app_dir,
        &Instance {
            uid: new_uid(),
            rev: 0,
            id: DEFAULT_ID.into(),
            name: DEFAULT_NAME.into(),
            version: DEFAULT_VERSION.into(),
            ram_mb: default_ram(total_ram_mb),
            isolated: false,
            account: None,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            created_at: now(),
            server: None,
            preset: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str) -> InstanceDraft {
        InstanceDraft {
            name: name.into(),
            version: "1.21.11".into(),
            ram_mb: 4096,
            isolated: false,
            account: None,
            width: 1280,
            height: 720,
            server: None,
        }
    }

    #[test]
    fn slugs_are_folder_safe() {
        assert_eq!(slug("Test Gens 2"), "test-gens-2");
        assert_eq!(slug("  Ñandú PvP!! "), "nandu-pvp");
        assert_eq!(slug("../.."), "instancia");
        assert_eq!(slug("CON"), "con-instancia");
        assert_eq!(slug("com1"), "com1-instancia");
        assert_eq!(slug("console"), "console");
        assert_eq!(slug("a".repeat(60).as_str()).len(), 40);
        assert!(crate::paths::valid_id(&slug("Hola - Mundo")));
    }

    #[test]
    fn create_update_list_and_unique_ids() {
        let d = tempfile::tempdir().unwrap();
        ensure_default(d.path(), 16384).unwrap();
        ensure_default(d.path(), 16384).unwrap();
        assert_eq!(list(d.path()).len(), 1);
        assert_eq!(list(d.path())[0].id, DEFAULT_ID);

        let a = create(d.path(), &draft("Test"), 16384).unwrap();
        let b = create(d.path(), &draft("test"), 16384).unwrap();
        assert_eq!((a.id.as_str(), b.id.as_str()), ("test", "test-2"));

        let mut iso = draft("Test");
        iso.isolated = true;
        iso.account = Some("Alpha_1".into());
        iso.ram_mb = 2048;
        assert!(update(d.path(), "test", "stale", a.rev, &iso, 16384).is_err());
        let a2 = update(d.path(), "test", &a.uid, a.rev, &iso, 16384).unwrap();
        assert_eq!(a2.id, "test");
        assert_eq!(a2.account.as_deref(), Some("Alpha_1"));
        assert_eq!(get(d.path(), "test").unwrap(), a2);
        assert_eq!(list(d.path()).len(), 3);

        // An account only sticks to isolated instances.
        iso.isolated = false;
        assert!(update(d.path(), "test", &a.uid, a2.rev, &iso, 16384).is_err());
    }

    #[test]
    fn an_editor_never_undoes_a_change_it_did_not_see() {
        let d = tempfile::tempdir().unwrap();
        let seen = create(d.path(), &draft("Test"), 16384).unwrap();
        let ram = set_ram(d.path(), "test", 2048, 16384).unwrap();
        let mut late = draft("Renamed");
        assert!(update(d.path(), "test", &seen.uid, seen.rev, &late, 16384).is_err());
        assert_eq!(get(d.path(), "test").unwrap(), ram, "nothing was written");
        late.ram_mb = ram.ram_mb;
        let saved = update(d.path(), "test", &seen.uid, ram.rev, &late, 16384).unwrap();
        assert_eq!((saved.name.as_str(), saved.ram_mb), ("Renamed", 2048));
        assert!(saved.rev > ram.rev);

        // A file from before revisions counts as revision 0.
        let file = config_file(d.path(), "test").unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let old = text.replace(&format!("\"rev\": {},", saved.rev), "");
        assert_ne!(old, text);
        std::fs::write(&file, old).unwrap();
        assert!(update(d.path(), "test", &seen.uid, 0, &late, 16384).is_ok());
    }

    #[test]
    fn default_ram_fits_the_pc() {
        assert_eq!(default_ram(32768), DEFAULT_RAM_MB);
        assert_eq!(default_ram(3000), 2560);
        assert_eq!(default_ram(512), MIN_RAM_MB);
    }

    #[test]
    fn first_start_only_seeds_once() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("instances")).unwrap();
        ensure_default(d.path(), 16384).unwrap();
        assert!(
            list(d.path()).is_empty(),
            "the user deleted everything: leave it so"
        );
    }

    #[test]
    fn drafts_are_validated() {
        let ok = draft("Hola");
        assert!(validate(&ok, 16384).is_ok());
        let bad = |f: &dyn Fn(&mut InstanceDraft)| {
            let mut d = ok.clone();
            f(&mut d);
            validate(&d, 16384).is_err()
        };
        assert!(bad(&|d| d.name = "  ".into()));
        assert!(bad(&|d| d.name = "x".repeat(41)));
        assert!(bad(&|d| d.version = "1.2.3".into()));
        assert!(bad(&|d| d.ram_mb = 512));
        assert!(bad(&|d| d.ram_mb = 20000));
        assert!(bad(&|d| d.width = 100));
        assert!(bad(&|d| {
            d.isolated = true;
            d.account = Some("no spaces".into());
        }));
        let mut tiny = ok.clone();
        tiny.ram_mb = MIN_RAM_MB;
        assert!(
            validate(&tiny, 512).is_ok(),
            "tiny PCs still allow the minimum"
        );
    }

    #[test]
    fn unknown_or_tampered_ids_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        assert!(get(d.path(), "nope").is_err());
        assert!(get(d.path(), "../x").is_err());
        let inst = create(d.path(), &draft("Real"), 16384).unwrap();
        let moved = d.path().join("instances").join("other");
        std::fs::create_dir_all(&moved).unwrap();
        std::fs::copy(
            d.path().join("instances").join(&inst.id).join(FILE),
            moved.join(FILE),
        )
        .unwrap();
        assert!(get(d.path(), "other").is_err(), "id must match its folder");
    }
}
