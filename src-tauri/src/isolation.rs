//! Isolated instances: a data dir of their own (`-Dlunar.dataDir`) with a copy of Lunar's
//! settings and profile options, plus junctions to the heavy shared folders.
//!
//! Junctions are always removed as links, never walked: a recursive delete through a junction
//! would delete Lunar's real files (docs/lunar-launch.md).

use crate::error::Result;
use crate::lunar::accounts::Accounts;
use std::path::Path;

/// Lunar folders shared read-mostly by every client, linked instead of copied.
pub const SHARED: &[&str] = &[
    "offline",
    "jre",
    "textures",
    "ui",
    "shared",
    "sounds",
    "licenses",
    "cache",
    "game-cache",
    "jit",
    "mx-cache",
];

/// Profile files seeded from Lunar's profile the first time, then owned by the instance.
const PROFILE_SEED: &[&str] = &[
    "options.txt",
    "optionsLC.txt",
    "optionsof.txt",
    "servers.dat",
];

/// Makes `data` ready for a launch of a version whose profile folder is `major`:
/// junctions in place, settings copied once, `accounts.json` refreshed from Lunar's file
/// (fresher tokens win) and its active account set to `account_id` when given.
///
/// Without `account_id` the instance keeps its own active account, the one last chosen for it
/// or inside its game, on purpose: an isolated instance does not follow account changes made
/// in Lunar. Only an account Lunar no longer has falls back to Lunar's active one.
pub fn prepare(
    lunar_root: &Path,
    data: &Path,
    major: &str,
    account_id: Option<&str>,
) -> Result<()> {
    std::fs::create_dir_all(data)?;
    for name in SHARED {
        let target = lunar_root.join(name);
        let link = data.join(name);
        if target.is_dir() && std::fs::symlink_metadata(&link).is_err() {
            junction::create(&target, &link)?;
        }
    }

    let settings = data.join("settings");
    if !settings.exists() {
        // Copied into a staging folder and renamed, so a cut-short copy is never mistaken for
        // a complete one on the next launch.
        let staged = data.join(format!(
            ".settings.{}.snl-staging",
            uuid::Uuid::new_v4().simple()
        ));
        let copied = copy_dir(&lunar_root.join("settings"), &staged)
            .and_then(|()| Ok(std::fs::rename(&staged, &settings)?));
        if staged.exists() {
            let _ = std::fs::remove_dir_all(&staged);
        }
        copied?;
    }
    let ours = settings.join("game").join("accounts.json");
    let lunar_accounts = lunar_root
        .join("settings")
        .join("game")
        .join("accounts.json");
    if lunar_accounts.is_file() {
        let theirs = Accounts::read(&lunar_accounts)?;
        let mut acc = match Accounts::read(&ours) {
            Ok(a) => a,
            Err(_) => Accounts::read(&lunar_accounts)?,
        };
        acc.merge_fresher(&theirs);
        if let Some(id) = account_id {
            acc.set_active(id);
        }
        std::fs::create_dir_all(ours.parent().expect("has parent"))?;
        crate::download::write_atomic(&ours, acc.to_json().as_bytes())?;
    } else {
        // No accounts in Lunar: never start an isolated copy with credentials Lunar dropped.
        return Err(crate::error::Error::NoAccount);
    }

    let profile = data.join("profiles").join(major);
    std::fs::create_dir_all(profile.join("logs"))?;
    for f in PROFILE_SEED {
        let src = lunar_root.join("profiles").join(major).join(f);
        let dst = profile.join(f);
        if src.is_file() && !dst.exists() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Deletes an instance folder: junctions first, as links, then the rest.
pub fn remove(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    unlink_junctions(dir)?;
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn unlink_junctions(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if junction::exists(&path).unwrap_or(false) {
            junction::delete(&path)?;
            std::fs::remove_dir(&path)?;
        } else if entry.file_type()?.is_dir() {
            unlink_junctions(&path)?;
        }
    }
    Ok(())
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNTS: &str = r#"{"activeAccountLocalId":"aaaa1111","accounts":{
      "aaaa1111":{"accessToken":"a","accessTokenExpiresAt":"2030-01-01T00:00:00.000Z","minecraftProfile":{"id":"u1","name":"Alpha"}},
      "bbbb2222":{"accessToken":"b","accessTokenExpiresAt":"2030-01-01T00:00:00.000Z","minecraftProfile":{"id":"u2","name":"Beta"}}}}"#;

    fn fake_lunar() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("offline").join("multiver")).unwrap();
        std::fs::write(r.join("offline").join("multiver").join("lunar.jar"), b"jar").unwrap();
        std::fs::create_dir_all(r.join("settings").join("game")).unwrap();
        std::fs::write(
            r.join("settings").join("game").join("accounts.json"),
            ACCOUNTS,
        )
        .unwrap();
        std::fs::create_dir_all(r.join("profiles").join("1.21")).unwrap();
        std::fs::write(
            r.join("profiles").join("1.21").join("options.txt"),
            b"fov:90",
        )
        .unwrap();
        d
    }

    #[test]
    fn prepare_links_copies_and_sets_the_account() {
        let lunar = fake_lunar();
        let inst = tempfile::tempdir().unwrap();
        let data = inst.path().join("data");
        prepare(lunar.path(), &data, "1.21", Some("bbbb2222")).unwrap();

        assert!(junction::exists(data.join("offline")).unwrap());
        assert_eq!(
            std::fs::read(data.join("offline").join("multiver").join("lunar.jar")).unwrap(),
            b"jar"
        );
        let acc =
            Accounts::read(&data.join("settings").join("game").join("accounts.json")).unwrap();
        assert_eq!(acc.active_id(), Some("bbbb2222"));
        assert_eq!(
            std::fs::read(data.join("profiles").join("1.21").join("options.txt")).unwrap(),
            b"fov:90"
        );
        // Lunar's own file is untouched.
        let real = std::fs::read_to_string(
            lunar
                .path()
                .join("settings")
                .join("game")
                .join("accounts.json"),
        )
        .unwrap();
        assert_eq!(real, ACCOUNTS);

        // Instance options are kept on the next prepare.
        std::fs::write(
            data.join("profiles").join("1.21").join("options.txt"),
            b"fov:70",
        )
        .unwrap();
        prepare(lunar.path(), &data, "1.21", None).unwrap();
        assert_eq!(
            std::fs::read(data.join("profiles").join("1.21").join("options.txt")).unwrap(),
            b"fov:70"
        );
    }

    #[test]
    fn remove_never_deletes_through_junctions() {
        let lunar = fake_lunar();
        let inst = tempfile::tempdir().unwrap();
        let dir = inst.path().join("inst");
        prepare(lunar.path(), &dir.join("data"), "1.21", None).unwrap();
        remove(&dir).unwrap();
        assert!(!dir.exists());
        assert!(
            lunar
                .path()
                .join("offline")
                .join("multiver")
                .join("lunar.jar")
                .is_file()
        );
        assert!(
            lunar
                .path()
                .join("settings")
                .join("game")
                .join("accounts.json")
                .is_file()
        );
    }
}
