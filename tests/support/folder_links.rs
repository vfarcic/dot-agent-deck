//! A link to a folder and the identity of a file or folder, on either platform,
//! for tests that ask the same of Unix's symbolic links and Windows' junctions.

#![allow(dead_code)] // Each test file uses a different subset.

use std::path::Path;

#[cfg(windows)]
#[path = "windows_folders.rs"]
pub mod windows_folders;

/// Make `link` a link to the folder `target`: a symbolic link, or on Windows a
/// junction, which needs no privilege.
pub fn link_folder(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("symlink the folder");
    #[cfg(windows)]
    windows_folders::junction(target, link);
}

/// Remove what [`link_folder`] made, and leave its target alone.
pub fn unlink_folder(link: &Path) {
    #[cfg(unix)]
    std::fs::remove_file(link).expect("unlink");
    #[cfg(windows)]
    std::fs::remove_dir(link).expect("remove the junction");
}

/// Make `link` a symbolic link to the file `target`.
pub fn link_file(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("symlink the file");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(target, link).expect(
        "this test needs the right to create symbolic links, which an administrator or Developer \
         Mode has",
    );
}

/// Which file or folder `path` names: its device or volume, and its number
/// there. A link is itself, not what it leads to.
pub fn identity_of(path: &Path) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let m = std::fs::symlink_metadata(path)
            .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()));
        (m.dev(), m.ino())
    }
    #[cfg(windows)]
    windows_folders::identity(path)
}
