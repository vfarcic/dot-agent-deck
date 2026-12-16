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
//!
//! It also picks the file a program name **starts** ([`find_program`],
//! [`windows_command_program`]). npm puts an extension-less `sh` script beside
//! each `.cmd` it installs, and Windows' own process creation does not read
//! `PATHEXT`, so a bare `claude` has to be turned into `claude.cmd` before it
//! is handed over.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The extensions Windows tries when `PATHEXT` is unset or empty: the classic
/// `cmd.exe` default, without the scripting-host entries a modern Windows adds.
pub const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD";

/// The extensions `CreateProcessW` starts by itself. `PATHEXT` usually lists
/// more (`.JS`, `.VBS`), which only a shell runs, through a file association.
const STARTABLE: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// Whether `name` already ends in one of [`STARTABLE`].
fn has_startable_extension(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    STARTABLE.iter().any(|ext| name.ends_with(ext))
}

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

    /// The file names that **start** `name`, in order: [`Self::file_names`]
    /// cut down to what Windows starts without a shell, and `name` itself
    /// first when it already carries such an extension (`claude.cmd`).
    pub fn startable_names(&self, name: &str) -> Vec<String> {
        let mut names = self.file_names(name);
        if matches!(self, LookupStyle::Windows { .. }) {
            names.retain(|name| has_startable_extension(name));
            if has_startable_extension(name) {
                names.insert(0, name.to_owned());
            }
        }
        names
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

/// The file that starting `name` from the `PATH`-shaped `path` runs on this
/// host: the first [`LookupStyle::startable_names`] match, directory by
/// directory.
pub fn find_program(path: &OsStr, name: &str) -> Option<PathBuf> {
    find_program_as(path, name, &LookupStyle::host())
}

/// [`find_program`] with the host's conventions injected.
pub fn find_program_as(path: &OsStr, name: &str, style: &LookupStyle) -> Option<PathBuf> {
    let names = style.startable_names(name);
    std::env::split_paths(path)
        // Joined, a relative entry would name a file in this process's own
        // directory, not in the one the program starts in.
        .filter(|dir| matches!(style, LookupStyle::Unix) || dir.is_absolute())
        .flat_map(|dir| {
            names
                .iter()
                .map(move |name| dir.join(name))
                .collect::<Vec<_>>()
        })
        .find(|candidate| style.runs(candidate))
}

/// `program` as `std::process::Command::new` can start it. On Windows a bare
/// name is looked up on this process's `PATH` with [`find_program`], because
/// `Command` adds only `.exe` and so never finds an npm `claude.cmd`. A path,
/// a name found nowhere, and every program on Unix come back unchanged.
pub fn program_to_start(program: &OsStr) -> Cow<'_, OsStr> {
    if cfg!(windows)
        && let Some(name) = program.to_str()
        && !names_a_path(name)
        && let Some(path) = std::env::var_os("PATH")
        && let Some(found) = find_program(&path, name)
    {
        return Cow::Owned(found.into_os_string());
    }
    Cow::Borrowed(program)
}

/// Whether `command` says where its program is, in Windows' spelling: it holds
/// a separator, or a drive letter's colon.
fn names_a_path(command: &str) -> bool {
    command.contains(['\\', '/', ':'])
}

/// The file the one-word `command` starts on Windows, for an agent whose
/// `PATH` is `path` and whose working directory is `cwd`, or a sentence saying
/// it is not there.
///
/// A bare name is looked up as [`find_program_as`] does. A path gets the same
/// extensions, so `C:\npm\claude` starts `C:\npm\claude.cmd` and not the `sh`
/// script beside it; when none of them exists the path is taken as written, if
/// there is a file. A relative path is the agent's, so it starts from `cwd`.
pub fn windows_command_program(
    command: &str,
    path: Option<&OsStr>,
    cwd: Option<&Path>,
    style: &LookupStyle,
) -> Result<PathBuf, String> {
    if names_a_path(command) {
        let full = cwd.unwrap_or(Path::new("")).join(command);
        let found = style
            .startable_names(&full.to_string_lossy())
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| style.runs(candidate));
        return found
            .or_else(|| style.runs(&full).then_some(full))
            .ok_or_else(|| format!("`{command}` was not found"));
    }
    path.and_then(|path| find_program_as(path, command, style))
        .ok_or_else(|| {
            format!(
                "`{command}` was not found: no folder on PATH has {}. \
                 Install it, or give its full path",
                style.startable_names(command).join(", ")
            )
        })
}

