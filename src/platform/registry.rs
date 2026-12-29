//! Reading the user's part of the Windows registry (PRD #2829).

use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};

/// The most a value read here may hold, in UTF-16 units: a Windows path's limit.
const MAX_UNITS: usize = 32_768;

/// The text of the `REG_SZ` value `name` in `key` under `HKEY_CURRENT_USER`, or
/// `None` when there is none or it is not text.
pub(crate) fn current_user_string(key: &str, name: &str) -> Option<String> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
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
    /// reads it back whole, and removes it.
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
    }
}
