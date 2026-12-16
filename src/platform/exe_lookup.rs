//! Whether a program is on a `PATH`, judged the way the host would run it
//! (PRD #164, correction C8).
//!
//! The presence checks that guard an agent's startup hook install (Codex, Pi,
//! Devin, Antigravity) used to look for a file named exactly `codex`, `pi`,
//! `devin` or `agy` in each `PATH` directory. On Windows a program is found by
//! its name plus one of the `PATHEXT` extensions (`codex.exe`, `codex.cmd`), so
//! those checks reported every Windows install as absent. This module is the
//! one lookup all four use:
//!
//! - **Unix:** a regular file named exactly `name` with at least one exec bit,
//!   which is what each of the four checks did before.
//! - **Windows:** a regular file named `name` plus one `PATHEXT` extension
//!   (`.COM;.EXE;.BAT;.CMD` when `PATHEXT` is unset or empty). A file named
//!   `name` with no extension does not count: `cmd.exe`, which runs a
//!   Windows daemon's commands, does not run one either. Windows has no exec
//!   bit, so a regular file is enough.

use std::ffi::{OsStr, OsString};
use std::path::Path;

/// The extensions Windows tries when `PATHEXT` is unset or empty: the classic
/// `cmd.exe` default, without the scripting-host entries a modern Windows adds.
pub const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// How a host turns a program name into the files it would run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupStyle {
    /// The exact name, with an exec bit.
    Unix,
    /// The name plus each extension of this `PATHEXT` value (the default when
    /// `None` or empty), no exec bit.
    Windows { pathext: Option<OsString> },
}

impl LookupStyle {
    /// The style of the host this build runs on, reading `PATHEXT` on Windows.
    pub fn host() -> Self {
        #[cfg(windows)]
        {
            LookupStyle::Windows {
                pathext: std::env::var_os("PATHEXT"),
            }
        }
        #[cfg(not(windows))]
        {
            LookupStyle::Unix
        }
    }

    /// The file names a lookup of `name` tries in each `PATH` directory, in
    /// order. Windows extensions are lower-cased: the Windows filesystem
    /// ignores case, and a lower-case spelling keeps the result the same on a
    /// case-sensitive filesystem, where this style is tested.
    pub fn file_names(&self, name: &str) -> Vec<String> {
        match self {
            LookupStyle::Unix => vec![name.to_owned()],
            LookupStyle::Windows { pathext } => {
                let configured = pathext
                    .as_deref()
                    .map(OsStr::to_string_lossy)
                    .filter(|value| !value.trim().is_empty());
                let value = configured.as_deref().unwrap_or(DEFAULT_PATHEXT);
                let mut names: Vec<String> = Vec::new();
                for ext in value.split(';').map(str::trim) {
                    // An entry is an extension only with its dot and something
                    // after it; anything else names no file Windows would run.
                    if !ext.starts_with('.') || ext.len() < 2 {
                        continue;
                    }
                    let candidate = format!("{name}{}", ext.to_ascii_lowercase());
                    if !names.contains(&candidate) {
                        names.push(candidate);
                    }
                }
                names
            }
        }
    }

    /// Whether `candidate` is something this style would run: a regular file
    /// (symlinks followed), with an exec bit under [`LookupStyle::Unix`].
    fn runs(&self, candidate: &Path) -> bool {
        // Any error is absence here, not a failed inspection: a file that
        // cannot be inspected cannot be run from this `PATH` entry either.
        let Ok(meta) = std::fs::metadata(candidate) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        match self {
            LookupStyle::Windows { .. } => true,
            LookupStyle::Unix => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    meta.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    true
                }
            }
        }
    }
}

/// Whether `name` is on the `PATH`-shaped `path` as a program this host would
/// run. `None` (no `PATH` at all) is absence.
pub fn executable_on_path(path: Option<&OsStr>, name: &str) -> bool {
    path.is_some_and(|path| executable_on_path_as(path, name, &LookupStyle::host()))
}

/// [`executable_on_path`] with the host's conventions injected, so both styles
/// are testable on any platform.
pub fn executable_on_path_as(path: &OsStr, name: &str, style: &LookupStyle) -> bool {
    let names = style.file_names(name);
    std::env::split_paths(path).any(|dir| names.iter().any(|file| style.runs(&dir.join(file))))
}

