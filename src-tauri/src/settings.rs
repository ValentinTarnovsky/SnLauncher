//! App settings in `settings.json` (Ajustes). A missing or unreadable file means defaults.

use crate::download::write_atomic;
use crate::error::{Error, Result};
pub use snl_protocol::{GuardSettings, Settings};
use std::path::Path;

const FILE: &str = "settings.json";

pub fn load(app_dir: &Path) -> Settings {
    std::fs::read_to_string(app_dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(|s| validate(s).is_ok())
        .unwrap_or_default()
}

pub fn save(app_dir: &Path, s: &Settings) -> Result<()> {
    validate(s)?;
    std::fs::create_dir_all(app_dir)?;
    write_atomic(
        &app_dir.join(FILE),
        serde_json::to_string_pretty(s)?.as_bytes(),
    )
}

pub fn validate(s: &Settings) -> Result<()> {
    let g = &s.guard;
    let bad = |m: &str| Err(Error::Invalid(m.into()));
    if !(512..=65536).contains(&g.warn_over_mb)
        || !(512..=65536).contains(&g.critical_over_mb)
        || !(1024..=65536).contains(&g.cap_over_mb)
    {
        return bad("Los márgenes de memoria tienen que estar entre 0,5 y 64 GB.");
    }
    // The cap only counts when it is on.
    if g.warn_over_mb >= g.critical_over_mb
        || (g.cap_enabled && g.critical_over_mb >= g.cap_over_mb)
    {
        return bad("El aviso tiene que ser menor que el nivel crítico, y ese menor que el tope.");
    }
    if !(50..=99).contains(&g.system_warn_pct)
        || !(50..=99).contains(&g.system_critical_pct)
        || g.system_warn_pct >= g.system_critical_pct
    {
        return bad("Los porcentajes de la PC van de 50 a 99, y el aviso por debajo del crítico.");
    }
    if g.reminder_hours > 24 * 30 {
        return bad("El recordatorio va de 0 (apagado) a 720 horas.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_and_bad_values_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load(d.path()), Settings::default());
        let mut s = Settings::default();
        s.guard.warn_over_mb = 2048;
        save(d.path(), &s).unwrap();
        assert_eq!(load(d.path()), s);

        let mut bad = Settings::default();
        bad.guard.critical_over_mb = bad.guard.warn_over_mb;
        assert!(save(d.path(), &bad).is_err());
        let mut bad = Settings::default();
        bad.guard.system_warn_pct = 95;
        assert!(save(d.path(), &bad).is_err());
        // Past the cap only counts while the cap is on.
        let mut off = Settings::default();
        off.guard.critical_over_mb = off.guard.cap_over_mb + 1024;
        assert!(save(d.path(), &off).is_err());
        off.guard.cap_enabled = false;
        save(d.path(), &off).unwrap();

        // A file with an older shape keeps its values and fills the rest.
        std::fs::write(d.path().join(FILE), r#"{"close_to_tray": false}"#).unwrap();
        let s = load(d.path());
        assert!(!s.close_to_tray);
        assert_eq!(s.guard, GuardSettings::default());
    }
}
