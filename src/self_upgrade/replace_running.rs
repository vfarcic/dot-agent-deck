//! Replacing an executable that may be running, on Windows (PRD #164, D3-a).
//!
//! Windows refuses to overwrite or delete the file of a running program, so
//! the single rename [`super::execute::atomic_replace`] commits with on Unix
//! fails there for the copy the user is upgrading from, or one a daemon still
//! runs. It does allow such a file to be renamed. [`place`] therefore uses the
//! one rename when nothing runs the target, and otherwise renames the old file
//! aside and the new one into its place, putting the old one back when the
//! second rename fails ([`swap_aside`]).
//!
//! The two renames follow each other with nothing in between, and the CLI
//! holds off Ctrl+C while it upgrades ([`super::cli`]). A process killed, or a
//! machine that loses power, exactly between them leaves no file at the
//! target's name; the old version is then beside it, whole and runnable, under
//! the name [`aside_name`] gives. Nothing removes it in that state: [`sweep`]
//! deletes set-aside files only while the target exists.
//!
//! A set-aside file is in use until the last process started from it ends, so
//! it usually outlives the upgrade. The next upgrade and the next start of the
//! TUI or the daemon remove it ([`sweep`], [`sweep_running`]).
//!
//! **Windows does delete one name of a running program that has another**, and
//! the daemon gives its own program more: the agent shims are hard links to it
//! (`telemetry::shim`). So nothing here goes by whether Windows refuses.
//! [`runs`] is asked first, and a set-aside file stays for as long as something
//! runs from it, which is what the desktop app's uninstaller goes by
//! (`desktop/src-tauri/windows/installer-hooks.nsh`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::UpgradeError;

/// How many times a rename Windows refuses as busy is tried, and how far
/// apart: a virus scanner holds a file it has just seen written or run for a
/// moment.
const RENAME_ATTEMPTS: u32 = 20;
const RENAME_RETRY: Duration = Duration::from_millis(50);

/// Whether Windows refused because something has the file open or runs it.
fn is_busy(error: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && (error.kind() == io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

/// Whether a program runs from the file at `path`, under this name or another
/// it has: Windows opens no such file for writing its data, though it does for
/// appending. Something that has the file open for a moment looks the same.
fn runs(path: &Path) -> bool {
    cfg!(windows)
        && std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .is_err_and(|error| is_busy(&error))
}

fn rename_retrying(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if is_busy(&e) && attempt < RENAME_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(RENAME_RETRY);
            }
            result => return result,
        }
    }
}

/// Move the checked `new`, in `target`'s folder, to `target`.
pub fn place(new: &Path, target: &Path) -> Result<(), UpgradeError> {
    if !runs(target) {
        match std::fs::rename(new, target) {
            Err(e) if is_busy(&e) && target.exists() => {}
            result => return Ok(result?),
        }
    }
    let aside = target.with_file_name(aside_name(&file_name(target))?);
    swap_aside(new, target, &aside, &rename_retrying)
}

/// Rename `target` to `aside`, then `new` to `target`. When the second rename
/// fails the first is undone, so `target` holds what it did; when that fails
/// too, the error says where the old version is and what to rename it to.
pub fn swap_aside(
    new: &Path,
    target: &Path,
    aside: &Path,
    rename: &dyn Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), UpgradeError> {
    rename(target, aside)?;
    let Err(error) = rename(new, target) else {
        return Ok(());
    };
    match rename(aside, target) {
        Ok(()) => Err(error.into()),
        Err(undo) => Err(UpgradeError::Io(format!(
            "{} could not be replaced ({error}), and its previous version could not be put back ({undo}). The previous version is at {}: rename it to {} to use it again.",
            target.display(),
            aside.display(),
            file_name(target)
        ))),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The two files of Microsoft's console the desktop app's installer puts beside
/// the deck, which runs its panes in it. A daemon and its panes hold them open.
pub const CONPTY_DLL: &str = "conpty.dll";
pub const CONSOLE_EXE: &str = "OpenConsole.exe";

/// What a set-aside file of `name` is named after: `name` without its `.exe`,
/// and for the two console files the name
/// `desktop/src-tauri/windows/installer-hooks.nsh` gives them, which that
/// file's clean-up finds beside the programs'.
fn stem(name: &str) -> &str {
    if name.eq_ignore_ascii_case(CONPTY_DLL) {
        return "dot-agent-deck-conpty";
    }
    if name.eq_ignore_ascii_case(CONSOLE_EXE) {
        return "dot-agent-deck-console";
    }
    let dot = name.len().saturating_sub(4);
    match (name.get(..dot), name.get(dot..)) {
        (Some(stem), Some(ext)) if ext.eq_ignore_ascii_case(".exe") => stem,
        _ => name,
    }
}

const ASIDE: &str = ".old-";
const ASIDE_ID_LEN: usize = 16;

/// A fresh name for the file `name` while it is set aside:
/// `<stem>.old-<16 hex digits>.exe`, so it can still be run.
pub fn aside_name(name: &str) -> Result<String, UpgradeError> {
    let mut bytes = [0u8; ASIDE_ID_LEN / 2];
    getrandom::fill(&mut bytes)
        .map_err(|e| UpgradeError::Io(format!("OS randomness is unavailable: {e}")))?;
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}{ASIDE}{id}.exe", stem(name)))
}

/// Whether `candidate` is a name [`aside_name`] gives for `name`.
fn is_aside_of(name: &str, candidate: &str) -> bool {
    candidate
        .strip_prefix(stem(name))
        .and_then(|rest| rest.strip_prefix(ASIDE))
        .and_then(|rest| rest.strip_suffix(".exe"))
        .is_some_and(|id| id.len() == ASIDE_ID_LEN && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Make `target` the file whose SHA-256 is `previous` again: nothing to do when it
/// still is, and otherwise the file set aside with that content takes its place
/// back. For an installer that set `target` aside and was ended before it
/// finished. The error says what `target` holds instead.
pub fn put_back(target: &Path, previous: &str) -> Result<(), String> {
    let is_previous =
        |path: &Path| super::verify::file_sha256(path).is_ok_and(|hash| hash == previous);
    if is_previous(target) {
        return Ok(());
    }
    let name = file_name(target);
    let aside = target
        .parent()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| is_aside_of(&name, &entry.file_name().to_string_lossy()))
        .map(|entry| entry.path())
        .find(|path| is_previous(path))
        .ok_or_else(|| format!("{name} is gone"))?;
    match std::fs::remove_file(target) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            return Err(format!("{}: {e}", target.display()));
        }
        _ => {}
    }
    rename_retrying(&aside, target).map_err(|e| format!("{}: {e}", target.display()))
}