/// For a batch file whose path `cmd.exe` would read as more than a file name
/// (`C:\r&d\claude.cmd`), that path as a word for `cmd.exe /C`, each special
/// character escaped with `^`. `None` for a program that can be started as it
/// is, which is nearly every one.
///
/// Windows starts a `.cmd` by handing its command line to `cmd.exe`, and the
/// terminal library (`portable-pty`) quotes a path only when it holds
/// whitespace, so such a path would arrive bare.
pub fn cmd_exe_word(program: &Path) -> Option<String> {
    let path = program.to_str()?;
    let lower = path.to_ascii_lowercase();
    let special = |c: char| "&|<>()^,;=!@%".contains(c);
    if !(lower.ends_with(".cmd") || lower.ends_with(".bat"))
        || path.contains(char::is_whitespace)
        || !path.contains(special)
    {
        return None;
    }
    let mut word = String::with_capacity(path.len() + 4);
    for c in path.chars() {
        if special(c) {
            word.push('^');
        }
        word.push(c);
    }
    Some(word)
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

    /// npm's three files of one name: starting the name picks the `.cmd`,
    /// never the `sh` script, and neither does a path to it.
    #[test]
    fn windows_starts_the_cmd_beside_npms_sh_script() {
        let tmp = tempfile::tempdir().unwrap();
        let npm = tmp.path().join("npm");
        std::fs::create_dir_all(&npm).unwrap();
        for file in ["agent", "agent.cmd", "agent.ps1", "only-sh", "tool.js"] {
            std::fs::write(npm.join(file), b"x").unwrap();
        }
        let path = std::env::join_paths([npm.as_path()]).unwrap();
        let style = windows(Some(".COM;.EXE;.BAT;.CMD;.JS;.PS1"));
        let start =
            |command: &str| windows_command_program(command, Some(&path), Some(tmp.path()), &style);

        let cmd = Ok(npm.join("agent.cmd"));
        assert_eq!(start("agent"), cmd);
        assert_eq!(start("agent.cmd"), cmd);
        assert_eq!(start("npm/agent"), cmd, "relative to the agent's folder");
        assert_eq!(start(npm.join("agent").to_str().unwrap()), cmd);
        assert_eq!(start(npm.join("agent.cmd").to_str().unwrap()), cmd);
        // A path to a file with no runnable sibling is the user's to name.
        assert_eq!(start("npm/only-sh"), Ok(npm.join("only-sh")));

        for missing in ["only-sh", "nowhere", "npm/nowhere"] {
            let said = start(missing).unwrap_err();
            assert!(
                said.starts_with(&format!("`{missing}` was not found")),
                "{said}"
            );
        }
        assert!(
            start("tool").is_err(),
            "a .js file needs a shell, so it is not something to start"
        );
        assert!(windows_command_program("agent", None, None, &style).is_err());
    }

    /// An earlier `PATH` folder wins over a later one, and within one folder
    /// `PATHEXT`'s order decides, as `cmd.exe` does it.
    #[test]
    fn windows_start_order_is_path_then_pathext() {
        let tmp = tempfile::tempdir().unwrap();
        let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
        for (dir, files) in [(&first, ["a.cmd", "b.cmd"]), (&second, ["a.exe", "b.exe"])] {
            std::fs::create_dir_all(dir).unwrap();
            for file in files {
                std::fs::write(dir.join(file), b"x").unwrap();
            }
        }
        std::fs::write(first.join("b.exe"), b"x").unwrap();
        let path = std::env::join_paths([&first, &second]).unwrap();
        let style = windows(None);
        assert_eq!(
            find_program_as(&path, "a", &style),
            Some(first.join("a.cmd"))
        );
        assert_eq!(
            find_program_as(&path, "b", &style),
            Some(first.join("b.exe"))
        );
    }

    #[test]
    fn only_a_batch_file_with_special_characters_goes_through_cmd_exe() {
        assert_eq!(
            cmd_exe_word(Path::new(r"C:\r&d\claude.cmd")).as_deref(),
            Some(r"C:\r^&d\claude.cmd")
        );
        for as_is in [
            r"C:\npm\claude.cmd",
            r"C:\npm global (r&d)\claude.cmd",
            r"C:\r&d\claude.exe",
        ] {
            assert_eq!(cmd_exe_word(Path::new(as_is)), None, "{as_is}");
        }
    }

    #[test]
    fn a_path_or_an_unknown_name_is_started_as_given() {
        for program in ["no-such-program-anywhere", "/opt/a/claude"] {
            assert_eq!(program_to_start(OsStr::new(program)), OsStr::new(program));
        }
    }

    #[test]
    fn no_path_is_absence() {
        assert!(!executable_on_path(None, "codex"));
    }
}
