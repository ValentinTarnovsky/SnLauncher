//! Multi-open presets ("Test Gens": 2 x 1.21.11 + 1 x 1.8.9), saved as `presets/<id>.json`.
//!
//! Each slot of a preset runs in an instance of its own, made and kept in step by `materialize`:
//! id `<preset>__<key>` (a slug never has `__`, so it never meets a user's instance), its own
//! folder, account, RAM and server. A slot keeps its key across edits, so removing another
//! slot never hands its folder (options, servers, mods) to a different client.

use crate::download::write_atomic;
use crate::error::{Error, Result};
use crate::instances::{self, Instance};
use crate::lunar::versions;
use crate::paths::check_id;
use serde::{Deserialize, Serialize};
use snl_protocol::{PresetDraft, PresetSlot, PresetView};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub const MAX_SLOTS: usize = 12;
/// Preset names leave room for the client number: "<name> 12" fits an instance name (40).
pub const MAX_NAME: usize = 37;

/// Creating, editing, deleting and preparing a preset go one at a time (the UI and `snl` both
/// reach this process), so a run never revives a preset deleted a moment before.
static LOCK: Mutex<()> = Mutex::new(());

pub fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    pub uid: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub server: Option<String>,
    pub slots: Vec<PresetSlot>,
    /// The key the next new slot gets; keys are never reused.
    #[serde(default)]
    pub next_key: u32,
    #[serde(default)]
    pub created_at: u64,
}

impl Preset {
    /// The instance that runs the slot with `key`.
    pub fn instance_id(&self, key: u32) -> String {
        format!("{}__{key}", self.id)
    }

    /// The slots' instances, in slot order.
    pub fn instance_ids(&self) -> Vec<String> {
        self.slots.iter().map(|s| self.instance_id(s.key)).collect()
    }

    pub fn view(&self) -> PresetView {
        PresetView {
            uid: self.uid.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            server: self.server.clone(),
            slots: self.slots.clone(),
            instance_ids: self.instance_ids(),
        }
    }

    /// Gives every slot of `slots` a key: one this preset already had stays with its slot
    /// (once), anything else gets a new one.
    fn assign_keys(&mut self, mut slots: Vec<PresetSlot>) {
        let known: Vec<u32> = self.slots.iter().map(|s| s.key).collect();
        let mut used = Vec::new();
        for s in &mut slots {
            if s.key == 0 || !known.contains(&s.key) || used.contains(&s.key) {
                s.key = self.next_key.max(1);
                self.next_key = s.key + 1;
            }
            used.push(s.key);
        }
        self.slots = slots;
    }
}

fn root(app_dir: &Path) -> PathBuf {
    app_dir.join("presets")
}

fn file_of(app_dir: &Path, id: &str) -> Result<PathBuf> {
    Ok(root(app_dir).join(format!("{}.json", check_id(id)?)))
}

pub fn save(app_dir: &Path, p: &Preset) -> Result<()> {
    write_atomic(
        &file_of(app_dir, &p.id)?,
        serde_json::to_string_pretty(p)?.as_bytes(),
    )
}

pub fn list(app_dir: &Path) -> Vec<Preset> {
    let Ok(entries) = std::fs::read_dir(root(app_dir)) else {
        return Vec::new();
    };
    let mut out: Vec<Preset> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.strip_suffix(".json")?.to_string();
            get(app_dir, &name).ok()
        })
        .collect();
    out.sort_by(|a, b| (a.created_at, &a.name).cmp(&(b.created_at, &b.name)));
    out
}

pub fn get(app_dir: &Path, id: &str) -> Result<Preset> {
    let text = std::fs::read_to_string(file_of(app_dir, id)?)
        .map_err(|_| Error::Invalid(format!("No existe el preset {id}.")))?;
    let p: Preset = serde_json::from_str(&text)?;
    if p.id != id {
        return Err(Error::Invalid(format!("No existe el preset {id}.")));
    }
    Ok(p)
}

