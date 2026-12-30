//! Text values in the user's part of the Windows registry (PRD #2829).

use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW,
    RegGetValueW, RegOpenKeyExW, RegSetValueExW,
};

/// The most a value read here may hold, in UTF-16 units: a Windows path's limit.
const MAX_UNITS: usize = 32_768;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn checked(status: u32) -> std::io::Result<()> {
    match status {
        ERROR_SUCCESS => Ok(()),
        error => Err(std::io::Error::from_raw_os_error(error as i32)),
    }
}

/// Make `text` the `REG_SZ` value `name` in `key` under `HKEY_CURRENT_USER`. The
/// key has to exist.
pub(crate) fn set_current_user_string(key: &str, name: &str, text: &str) -> std::io::Result<()> {
    let (key, name, text) = (wide(key), wide(name), wide(text));
    let bytes = u32::try_from(text.len() * 2).map_err(std::io::Error::other)?;
    let mut opened: HKEY = std::ptr::null_mut();
    // SAFETY: `key` is NUL-terminated and outlives the call, and `opened` receives
    // the handle, which is closed below.
    checked(unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut opened,
        )
    })?;
    // SAFETY: `opened` is open, `name` is NUL-terminated, and `bytes` is the size of
    // `text`, its NUL included.
    let set = unsafe {
        RegSetValueExW(
            opened,
            name.as_ptr(),
            0,
            REG_SZ,
            text.as_ptr().cast(),
            bytes,
        )
    };
    // SAFETY: `opened` was opened above and is closed once.
    unsafe { RegCloseKey(opened) };
    checked(set)
}

/// Delete the value `name` in `key` under `HKEY_CURRENT_USER`.
pub(crate) fn delete_current_user_value(key: &str, name: &str) -> std::io::Result<()> {
    let (key, name) = (wide(key), wide(name));
    // SAFETY: both names are NUL-terminated and outlive the call.
    checked(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) })
}

/// The text of the `REG_SZ` value `name` in `key` under `HKEY_CURRENT_USER`, or
/// `None` when there is none or it is not text.
pub(crate) fn current_user_string(key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let mut units = vec![0u16; 512];
    loop {
        let mut bytes = u32::try_from(units.len() * 2).ok()?;
        // SAFETY: both names are NUL-terminated and outlive the call, and `bytes`
        // is the size of the buffer it may write to.
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                units.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match status {
            ERROR_SUCCESS => {
                let end = units.iter().position(|unit| *unit == 0)?;
                return String::from_utf16(&units[..end]).ok();
            }
            ERROR_MORE_DATA if units.len() < MAX_UNITS => units.resize(units.len() * 4, 0),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Scenario: reads a value every Windows account has, one that does not
    /// exist, and one in a key that does not exist.
    #[test]
    fn a_text_value_is_read_and_a_missing_one_is_none() {
        let profile = current_user_string("Volatile Environment", "USERPROFILE");
        if let Some(profile) = profile {
            assert_eq!(Some(profile.into()), std::env::var_os("USERPROFILE"));
        }
        assert!(current_user_string("Environment", "no such value").is_none());
        assert!(current_user_string(r"Software\no such key", "x").is_none());
    }

    /// Scenario: writes a value longer than the first buffer with `reg.exe`,
    /// reads it back whole, writes another over it, and deletes it, the key
    /// staying. A key that does not exist is not made.
    #[test]
    fn a_long_value_is_read_whole() {
        struct Remove(String);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = reg(&["delete", &self.0, "/f"]);
            }
        }
        fn reg(args: &[&str]) -> bool {
            let program = crate::platform::exe_lookup::system_program("reg.exe").unwrap();
            std::process::Command::new(program)
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        }
        let key = format!(r"Software\dot-agent-deck-test-{}", std::process::id());
        let full = format!(r"HKCU\{key}");
        let _remove = Remove(full.clone());
        let text = format!(r"C:\{}é", r"a folder\".repeat(200));
        assert!(reg(&["add", &full, "/v", "long", "/d", &text, "/f"]));
        assert_eq!(current_user_string(&key, "long"), Some(text));
        set_current_user_string(&key, "long", "0.45.0 é").unwrap();
        assert_eq!(
            current_user_string(&key, "long").as_deref(),
            Some("0.45.0 é")
        );
        delete_current_user_value(&key, "long").unwrap();
        assert_eq!(current_user_string(&key, "long"), None);
        assert!(delete_current_user_value(&key, "long").is_err());
        assert!(reg(&["query", &full]), "the key is still there");
        let missing = format!(r"{key}\none");
        assert!(set_current_user_string(&missing, "x", "y").is_err());
    }
}
