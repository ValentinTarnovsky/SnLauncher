//! Puts the `snl` CLI on the user's PATH: the installer and the portable zip ship `snl.exe`
//! next to the app; on start the app copies it to `%APPDATA%\SnLauncher\bin` (a folder that
//! does not move when the app does) and adds that folder to the user PATH once. The
//! uninstaller runs the app with `--uninstall-cli` to undo both.

use std::path::Path;

/// Copies `snl.exe` from next to the app to `<app_dir>\bin` when it is new or changed, and
/// makes sure that folder is on the user PATH. Best effort: the app works without it.
pub fn ensure(app_dir: &Path) {
    // A relative folder would resolve differently from every working directory, and a `;` in
    // the folder name would split into several PATH entries.
    if !app_dir.is_absolute() || app_dir.to_string_lossy().contains(';') {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let src = exe.with_file_name("snl.exe");
    if !src.is_file() {
        return; // development build: no bundled CLI
    }
    let bin = app_dir.join("bin");
    let dst = bin.join("snl.exe");
    if std::fs::create_dir_all(&bin).is_err() {
        return;
    }
    let same = matches!(
        (std::fs::read(&src), std::fs::read(&dst)),
        (Ok(a), Ok(b)) if a == b
    );
    if !same {
        // A running `snl.exe` cannot be replaced; the next start tries again.
        let _ = std::fs::read(&src)
            .map_err(crate::error::Error::from)
            .and_then(|bytes| crate::download::write_atomic(&dst, &bytes));
    }
    let _ = user_path::add(&bin);
}

/// Undoes `ensure` for an uninstall, only when this installation is the one `snl` uses
/// (`app-path.txt` names this executable, or nothing): another installation keeps its CLI.
pub fn remove(app_dir: &Path) {
    if !app_dir.is_absolute() || app_dir.to_string_lossy().contains(';') {
        return;
    }
    let app_path = app_dir.join(snl_protocol::APP_PATH_FILE);
    // Anything uncertain (a file that cannot be read, a path that cannot be checked) leaves the
    // shared CLI alone: it may belong to another installation.
    let ours = match (std::fs::read_to_string(&app_path), std::env::current_exe()) {
        (Ok(recorded), Ok(exe)) => {
            let recorded = recorded.trim();
            recorded.eq_ignore_ascii_case(&exe.to_string_lossy())
                || matches!(Path::new(recorded).try_exists(), Ok(false))
        }
        (Err(e), _) => e.kind() == std::io::ErrorKind::NotFound,
        (Ok(_), Err(_)) => false,
    };
    if !ours {
        return;
    }
    let bin = app_dir.join("bin");
    let _ = user_path::remove(&bin);
    let _ = std::fs::remove_file(bin.join("snl.exe"));
    let _ = std::fs::remove_dir(&bin);
    let _ = std::fs::remove_file(app_path);
}

fn norm(s: &str) -> String {
    s.trim().trim_end_matches('\\').to_lowercase()
}

/// `old` without any entry equal to `dir`, or `None` when it has none.
pub fn path_without(old: &str, dir: &str) -> Option<String> {
    let want = norm(dir);
    let kept: Vec<&str> = old.split(';').filter(|e| norm(e) != want).collect();
    if kept.len() == old.split(';').count() {
        return None;
    }
    Some(kept.join(";"))
}

/// `old` with `dir` appended, or `None` when `dir` is already one of its entries (compared
/// case-insensitively, ignoring a trailing backslash).
pub fn path_with(old: &str, dir: &str) -> Option<String> {
    let want = norm(dir);
    if old.split(';').any(|e| norm(e) == want) {
        return None;
    }
    let base = old.trim_end_matches(';');
    Some(if base.is_empty() {
        dir.to_string()
    } else {
        format!("{base};{dir}")
    })
}

mod user_path {
    use std::path::Path;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by RegOpenKeyExW, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    /// Appends `dir` to `HKCU\Environment\Path`, keeping every existing entry and the value's
    /// type, then tells running programs that the environment changed.
    pub fn add(dir: &Path) -> std::io::Result<()> {
        if add_to("Path", dir)? {
            broadcast();
        }
        Ok(())
    }

    /// Takes `dir` out of `HKCU\Environment\Path`, keeping every other entry.
    pub fn remove(dir: &Path) -> std::io::Result<()> {
        if remove_from("Path", dir)? {
            broadcast();
        }
        Ok(())
    }

    /// Appends `dir` to the list in `HKCU\Environment\<value>`; `true` when it changed.
    pub(super) fn add_to(value: &str, dir: &Path) -> std::io::Result<bool> {
        update(value, |old| super::path_with(old, &dir.to_string_lossy()))
    }

    pub(super) fn remove_from(value: &str, dir: &Path) -> std::io::Result<bool> {
        update(value, |old| {
            super::path_without(old, &dir.to_string_lossy())
        })
    }

    /// Rewrites `HKCU\Environment\<value>` with `change(old)` when it returns `Some`. A value
    /// that cannot be read is never written: only a missing one counts as empty.
    fn update(value: &str, change: impl FnOnce(&str) -> Option<String>) -> std::io::Result<bool> {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide("Environment");
        // SAFETY: valid strings and out pointer.
        let rc = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        let key = Key(key);
        let name = wide(value);
        let (mut kind, mut len) = (0u32, 0u32);
        // SAFETY: size query.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut len,
            )
        };
        let old = if rc == 0 {
            let mut buf = vec![0u16; (len as usize).div_ceil(2) + 1];
            // SAFETY: buffer of at least `len` bytes.
            let rc = unsafe {
                RegQueryValueExW(
                    key.0,
                    name.as_ptr(),
                    std::ptr::null(),
                    &mut kind,
                    buf.as_mut_ptr().cast(),
                    &mut len,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::from_raw_os_error(rc as i32));
            }
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..n])
        } else if rc == ERROR_FILE_NOT_FOUND {
            kind = REG_EXPAND_SZ;
            String::new()
        } else {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        };
        if kind != REG_SZ && kind != REG_EXPAND_SZ {
            return Ok(false); // something unusual: leave it alone
        }
        let Some(new) = change(&old) else {
            return Ok(false);
        };
        let data = wide(&new);
        // SAFETY: NUL-terminated UTF-16 data with its byte length.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                kind,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        Ok(true)
    }

    fn broadcast() {
        let env = wide("Environment");
        let mut result = 0usize;
        // SAFETY: broadcast with a string parameter that outlives the call; bounded wait.
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                env.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                1000,
                &mut result,
            )
        };
    }

    /// Reads a string value of `HKCU\Environment` (tests only).
    #[cfg(test)]
    pub(super) fn read(value: &str) -> Option<String> {
        let out = std::process::Command::new("reg")
            .args(["query", r"HKCU\Environment", "/v", value])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        text.lines()
            .find(|l| l.trim_start().starts_with(value))
            .and_then(|l| l.split("    ").filter(|p| !p.is_empty()).nth(2))
            .map(|v| v.trim().to_string())
    }

    #[cfg(test)]
    pub(super) fn delete(value: &str) {
        let _ = std::process::Command::new("reg")
            .args(["delete", r"HKCU\Environment", "/v", value, "/f"])
            .output();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercises the registry code on a throwaway value, never on the real Path.
    #[test]
    fn registry_append_keeps_the_value_and_runs_once() {
        let name = format!("SnLauncherTest{}", std::process::id());
        user_path::delete(&name);
        let dir = Path::new(r"C:\snl-test\bin");
        assert!(user_path::add_to(&name, dir).unwrap(), "created");
        assert_eq!(user_path::read(&name).as_deref(), Some(r"C:\snl-test\bin"));
        let other = Path::new(r"C:\snl-test\other");
        assert!(user_path::add_to(&name, other).unwrap());
        assert!(!user_path::add_to(&name, dir).unwrap(), "already there");
        assert_eq!(
            user_path::read(&name).as_deref(),
            Some(r"C:\snl-test\bin;C:\snl-test\other")
        );
        assert!(user_path::remove_from(&name, dir).unwrap());
        assert!(!user_path::remove_from(&name, dir).unwrap(), "already gone");
        assert_eq!(
            user_path::read(&name).as_deref(),
            Some(r"C:\snl-test\other")
        );
        user_path::delete(&name);
        assert_eq!(user_path::read(&name), None);
    }

    #[test]
    fn removes_only_that_entry() {
        let dir = r"C:\x\bin";
        assert_eq!(
            path_without(r"C:\a;C:\X\BIN\;C:\b", dir).as_deref(),
            Some(r"C:\a;C:\b")
        );
        assert_eq!(path_without(r"C:\a;C:\b", dir), None);
        assert_eq!(path_without(dir, dir).as_deref(), Some(""));
    }

    #[test]
    fn appends_once_and_keeps_entries() {
        let dir = r"C:\Users\x\AppData\Roaming\SnLauncher\bin";
        assert_eq!(path_with("", dir).as_deref(), Some(dir));
        assert_eq!(
            path_with(r"%USERPROFILE%\bin;C:\tools;", dir).unwrap(),
            format!(r"%USERPROFILE%\bin;C:\tools;{dir}")
        );
        assert_eq!(path_with(&format!(r"C:\a;{dir}"), dir), None);
        assert_eq!(
            path_with(&format!(r"C:\a;{}\", dir.to_uppercase()), dir),
            None,
            "case and trailing backslash do not matter"
        );
    }
}
