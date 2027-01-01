//! `DOT_AGENT_DECK_BIN` for hooks that no POSIX shell starts (PRD #1497, PRD
//! #164).
//!
//! On macOS and Linux the deck's hook commands open with a `/bin/sh` wrapper
//! that runs the program the variable names. On Windows there is no such
//! wrapper: Claude Code starts the installed `dot-agent-deck.exe` directly and
//! Codex starts it through `cmd.exe`. So the installed binary does the hand-over
//! itself, before anything else its `hook` and `inbox wait` commands do there.
//! OpenCode's plugin and Pi's extension read the variable before they start
//! anything, so the binary they run is already the named one.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::platform::paths::DOT_AGENT_DECK_BIN;

/// On Windows, run the program [`DOT_AGENT_DECK_BIN`] names with this
/// process's arguments, stdin and output, and answer its exit code. `None`
/// when this process is the one to do the work: anywhere else than Windows, or
/// with the variable unset, not absolute, or naming this binary.
pub fn run_named_binary() -> Option<ExitCode> {
    if !cfg!(windows) {
        return None;
    }
    let named = binary_to_run(
        std::env::var_os(DOT_AGENT_DECK_BIN).as_deref(),
        std::env::current_exe().ok().as_deref(),
    )?;
    let status = std::process::Command::new(&named)
        .args(std::env::args_os().skip(1))
        // The named binary does the work itself, however it compares with the
        // path in the variable: it never hands over a second time.
        .env_remove(DOT_AGENT_DECK_BIN)
        .status();
    Some(match status {
        // The waiter's 2 is what wakes a Claude Code session, so the code
        // matters. A crash has one no exit byte holds, and reads as 1.
        Ok(status) => ExitCode::from(
            status
                .code()
                .and_then(|c| u8::try_from(c).ok())
                .unwrap_or(1),
        ),
        Err(e) => {
            eprintln!(
                "{DOT_AGENT_DECK_BIN} names {}, which could not be started: {e}",
                named.display()
            );
            ExitCode::FAILURE
        }
    })
}

/// The program to hand over to, when `value` is an absolute path to another
/// file than `current`. A bare or relative value is ignored, as everywhere the
/// variable is read: it would be looked up from the agent's `PATH` or folder.
fn binary_to_run(value: Option<&OsStr>, current: Option<&Path>) -> Option<PathBuf> {
    let named = Path::new(value?);
    if !named.is_absolute() {
        return None;
    }
    let same = |current: &Path| match (named.canonicalize(), current.canonicalize()) {
        (Ok(named), Ok(current)) => named == current,
        _ => named == current,
    };
    (!current.is_some_and(same)).then(|| named.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_absolute_path_to_another_binary_is_handed_over_to() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (this, other) = (dir.path().join("this"), dir.path().join("other"));
        std::fs::write(&this, b"x").unwrap();
        std::fs::write(&other, b"x").unwrap();
        let run = |value: &OsStr| binary_to_run(Some(value), Some(&this));

        assert_eq!(run(other.as_os_str()), Some(other.clone()));
        assert_eq!(run(this.as_os_str()), None);
        let around = dir.path().join(".").join("this");
        assert_eq!(
            run(around.as_os_str()),
            None,
            "another spelling of this one"
        );
        for ignored in ["", "other", "./other", "bin/other"] {
            assert_eq!(run(OsStr::new(ignored)), None, "{ignored:?}");
        }
        assert_eq!(binary_to_run(None, Some(&this)), None);
        assert_eq!(binary_to_run(Some(other.as_os_str()), None), Some(other));
    }
}
