//! Multi-open presets ("Test Gens": 2 x 1.21.11 + 1 x 1.8.9), saved as `presets/<id>.json`.
//!
//! Each slot of a preset runs in an instance of its own, made and kept in step by `materialize`:
//! id `<preset>__<n>` (a slug never has `__`, so it never meets a user's instance), its own
//! folder, account, RAM and server. The home screen shows those clients under their preset.

use crate::download::write_atomic;
use crate::error::{Error, Result};
use crate::instances::{self, Instance};
use crate::lunar::versions;
use crate::paths::check_id;
use serde::{Deserialize, Serialize};
use snl_protocol::{PresetDraft, PresetSlot, PresetView};
use std::path::{Path, PathBuf};

pub const MAX_SLOTS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    pub uid: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub server: Option<String>,
    pub slots: Vec<PresetSlot>,
    #[serde(default)]
    pub created_at: u64,
}

impl Preset {
    /// The instance that runs slot `n` (from 1).
    pub fn instance_id(&self, n: usize) -> String {
        format!("{}__{n}", self.id)
    }

    pub fn view(&self) -> PresetView {
        PresetView {
            uid: self.uid.clone(),
            id: self.id.clone(),
            name: self.name.clone(),
            server: self.server.clone(),
            slots: self.slots.clone(),
            instance_ids: (1..=self.slots.len())
                .map(|n| self.instance_id(n))
                .collect(),
        }
    }
}

fn root(app_dir: &Path) -> PathBuf {
    app_dir.join("presets")
}

fn file_of(app_dir: &Path, id: &str) -> Result<PathBuf> {
    Ok(root(app_dir).join(format!("{}.json", check_id(id)?)))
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

/// The preset `id`, by id or by name (case-insensitive); a name shared by several is rejected.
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
    match named.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(Error::Invalid(format!(
            "No existe el preset {wanted}. Presets: {}.",
            all.iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
        many => Err(Error::Invalid(format!(
            "Hay varios presets llamados {wanted}: usá su id ({}).",
            many.iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

pub fn validate(d: &PresetDraft, total_ram_mb: u64) -> Result<()> {
    let name = d.name.trim();
    if name.is_empty() || name.chars().count() > 40 || name.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "El nombre tiene que tener entre 1 y 40 caracteres.".into(),
        ));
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
            "Entre todos piden {} MB y la PC tiene {} MB.",
            total, total_ram_mb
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
        let p = Preset {
            uid: uuid::Uuid::new_v4().simple().to_string(),
            id: id.clone(),
            name: name.clone(),
            server: server.clone(),
            slots: d.slots.clone(),
            created_at: now(),
        };
        let file = file_of(app_dir, &id)?;
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file)
        {
            Ok(_) => {
                write_atomic(&file, serde_json::to_string_pretty(&p)?.as_bytes())?;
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

/// Changes apply to its clients on their next start.
pub fn update(
    app_dir: &Path,
    id: &str,
    uid: &str,
    d: &PresetDraft,
    total_ram_mb: u64,
) -> Result<Preset> {
    validate(d, total_ram_mb)?;
    let mut p = get_same(app_dir, id, uid)?;
    let (name, server) = clean(d);
    p.name = name;
    p.server = server;
    p.slots = d.slots.clone();
    write_atomic(
        &file_of(app_dir, id)?,
        serde_json::to_string_pretty(&p)?.as_bytes(),
    )?;
    Ok(p)
}

/// Deletes the preset and its clients' instances through `remove` (which refuses an open
/// one). A client still open stops the deletion before the preset itself goes.
pub fn delete(
    app_dir: &Path,
    id: &str,
    uid: &str,
    remove: impl Fn(&Instance) -> Result<()>,
) -> Result<()> {
    let p = get_same(app_dir, id, uid)?;
    for inst in managed(app_dir, &p.id) {
        remove(&inst)?;
    }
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

/// Makes the preset's instances match its slots: one per slot (created or updated), and the
/// ones of removed slots deleted through `remove` when they are not open. Returns the ids to
/// start, in slot order.
pub fn materialize(
    app_dir: &Path,
    p: &Preset,
    total_ram_mb: u64,
    remove: impl Fn(&Instance) -> Result<()>,
) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    for (i, slot) in p.slots.iter().enumerate() {
        let n = i + 1;
        let id = p.instance_id(n);
        let draft = slot_draft(&format!("{} {n}", p.name), slot, p.server.as_ref());
        instances::upsert_managed(app_dir, &id, &p.id, &draft, total_ram_mb)?;
        ids.push(id);
    }
    for extra in managed(app_dir, &p.id) {
        if !ids.contains(&extra.id) {
            // An open one stays until it is closed; the next run removes it.
            let _ = remove(&extra);
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(v: &str, acc: Option<&str>) -> PresetSlot {
        PresetSlot {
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

        // Fewer slots: the extra instance goes; the kept ones keep their identity.
        let p = update(
            d.path(),
            &p.id,
            &p.uid,
            &draft(
                "Test Gens",
                vec![slot("1.21.11", None), slot("1.21.4", None)],
            ),
            32768,
        )
        .unwrap();
        let ids = materialize(d.path(), &p, 32768, rm).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(removed.borrow().as_slice(), ["test-gens__3"]);
        let i2 = instances::get(d.path(), "test-gens__2").unwrap();
        assert_eq!(
            (i2.uid.as_str(), i2.version.as_str()),
            (uid2.as_str(), "1.21.4")
        );
        assert_eq!(i2.account, None);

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
        delete(d.path(), &p.id, &p.uid, rm).unwrap();
        assert!(list(d.path()).is_empty());
        assert!(instances::list(d.path()).is_empty());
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
        let mut bad = ok.clone();
        bad.server = Some("no spaces allowed:1".into());
        assert!(validate(&bad, 16384).is_err());
    }
}