/// The preset `wanted`, by id or by name (case-insensitive); a name shared by several is
/// rejected.
pub fn find(app_dir: &Path, wanted: &str) -> Result<Preset> {
    let wanted = wanted.trim().to_lowercase();
    let all = list(app_dir);
    if let Some(p) = all.iter().find(|p| p.id == wanted) {
        return Ok(p.clone());
    }
    let named: Vec<&Preset> = all
        .iter()
        .filter(|p| p.name.to_lowercase() == wanted)
        .collect();
    let ids = |l: &[&Preset]| {
        l.iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(Error::Invalid(format!(
            "No existe el preset {wanted}. Presets: {}.",
            ids(&all.iter().collect::<Vec<_>>())
        ))),
        many => Err(Error::Invalid(format!(
            "Hay varios presets llamados {wanted}: usá su id ({}).",
            ids(many)
        ))),
    }
}

pub fn validate(d: &PresetDraft, total_ram_mb: u64) -> Result<()> {
    let name = d.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(Error::Invalid(format!(
            "El nombre del preset tiene que tener entre 1 y {MAX_NAME} caracteres."
        )));
    }
    if d.slots.is_empty() || d.slots.len() > MAX_SLOTS {
        return Err(Error::Invalid(format!(
            "Un preset abre entre 1 y {MAX_SLOTS} clientes."
        )));
    }
    if let Some(s) = d.server.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && !instances::valid_server(s)
    {
        return Err(Error::Invalid(format!(
            "{s} no es un server válido: usá host o host:puerto."
        )));
    }
    let total: u64 = d.slots.iter().map(|s| u64::from(s.ram_mb)).sum();
    if total > total_ram_mb.max(1) {
        return Err(Error::Invalid(format!(
            "Entre todos piden {total} MB y la PC tiene {total_ram_mb} MB."
        )));
    }
    for s in &d.slots {
        if versions::loader(&s.version).is_none() {
            return Err(Error::UnknownVersion(s.version.clone()));
        }
        // Same rules as one instance with its own folder.
        instances::validate(&slot_draft("x", s, None), total_ram_mb)?;
    }
    Ok(())
}

