//! Symbolic links for the lib target's unit tests, on either platform.

use std::path::Path;

/// Make `link` a symbolic link to the file `target`, and answer whether it is
/// there. On Windows only an administrator or a user in Developer Mode may make
/// one: elsewhere than in CI, a refusal is said and answered with `false`.
pub(crate) fn symlink_file(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("make a symbolic link");
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_file(target, link) {
        // ERROR_PRIVILEGE_NOT_HELD
        assert!(
            e.raw_os_error() == Some(1314) && std::env::var_os("CI").is_none(),
            "make a symbolic link: {e}"
        );
        eprintln!("SKIP: this user may not make symbolic links: {e}");
        return false;
    }
    true
}
