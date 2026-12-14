//! Authenticode check: is a file validly signed, and by whom. Used to accept a downloaded Java
//! runtime only when its executables carry Azul Systems' signature, like every JRE Lunar ships.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Security::Cryptography::{
    CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW,
};
use windows_sys::Win32::Security::WinTrust::{
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
};

/// Signer display name when `file` has a valid embedded Authenticode signature.
pub fn signer(file: &Path) -> Option<String> {
    let wide: Vec<u16> = file
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: plain POD structs, zeroed then filled; pointers stay valid for the calls below.
    unsafe {
        let mut info: WINTRUST_FILE_INFO = std::mem::zeroed();
        info.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
        info.pcwszFilePath = wide.as_ptr();

        let mut data: WINTRUST_DATA = std::mem::zeroed();
        data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous.pFile = &mut info;
        data.dwStateAction = WTD_STATEACTION_VERIFY;

        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        );

        let mut name = None;
        if status == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !prov.is_null() {
                let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
                if !sgnr.is_null() && (*sgnr).csCertChain > 0 && !(*sgnr).pasCertChain.is_null() {
                    let cert = (*(*sgnr).pasCertChain).pCert;
                    let mut buf = [0u16; 256];
                    let n = CertGetNameStringW(
                        cert,
                        CERT_NAME_SIMPLE_DISPLAY_TYPE,
                        0,
                        std::ptr::null(),
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                    );
                    if n > 1 {
                        name = Some(String::from_utf16_lossy(&buf[..n as usize - 1]));
                    }
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(
            std::ptr::null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast::<c_void>(),
        );
        name
    }
}

/// `true` when `file` is validly signed by Azul Systems.
pub fn is_azul(file: &Path) -> bool {
    signer(file).is_some_and(|s| s.starts_with("Azul Systems"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsigned_file_has_no_signer() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("fake.exe");
        std::fs::write(&f, b"MZ not really an exe").unwrap();
        assert_eq!(signer(&f), None);
        assert!(!is_azul(&f));
        assert_eq!(signer(&d.path().join("missing.exe")), None);
    }

    #[test]
    fn microsoft_signed_tool_reads_its_signer() {
        // Present wherever Visual Studio Build Tools are installed (CI runners included).
        let f = Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
        if !f.is_file() {
            return;
        }
        let s = signer(f).expect("vswhere.exe is signed");
        assert!(s.starts_with("Microsoft"), "{s}");
        assert!(!is_azul(f));
    }

    #[test]
    fn lunar_jres_are_signed_by_azul() {
        // Only where Lunar is installed (not on CI): every bundled javaw.exe must pass.
        let Some(home) = std::env::var_os("USERPROFILE") else {
            return;
        };
        let jre = Path::new(&home).join(".lunarclient").join("jre");
        let Ok(dirs) = std::fs::read_dir(&jre) else {
            return;
        };
        for d in dirs.flatten() {
            for inner in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                let exe = inner.path().join("bin").join("javaw.exe");
                if exe.is_file() {
                    assert!(is_azul(&exe), "{}", exe.display());
                }
            }
        }
    }
}