fn slot_draft(name: &str, s: &PresetSlot, server: Option<&String>) -> snl_protocol::InstanceDraft {
    snl_protocol::InstanceDraft {
        name: name.into(),
        version: s.version.clone(),
        ram_mb: s.ram_mb,
        isolated: true,
        account: s.account.clone(),
        width: instances::DEFAULT_WIDTH,
        height: instances::DEFAULT_HEIGHT,
        server: server.cloned(),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn clean(d: &PresetDraft) -> (String, Option<String>) {
    (
        d.name.trim().to_string(),
        d.server
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    )
}

/// Call with `lock()` held.
pub fn create(app_dir: &Path, d: &PresetDraft, total_ram_mb: u64) -> Result<Preset> {
    validate(d, total_ram_mb)?;
    std::fs::create_dir_all(root(app_dir))?;
    let base = instances::slug(&d.name);
    let (name, server) = clean(d);
    // The file is created exclusively, so two creations never share an id.
    for n in 1..1000 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let mut p = Preset {
            uid: uuid::Uuid::new_v4().simple().to_string(),
            id: id.clone(),
            name: name.clone(),
            server: server.clone(),
            slots: Vec::new(),
            next_key: 1,
            created_at: now(),
        };
        p.assign_keys(d.slots.clone());
        let file = file_of(app_dir, &id)?;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
        {
            Ok(_) => {
                if let Err(e) = save(app_dir, &p) {
                    let _ = std::fs::remove_file(&file);
                    return Err(e);
                }
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(Error::Invalid(
        "No queda un nombre libre para el preset.".into(),
    ))
}

fn get_same(app_dir: &Path, id: &str, uid: &str) -> Result<Preset> {
    let p = get(app_dir, id)?;
    if p.uid != uid {
        return Err(Error::Invalid(
            "Este preset cambió o se borró desde otra ventana. Cerrá el editor y volvé a abrirlo."
                .into(),
        ));
    }
    Ok(p)
}

/// Removes a preset file whose clients could not be made (a failed creation).
pub fn discard(app_dir: &Path, id: &str) -> Result<()> {
    std::fs::remove_file(file_of(app_dir, id)?)?;
    Ok(())
}

/// The preset as it is and as `d` would leave it, without writing anything. Slots keep their
/// key (and so their folder) when the draft carries it.
pub fn plan_update(
    app_dir: &Path,
    id: &str,
    uid: &str,
    d: &PresetDraft,
    total_ram_mb: u64,
) -> Result<(Preset, Preset)> {
    validate(d, total_ram_mb)?;
    let old = get_same(app_dir, id, uid)?;
    let mut p = old.clone();
    let (name, server) = clean(d);
    p.name = name;
    p.server = server;
    p.assign_keys(d.slots.clone());
    Ok((old, p))
}

/// Call with `lock()` held. Writes the edit at once (tests and simple callers).
pub fn update(
    app_dir: &Path,
    id: &str,
    uid: &str,
    d: &PresetDraft,
    total_ram_mb: u64,
) -> Result<Preset> {
    let (_, p) = plan_update(app_dir, id, uid, d, total_ram_mb)?;
    save(app_dir, &p)?;
    Ok(p)
}

/// Call with `lock()` held. Deletes the preset and all its clients' instances through
/// `remove_all`, which deletes them all or none (it refuses while any of them is open).
pub fn delete(
    app_dir: &Path,
    id: &str,
    uid: &str,
    remove_all: impl FnOnce(&[Instance]) -> Result<()>,
) -> Result<()> {
    let p = get_same(app_dir, id, uid)?;
    let list = managed(app_dir, &p.id);
    // A client folder whose settings cannot be read right now would be skipped and left
    // behind with no preset: refuse instead.
    let prefix = format!("{}__", p.id);
    if let Ok(entries) = std::fs::read_dir(app_dir.join("instances")) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with(&prefix) && !list.iter().any(|i| i.id == name) {
                return Err(Error::Invalid(format!(
                    "No pude leer la carpeta del cliente {name}: probá de nuevo en un rato."
                )));
            }
        }
    }
    remove_all(&list)?;
    std::fs::remove_file(file_of(app_dir, id)?)?;
    Ok(())
}

/// The instances a preset manages (also ones left from slots it no longer has).
pub fn managed(app_dir: &Path, preset_id: &str) -> Vec<Instance> {
    instances::list(app_dir)
        .into_iter()
        .filter(|i| i.preset.as_deref() == Some(preset_id))
        .collect()
}

/// Call with `lock()` held. Makes one instance per slot (created or updated) and returns
/// their ids in slot order. All or nothing: when one fails, the ones already written go back
/// to what they were.
pub fn sync_slots(app_dir: &Path, p: &Preset, total_ram_mb: u64) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    let mut done: Vec<(String, Option<Instance>)> = Vec::new();
    for (i, slot) in p.slots.iter().enumerate() {
        let id = p.instance_id(slot.key);
        let draft = slot_draft(&format!("{} {}", p.name, i + 1), slot, p.server.as_ref());
        let before = instances::get(app_dir, &id).ok();
        if let Err(e) = instances::upsert_managed(app_dir, &id, &p.id, &draft, total_ram_mb) {
            for (id, before) in done.into_iter().rev() {
                let _ = match before {
                    Some(inst) => instances::restore(app_dir, &inst),
                    None => instances::remove_fresh(app_dir, &id),
                };
            }
            return Err(e);
        }
        done.push((id.clone(), before));
        ids.push(id);
    }
    Ok(ids)
}

/// Call with `lock()` held. Deletes, through `remove`, the instances of slots the preset no
/// longer has; an open one stays until it is closed (a later save or run removes it).
pub fn remove_extras(app_dir: &Path, p: &Preset, remove: impl Fn(&Instance) -> Result<()>) {
    let ids = p.instance_ids();
    for extra in managed(app_dir, &p.id) {
        if !ids.contains(&extra.id) {
            let _ = remove(&extra);
        }
    }
}

/// Call with `lock()` held. `sync_slots`, then `remove_extras`.
pub fn materialize(
    app_dir: &Path,
    p: &Preset,
    total_ram_mb: u64,
    remove: impl Fn(&Instance) -> Result<()>,
) -> Result<Vec<String>> {
    let ids = sync_slots(app_dir, p, total_ram_mb)?;
    remove_extras(app_dir, p, remove);
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(v: &str, acc: Option<&str>) -> PresetSlot {
        PresetSlot {
            key: 0,
            version: v.into(),
            account: acc.map(str::to_string),
            ram_mb: 2048,
        }
    }

    fn draft(name: &str, slots: Vec<PresetSlot>) -> PresetDraft {
        PresetDraft {
            name: name.into(),
            server: Some(" play.example.net:25565 ".into()),
            slots,
        }
    }

    #[test]
    fn presets_materialize_one_isolated_instance_per_slot() {
        let d = tempfile::tempdir().unwrap();
        let p = create(
            d.path(),
            &draft(
                "Test Gens",
                vec![
                    slot("1.21.11", Some("Alpha_1")),
                    slot("1.21.11", Some("Beta_2")),
                    slot("1.8.9", None),
                ],
            ),
            32768,
        )
        .unwrap();
        assert_eq!(p.id, "test-gens");
        assert_eq!(p.server.as_deref(), Some("play.example.net:25565"));
        let removed = std::cell::RefCell::new(Vec::new());
        let rm = |inst: &Instance| {
            removed.borrow_mut().push(inst.id.clone());
            std::fs::remove_dir_all(d.path().join("instances").join(&inst.id))?;
            Ok(())
        };
        let ids = materialize(d.path(), &p, 32768, rm).unwrap();
        assert_eq!(ids, ["test-gens__1", "test-gens__2", "test-gens__3"]);
        let i2 = instances::get(d.path(), "test-gens__2").unwrap();
        assert_eq!(i2.name, "Test Gens 2");
        assert!(i2.isolated);
        assert_eq!(i2.account.as_deref(), Some("Beta_2"));
        assert_eq!(i2.preset.as_deref(), Some("test-gens"));
        assert_eq!(i2.server.as_deref(), Some("play.example.net:25565"));
        let uid2 = i2.uid.clone();

        // The first slot goes: the second keeps its folder (key 2) and becomes client 1.
        let mut kept = p.slots[1..].to_vec();
        kept[0].version = "1.21.4".into();
        kept.push(slot("1.21.11", None));
        let p = update(d.path(), &p.id, &p.uid, &draft("Test Gens", kept), 32768).unwrap();
        assert_eq!(
            p.slots.iter().map(|s| s.key).collect::<Vec<_>>(),
            [2, 3, 4],
            "a new slot never reuses a key"
        );
        let ids = materialize(d.path(), &p, 32768, rm).unwrap();
        assert_eq!(ids, ["test-gens__2", "test-gens__3", "test-gens__4"]);
        assert_eq!(removed.borrow().as_slice(), ["test-gens__1"]);
        let i2 = instances::get(d.path(), "test-gens__2").unwrap();
        assert_eq!(i2.uid, uid2);
        assert_eq!(
            (i2.name.as_str(), i2.version.as_str()),
            ("Test Gens 1", "1.21.4")
        );
        assert_eq!(i2.account.as_deref(), Some("Beta_2"));

        // A key the preset never had, or one used twice, gets a fresh one.
        let mut forged = p.slots.clone();
        forged[0].key = 99;
        forged[2].key = forged[1].key;
        let p = update(d.path(), &p.id, &p.uid, &draft("Test Gens", forged), 32768).unwrap();
        assert_eq!(p.slots.iter().map(|s| s.key).collect::<Vec<_>>(), [5, 3, 6]);

        assert_eq!(find(d.path(), "TEST GENS").unwrap().id, "test-gens");
        assert!(
            update(
                d.path(),
                &p.id,
                "stale",
                &draft("X", vec![slot("1.21.11", None)]),
                32768
            )
            .is_err()
        );
        let all = std::cell::RefCell::new(Vec::new());
        delete(d.path(), &p.id, &p.uid, |list| {
            for i in list {
                all.borrow_mut().push(i.id.clone());
                std::fs::remove_dir_all(d.path().join("instances").join(&i.id))?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(all.borrow().len(), 3);
        assert!(list(d.path()).is_empty());
        assert!(instances::list(d.path()).is_empty());
    }

    #[test]
    fn a_failed_sync_puts_the_written_clients_back() {
        let d = tempfile::tempdir().unwrap();
        let p = create(
            d.path(),
            &draft(
                "Back",
                vec![slot("1.21.11", Some("Alpha_1")), slot("1.21.11", None)],
            ),
            32768,
        )
        .unwrap();
        sync_slots(d.path(), &p, 32768).unwrap();
        // Client 2's id belongs to a user instance now: syncing a new edit fails on it.
        let (_, mut next) = plan_update(
            d.path(),
            &p.id,
            &p.uid,
            &draft(
                "Back",
                vec![p.slots[0].clone(), p.slots[1].clone(), slot("1.8.9", None)],
            ),
            32768,
        )
        .unwrap();
        next.slots[0].account = Some("Beta_2".into());
        let blocker = instances::get(d.path(), "back__2").unwrap();
        let mut foreign = blocker.clone();
        foreign.preset = None;
        instances::restore(d.path(), &foreign).unwrap();
        assert!(sync_slots(d.path(), &next, 32768).is_err());
        assert_eq!(
            instances::get(d.path(), "back__1")
                .unwrap()
                .account
                .as_deref(),
            Some("Alpha_1"),
            "client 1 went back"
        );
        assert!(
            instances::get(d.path(), "back__3").is_err(),
            "nothing new left behind"
        );
        assert_eq!(
            get(d.path(), &p.id).unwrap(),
            p,
            "the preset file never changed"
        );
    }

    #[test]
    fn a_failed_removal_keeps_the_preset() {
        let d = tempfile::tempdir().unwrap();
        let p = create(d.path(), &draft("Keep", vec![slot("1.21.11", None)]), 16384).unwrap();
        let err = delete(d.path(), &p.id, &p.uid, |_| {
            Err(Error::Invalid("abierta".into()))
        });
        assert!(err.is_err());
        assert_eq!(list(d.path()).len(), 1);
    }

    #[test]
    fn drafts_are_checked() {
        let ok = draft("Ok", vec![slot("1.21.11", None)]);
        assert!(validate(&ok, 16384).is_ok());
        assert!(validate(&draft("Ok", vec![]), 16384).is_err());
        assert!(validate(&draft("Ok", vec![slot("1.21.11", None); 13]), 1 << 20).is_err());
        assert!(validate(&draft("Ok", vec![slot("9.9", None)]), 16384).is_err());
        assert!(
            validate(&draft("Ok", vec![slot("1.21.11", None); 9]), 16384).is_err(),
            "18 GB on 16"
        );
        assert!(
            validate(
                &draft(&"x".repeat(MAX_NAME), vec![slot("1.21.11", None)]),
                16384
            )
            .is_ok()
        );
        assert!(
            validate(
                &draft(&"x".repeat(MAX_NAME + 1), vec![slot("1.21.11", None)]),
                16384
            )
            .is_err()
        );
        let mut bad = ok.clone();
        bad.server = Some("no spaces allowed:1".into());
        assert!(validate(&bad, 16384).is_err());
    }
}
