//! Path checks for names that come from outside: instance ids, API file names, index entries.

use crate::error::{Error, Result};
use std::path::{Component, Path, PathBuf};

/// Instance ids are single folder names: lowercase letters, digits, `-` and `_`, 1 to 64 long.
/// Lowercase only, because Windows folder names ignore case (`Main` and `main` are one folder).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

pub fn check_id(id: &str) -> Result<&str> {
    if valid_id(id) {
        Ok(id)
    } else {
        Err(Error::Invalid(format!(
            "Nombre interno de instancia inválido: {id:?}"
        )))
    }
}

/// A lowercase or uppercase hex string such as a SHA-1, used as a folder name.
pub fn check_hex(s: &str) -> Result<&str> {
    if !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(s)
    } else {
        Err(Error::Invalid(format!(
            "Identificador inválido de Lunar: {s:?}"
        )))
    }
}

/// Joins a relative path received from Lunar (`hypixel/quickplay.json`, `assets/a.png`) under
/// `base`, refusing anything that could leave it: absolute or drive paths, `..`, `.`, empty
/// parts and alternate data streams (`:`).
pub fn join_under(base: &Path, rel: &str) -> Result<PathBuf> {
    let bad = || Error::Invalid(format!("Ruta inválida recibida de Lunar: {rel:?}"));
    if rel.is_empty() || rel.contains(':') || rel.starts_with(['/', '\\']) {
        return Err(bad());
    }
    let mut out = base.to_path_buf();
    for part in rel.split(['/', '\\']) {
        let p = Path::new(part);
        match p.components().next() {
            Some(Component::Normal(_)) if p.components().count() == 1 && part.trim() == part => {
                out.push(part)
            }
            _ => return Err(bad()),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_single_safe_names() {
        assert!(valid_id("main") && valid_id("test-2_a"));
        for bad in [
            "",
            "..",
            "a/b",
            r"a\b",
            r"C:\x",
            "a b",
            "ñ",
            "Main",
            &"x".repeat(65),
        ] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn hex_only() {
        assert!(check_hex("34aae2b9af1f").is_ok());
        assert!(
            check_hex("..").is_err() && check_hex("abc/def").is_err() && check_hex("").is_err()
        );
    }

    #[test]
    fn join_under_keeps_paths_inside() {
        let base = Path::new(r"C:\L\mv");
        assert_eq!(
            join_under(base, "hypixel/quickplay.json").unwrap(),
            Path::new(r"C:\L\mv\hypixel\quickplay.json")
        );
        assert_eq!(
            join_under(base, "lunar.jar").unwrap(),
            Path::new(r"C:\L\mv\lunar.jar")
        );
        for bad in [
            "",
            "../x",
            "a/../../x",
            "/abs",
            r"\abs",
            r"C:\Windows\x",
            "C:x",
            "a//b",
            "a/./b",
            "a.jar:stream",
            " a",
        ] {
            assert!(join_under(base, bad).is_err(), "{bad:?}");
        }
    }
}