/// The full path of a program Windows itself ships in `System32`.
///
/// `Command::new("name")` looks in the folder of the running program before
/// `System32`, so a file of that name beside the deck would be started instead.
#[cfg(windows)]
pub fn system_program(name: &str) -> std::io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer is passed with its own length in UTF-16 units.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if len >= buffer.len() {
        return Err(std::io::Error::other(
            "the system folder's path is too long",
        ));
    }
    Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len])).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(pathext: Option<&str>) -> LookupStyle {
        LookupStyle::Windows {
            pathext: pathext.map(OsString::from),
        }
    }

    #[test]
    fn unix_tries_the_exact_name_only() {
        assert_eq!(LookupStyle::Unix.file_names("codex"), vec!["codex"]);
    }

    #[test]
    fn windows_tries_each_pathext_extension_lower_cased() {
        assert_eq!(
            windows(Some(".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WSH;.MSC;.PS1")).file_names("codex"),
            vec![
                "codex.com",
                "codex.exe",
                "codex.bat",
                "codex.cmd",
                "codex.vbs",
                "codex.js",
                "codex.wsh",
                "codex.msc",
                "codex.ps1"
            ]
        );
    }

    #[test]
    fn windows_without_pathext_uses_the_default_extensions() {
        let expected = vec!["pi.com", "pi.exe", "pi.bat", "pi.cmd"];
        assert_eq!(windows(None).file_names("pi"), expected);
        assert_eq!(windows(Some("")).file_names("pi"), expected);
        assert_eq!(windows(Some("  ")).file_names("pi"), expected);
    }

    #[test]
    fn windows_skips_entries_that_are_not_extensions_and_repeats() {
        assert_eq!(
            windows(Some(";.exe; .CMD ;EXE;.;.Exe;")).file_names("agy"),
            vec!["agy.exe", "agy.cmd"]
        );
    }

    /// A Windows install, a `.exe` or an npm `.cmd` shim, counts as present;
    /// a bare extension-less file or a directory does not.
    #[test]
    fn windows_finds_an_exe_or_cmd_and_not_a_bare_name() {
        let tmp = tempfile::tempdir().unwrap();
        let exe_dir = tmp.path().join("exe");
        let cmd_dir = tmp.path().join("cmd");
        let bare_dir = tmp.path().join("bare");
        for dir in [&exe_dir, &cmd_dir, &bare_dir] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(exe_dir.join("codex.exe"), b"MZ").unwrap();
        std::fs::write(cmd_dir.join("devin.cmd"), b"@echo off\r\n").unwrap();
        std::fs::write(bare_dir.join("agy"), b"#!/bin/sh\n").unwrap();
        std::fs::create_dir_all(bare_dir.join("pi.exe")).unwrap();
        let path = std::env::join_paths([&bare_dir, &exe_dir, &cmd_dir]).unwrap();
        let style = windows(Some(".COM;.EXE;.BAT;.CMD"));

        assert!(executable_on_path_as(&path, "codex", &style));
        assert!(executable_on_path_as(&path, "devin", &style));
        assert!(
            !executable_on_path_as(&path, "agy", &style),
            "an extension-less file is not a Windows program"
        );
        assert!(
            !executable_on_path_as(&path, "pi", &style),
            "a directory named like a program is not one"
        );
        // An extension the host's PATHEXT does not list is not tried.
        assert!(!executable_on_path_as(
            &path,
            "devin",
            &windows(Some(".EXE"))
        ));
    }

    /// Unix is unchanged: the exact name with an exec bit, never a `.exe`.
    #[cfg(unix)]
    #[test]
    fn unix_requires_the_exact_name_and_an_exec_bit() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let set_mode = |file: &str, mode: u32| {
            let path = dir.join(file);
            std::fs::write(&path, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode("codex", 0o755);
        set_mode("pi", 0o644);
        set_mode("devin.exe", 0o755);
        let path = std::env::join_paths([dir]).unwrap();

        assert!(executable_on_path_as(&path, "codex", &LookupStyle::Unix));
        assert!(!executable_on_path_as(&path, "pi", &LookupStyle::Unix));
        assert!(!executable_on_path_as(&path, "devin", &LookupStyle::Unix));
        assert_eq!(LookupStyle::host(), LookupStyle::Unix);
    }

    #[test]
    fn no_path_is_absence() {
        assert!(!executable_on_path(None, "codex"));
    }
}
