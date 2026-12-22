//! "Arrancar con Windows": a value under the user's `Run` key that starts SnLauncher in the
//! tray (`--hidden`) at sign-in. Only installed builds write it; a development build never does.

use std::io;
use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "SnLauncher";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by RegOpenKeyExW or RegCreateKeyExW, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn open(access: u32) -> io::Result<Key> {
    open_key(RUN, access)
}

fn open_key(name: &str, access: u32) -> io::Result<Key> {
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: valid key name and out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(name).as_ptr(), 0, access, &mut h) };
    if rc == 0 {
        Ok(Key(h))
    } else {
        Err(io::Error::from_raw_os_error(rc as i32))
    }
}

/// The `Run` key for writing, created if this profile has none yet.
fn create() -> io::Result<Key> {
    let mut h: HKEY = std::ptr::null_mut();
    // SAFETY: valid key name and out pointer; no class, default security, no disposition.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(RUN).as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut h,
            std::ptr::null_mut(),
        )
    };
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

/// The value now, `None` when Windows confirms there is none. Failing to read it is an error:
/// SnLauncher may start with Windows all the same.
pub fn read() -> io::Result<Option<String>> {
    match open(KEY_QUERY_VALUE) {
        Ok(key) => value(&key, VALUE),
        Err(e) if missing(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn missing(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32)
}

fn value(key: &Key, name: &str) -> io::Result<Option<String>> {
    let name = wide(name);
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
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    // Something else than a command under our name: there, and not what we write.
    if kind != REG_SZ {
        return Ok(Some(String::new()));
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
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let s = String::from_utf16_lossy(&buf);
    Ok(Some(s.trim_end_matches('\0').to_string()))
}

/// Writes (`on`) or removes the value for `exe`. Removing a value that is not there is fine.
pub fn set(on: bool, exe: &std::path::Path) -> io::Result<()> {
    let name = wide(VALUE);
    if on {
        let key = create()?;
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
        let key = match open(KEY_SET_VALUE) {
            Ok(key) => key,
            // No Run key at all: no value to remove either.
            Err(e) if missing(&e) => return Ok(()),
            Err(e) => return Err(e),
        };
        // SAFETY: valid key and value name.
        let rc = unsafe { RegDeleteValueW(key.0, name.as_ptr()) };
        if rc != 0 && rc != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(rc as i32));
        }
    }
    Ok(())
}

/// Makes the `Run` value match the setting for this installed exe (it moves with a reinstall
/// to another folder). Portable and development copies leave the registry alone.
pub fn apply(on: bool) -> io::Result<()> {
    if !crate::installed_build() {
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let want = on.then(|| command(&exe));
    // Unreadable is not "already so": writing says whether Windows lets us change it.
    if read().is_ok_and(|now| now == want) {
        return Ok(());
    }
    set(on, &exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::KEY_ENUMERATE_SUB_KEYS;

    #[test]
    fn a_missing_value_is_not_the_same_as_an_unreadable_one() {
        // A key every profile has, only read: the user's startup is not touched.
        let key = open_key("Software", KEY_QUERY_VALUE).unwrap();
        let none = value(&key, "SnLauncher-test-no-such-value").unwrap();
        assert_eq!(none, None);
        // A key opened without the right to read values.
        let blind = open_key("Software", KEY_ENUMERATE_SUB_KEYS).unwrap();
        assert!(value(&blind, "SnLauncher-test-no-such-value").is_err());
    }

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
