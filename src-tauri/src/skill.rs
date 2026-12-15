//! The agent skill stub: a `SKILL.md` that tells Claude Code and Codex to drive SnLauncher with
//! `snl` (installed from Ajustes on request). It only points at `snl help --agent`, so the
//! guide always matches the installed app.

use crate::download::write_atomic;
use crate::error::{Error, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

const DIR: &str = "snlauncher";
const FILE: &str = "SKILL.md";
/// First body line: marks the folder as SnLauncher's, with the app version that wrote it.
const MARKER: &str = "<!-- managed-by: snlauncher v";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    Claude,
    Codex,
}

impl Target {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "claude" => Ok(Self::Claude),
            "codex" => Ok(Self::Codex),
            _ => Err(Error::Invalid(format!("Agente desconocido: {s}."))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Missing,
    Installed,
    /// Written by another SnLauncher version: installing again refreshes it.
    Outdated,
    /// A `snlauncher` skill SnLauncher did not write: never touched.
    Foreign,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub target: Target,
    pub state: State,
    /// Whether the agent itself looks installed (its config folder exists).
    pub agent_found: bool,
}

/// `<CLAUDE_CONFIG_DIR or ~/.claude>/skills`, `<CODEX_HOME or ~/.codex>/skills`.
fn home_of(target: Target) -> Option<PathBuf> {
    let (var, dot) = match target {
        Target::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
        Target::Codex => ("CODEX_HOME", ".codex"),
    };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(dot)))
}

pub fn stub(version: &str) -> String {
    format!(
        "---\n\
name: snlauncher\n\
description: Drive SnLauncher, the launcher of Lunar Client's Minecraft, with the snl CLI. Use when the user asks to open, close, restart or watch Minecraft clients or instances, run a multi-open preset, join a server on start, check how much RAM a client or the PC uses, or read a client's log (\"abri minecraft\", \"abri el preset test gens\", \"cerra los clientes\", \"reinicia el minecraft\", \"cuanta ram usa minecraft\", \"mira el log del cliente\").\n\
---\n\
{MARKER}{version} -->\n\
# SnLauncher CLI\n\
Before any other command run `snl help --agent` and follow that guide; it matches the installed app.\n\
If `snl` is not found, SnLauncher is not installed: say so and stop.\n"
    )
}

fn file_of(home: &Path) -> PathBuf {
    home.join("skills").join(DIR).join(FILE)
}

fn state_in(home: &Path, version: &str) -> State {
    let dir = home.join("skills").join(DIR);
    if !dir.exists() {
        return State::Missing;
    }
    let text = std::fs::read_to_string(file_of(home)).unwrap_or_default();
    match text
        .lines()
        .find_map(|l| l.strip_prefix(MARKER)?.strip_suffix(" -->"))
    {
        Some(v) if v == version => State::Installed,
        Some(_) => State::Outdated,
        None => State::Foreign,
    }
}

fn install_in(home: &Path, version: &str) -> Result<State> {
    if state_in(home, version) == State::Foreign {
        return Err(Error::Invalid(
            "Ya hay una skill snlauncher que no escribió SnLauncher: no la toco.".into(),
        ));
    }
    let file = file_of(home);
    std::fs::create_dir_all(file.parent().expect("skill folder"))?;
    write_atomic(&file, stub(version).as_bytes())?;
    Ok(State::Installed)
}

/// Removes the stub folder, only when it is SnLauncher's and holds nothing else.
fn remove_in(home: &Path, version: &str) -> Result<State> {
    match state_in(home, version) {
        State::Missing => Ok(State::Missing),
        State::Foreign => Err(Error::Invalid(
            "La skill snlauncher que hay no la escribió SnLauncher: no la toco.".into(),
        )),
        State::Installed | State::Outdated => {
            std::fs::remove_file(file_of(home))?;
            // Fails (and leaves it) if someone added files of their own.
            let _ = std::fs::remove_dir(home.join("skills").join(DIR));
            Ok(State::Missing)
        }
    }
}

pub fn status(version: &str) -> Vec<Status> {
    [Target::Claude, Target::Codex]
        .into_iter()
        .map(|target| match home_of(target) {
            Some(home) => Status {
                target,
                state: state_in(&home, version),
                agent_found: home.is_dir(),
            },
            None => Status {
                target,
                state: State::Missing,
                agent_found: false,
            },
        })
        .collect()
}

/// Rewrites the stubs an earlier version installed, so they always match this one.
pub fn refresh(version: &str) {
    for s in status(version) {
        if s.state == State::Outdated {
            let _ = set(s.target, true, version);
        }
    }
}

pub fn set(target: Target, on: bool, version: &str) -> Result<State> {
    let home = home_of(target)
        .ok_or_else(|| Error::Invalid("No encontré la carpeta de tu usuario.".into()))?;
    if on {
        install_in(&home, version)
    } else {
        remove_in(&home, version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stub_is_installed_refreshed_and_removed_only_when_ours() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        assert_eq!(state_in(home, "1.0.0"), State::Missing);
        assert_eq!(install_in(home, "0.9.0").unwrap(), State::Installed);
        assert_eq!(state_in(home, "1.0.0"), State::Outdated);
        install_in(home, "1.0.0").unwrap();
        assert_eq!(state_in(home, "1.0.0"), State::Installed);
        let text = std::fs::read_to_string(file_of(home)).unwrap();
        assert!(text.starts_with("---\nname: snlauncher\ndescription: "));
        assert!(text.contains("snl help --agent"));
        assert_eq!(remove_in(home, "1.0.0").unwrap(), State::Missing);
        assert!(!home.join("skills").join(DIR).exists());

        // Someone else's skill with that name is never overwritten or removed.
        std::fs::create_dir_all(home.join("skills").join(DIR)).unwrap();
        std::fs::write(file_of(home), "---\nname: snlauncher\n---\nmine").unwrap();
        assert_eq!(state_in(home, "1.0.0"), State::Foreign);
        assert!(install_in(home, "1.0.0").is_err());
        assert!(remove_in(home, "1.0.0").is_err());
        assert_eq!(
            std::fs::read_to_string(file_of(home)).unwrap(),
            "---\nname: snlauncher\n---\nmine"
        );
    }
}
