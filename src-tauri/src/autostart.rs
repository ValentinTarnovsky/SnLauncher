//! "Arrancar con Windows": a value under the user's `Run` key that starts SnLauncher in the
//! tray (`--hidden`) at sign-in. Only installed builds write it; a development build never does.

use std::io;
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "SnLauncher";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by RegOpenKeyExW, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(access: u32) -> io::Result<Key> {
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: valid key name and out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), 0, access, &mut h) };
    if rc == 0 {
        Ok(Key(h))
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

/// The command line the value holds: the exe, quoted, started in the tray.
pub fn command(exe: &std::path::Path) -> String {
    format!("\"{}\" {}", exe.display(), crate::HIDDEN_ARG)
}

/// The value now, if any.
pub fn read() -> Option<String> {
    let key = open(KEY_QUERY_VALUE).ok()?;
    let name = wide(VALUE);
    let mut kind = 0u32;
    let mut len = 0u32;
    // SAFETY: size query with a null buffer.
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
    if rc != 0 || kind != REG_SZ || len == 0 {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    // SAFETY: the buffer holds `len` bytes.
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
        return None;
    }
    let s = String::from_utf16_lossy(&buf);
    Some(s.trim_end_matches('\0').to_string())
}

/// Writes (`on`) or removes the value for `exe`. Removing a value that is not there is fine.
pub fn set(on: bool, exe: &std::path::Path) -> io::Result<()> {
    let key = open(KEY_SET_VALUE)?;
    let name = wide(VALUE);
    if on {
        let data = wide(&command(exe));
        // SAFETY: REG_SZ data including its terminating NUL, length in bytes.
        let rc = unsafe {
            RegSetValueExW(
                key.0,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
    } else {
        // SAFETY: valid key and value name.
        let rc = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
    }
    Ok(())
}

/// Makes the `Run` value match the setting for this installed exe (it moves with a reinstall
/// to another folder). Development builds leave the registry alone.
pub fn apply(on: bool) -> io::Result<()> {
    if tauri::is_dev() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let want = on.then(|| command(&exe));
    if read() == want {
        return Ok(());
    }
    set(on, &exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_starts_the_exe_in_the_tray() {
        assert_eq!(
            command(std::path::Path::new(
                r"C:\Program Files\SnLauncher\snlauncher.exe"
            )),
            r#""C:\Program Files\SnLauncher\snlauncher.exe" --hidden"#
        );
    }
}