/// Delete the files earlier upgrades of `target` set aside. One that still
/// [`runs`] is left for the next time. Does nothing while
/// `target` is missing, when a set-aside file may be the only copy there is.
pub fn sweep(target: &Path) {
    let Some(dir) = target.parent().filter(|_| target.is_file()) else {
        return;
    };
    let name = file_name(target);
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if is_aside_of(&name, &entry.file_name().to_string_lossy()) && !runs(&entry.path()) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// [`sweep`] for this process's own executable, at the start of the TUI and of
/// the daemon, and of the desktop app, and for the console files beside it.
/// Only Windows sets files aside.
pub fn sweep_running() {
    if cfg!(windows)
        && let Ok(exe) = std::env::current_exe()
    {
        sweep(&exe);
        for name in [CONPTY_DLL, CONSOLE_EXE] {
            sweep(&exe.with_file_name(name));
        }
    }
}

/// The name of the temporary file an upgrade of `name` writes beside it. On
/// Windows it ends in `.exe`, since it is run for its `--version`.
pub fn temp_name(name: &str, pid: u32, windows: bool) -> PathBuf {
    PathBuf::from(if windows {
        format!(".{}.upgrade-{pid}.exe", stem(name))
    } else {
        format!(".{name}.upgrade-{pid}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replace_001_the_old_file_is_set_aside_and_the_new_one_takes_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("deck.exe"), b"old").unwrap();
        std::fs::write(path("new"), b"new").unwrap();
        swap_aside(
            &path("new"),
            &path("deck.exe"),
            &path("aside.exe"),
            &rename_retrying,
        )
        .unwrap();
        assert_eq!(std::fs::read(path("deck.exe")).unwrap(), b"new");
        assert_eq!(std::fs::read(path("aside.exe")).unwrap(), b"old");
        assert_eq!(names(dir.path()), ["aside.exe", "deck.exe"]);
    }

    #[test]
    fn replace_002_a_failed_move_puts_the_old_file_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("deck.exe"), b"old").unwrap();
        swap_aside(
            &path("missing"),
            &path("deck.exe"),
            &path("aside.exe"),
            &rename_retrying,
        )
        .unwrap_err();
        assert_eq!(std::fs::read(path("deck.exe")).unwrap(), b"old");
        assert_eq!(names(dir.path()), ["deck.exe"]);
    }

    /// Scenario: the new file cannot be moved in and the old one cannot be
    /// moved back. The old version survives under its set-aside name, and the
    /// error names that file and the name to give it.
    #[test]
    fn replace_003_a_failed_rollback_says_where_the_old_version_is() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("deck.exe"), b"old").unwrap();
        let target = path("deck.exe");
        let error = swap_aside(
            &path("new"),
            &target,
            &path("aside.exe"),
            &|from: &Path, to: &Path| {
                if to == target {
                    Err(io::Error::other("refused"))
                } else {
                    std::fs::rename(from, to)
                }
            },
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("aside.exe: rename it to deck.exe"),
            "{error}"
        );
        assert_eq!(std::fs::read(path("aside.exe")).unwrap(), b"old");
        sweep(&target);
        assert_eq!(
            names(dir.path()),
            ["aside.exe"],
            "the only copy left is never swept"
        );
    }

    #[test]
    fn replace_004_the_sweep_removes_only_files_an_upgrade_of_this_name_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let aside = aside_name("dot-agent-deck.exe").unwrap();
        assert!(aside.starts_with("dot-agent-deck.old-") && aside.ends_with(".exe"));
        let kept = [
            "dot-agent-deck.old-mine.exe",
            "dot-agent-deck.old-0123456789abcdef.txt",
            "other.old-0123456789abcdef.exe",
        ];
        for name in kept.iter().copied().chain([aside.as_str()]) {
            std::fs::write(path(name), b"x").unwrap();
        }
        let target = path("dot-agent-deck.exe");

        sweep(&target);
        assert!(path(&aside).exists(), "nothing is swept without a target");

        std::fs::write(&target, b"new").unwrap();
        sweep(&target);
        assert!(!path(&aside).exists());
        for name in kept {
            assert!(path(name).exists(), "{name}");
        }
    }

    #[test]
    fn replace_005_the_temporary_file_can_be_run_on_windows() {
        assert_eq!(
            temp_name("dot-agent-deck.EXE", 7, true),
            Path::new(".dot-agent-deck.upgrade-7.exe")
        );
        assert_eq!(
            temp_name("dot-agent-deck", 7, false),
            Path::new(".dot-agent-deck.upgrade-7")
        );
        assert_eq!(stem("é.x"), "é.x");
    }

    /// Set in the copy of this test binary that
    /// `replace_006_a_running_exe_is_replaced_and_rolled_back` starts: the
    /// process waits for a line, then prints its own `current_exe`.
    #[cfg(windows)]
    const RUNNING_COPY: &str = "DOT_AGENT_DECK_REPLACE_RUNNING_COPY";

    /// Scenario: a copy of this test binary is started from a temporary folder
    /// and, while it runs, upgraded twice: first with a replacement that is
    /// missing, which leaves the running file in place, then with a real one,
    /// which takes its name while the process keeps running. By then the file
    /// has a second name elsewhere, as the daemon's program has. The process still
    /// reports its original path as its own executable, which is what the
    /// Task Scheduler supervisor and the daemon start their successor from.
    /// Once it ends, the next sweep removes the file that was set aside.
    #[cfg(windows)]
    #[test]
    fn replace_006_a_running_exe_is_replaced_and_rolled_back() {
        use std::io::{BufRead, Write};
        use std::process::{Command, Stdio};

        if std::env::var_os(RUNNING_COPY).is_some() {
            println!("\nready");
            std::io::stdin()
                .lock()
                .read_line(&mut String::new())
                .unwrap();
            println!("\nexe={}", std::env::current_exe().unwrap().display());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("dot-agent-deck.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &target).unwrap();
        let old_len = std::fs::metadata(&target).unwrap().len();
        let mut child = Command::new(&target)
            .args([
                "--exact",
                "self_upgrade::replace_running::tests::replace_006_a_running_exe_is_replaced_and_rolled_back",
                "--nocapture",
            ])
            .env(RUNNING_COPY, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(
            lines.by_ref().any(|line| line.unwrap() == "ready"),
            "the copy never started"
        );

        let new = dir.path().join("new.exe");
        std::fs::write(&new, b"new").unwrap();
        assert!(
            std::fs::rename(&new, &target).is_err_and(|e| is_busy(&e)),
            "Windows overwrote a running executable, so setting it aside is not needed"
        );
        std::fs::remove_file(&new).unwrap();
        let shims = tempfile::tempdir().unwrap();
        std::fs::hard_link(&target, shims.path().join("claude.exe")).unwrap();

        // The move into place fails: the running file is back at its name.
        let aside = dir.path().join(aside_name("dot-agent-deck.exe").unwrap());
        swap_aside(&new, &target, &aside, &rename_retrying).unwrap_err();
        assert_eq!(std::fs::metadata(&target).unwrap().len(), old_len);
        assert_eq!(names(dir.path()), ["dot-agent-deck.exe"]);

        std::fs::write(&new, b"new").unwrap();
        place(&new, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(names(dir.path()).len(), 2, "{:?}", names(dir.path()));
        sweep(&target);
        assert_eq!(
            names(dir.path()).len(),
            2,
            "a running file that was set aside is kept"
        );

        child.stdin.take().unwrap().write_all(b"\n").unwrap();
        // Read to the end: the copy still prints its test summary, and fails
        // when its output is closed under it.
        let output: Vec<String> = lines.map(|line| line.unwrap()).collect();
        let exe = output.iter().find_map(|line| line.strip_prefix("exe="));
        assert_eq!(exe, target.to_str());
        assert!(child.wait().unwrap().success());

        let gone = (0..100).any(|_| {
            sweep(&target);
            names(dir.path()) == ["dot-agent-deck.exe"] || {
                std::thread::sleep(Duration::from_millis(50));
                false
            }
        });
        assert!(gone, "{:?}", names(dir.path()));
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }
}
