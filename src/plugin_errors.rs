//! Where the errors of a command an agent's plugin runs go (PRD #2828).
//!
//! OpenCode's and Pi's plugins run `dot-agent-deck inbox wait --stream` for as
//! long as the agent runs. Its stderr used to be the agent's own, so an error
//! was drawn over the agent's screen. The plugins now give it none and name a
//! log in [`STDERR_LOG_ENV`], and the command points its stderr at that file in
//! the deck's state directory before it does anything else, so that a rejected
//! argument and a panic reach it too.

use std::fs::File;
use std::path::Path;

/// Names the log, a file in the deck's state directory. Set by
/// `src/inbox_receiver.js`.
pub const STDERR_LOG_ENV: &str = "DOT_AGENT_DECK_STDERR_LOG";

/// The log starts over once it is larger than this: a watcher that cannot run
/// is started again every half minute and says the same each time.
const MAX_LEN: u64 = 256 * 1024;

/// Point this process's stderr at the log [`STDERR_LOG_ENV`] names. Without
/// one, or when it cannot be opened, stderr stays as it is.
pub fn redirect_if_asked() {
    let Some(name) = std::env::var_os(STDERR_LOG_ENV) else {
        return;
    };
    let dir = crate::platform::paths::state_dir();
    if let Some(log) = open_log(&dir, Path::new(&name)) {
        point_stderr_at(log);
    }
}

/// The log `name` in `dir`, opened to append. `name` is a bare file name;
/// anything with a folder in it is refused.
fn open_log(dir: &Path, name: &Path) -> Option<File> {
    if Path::new(name.file_name()?) != name {
        return None;
    }
    let path = dir.join(name);
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > MAX_LEN) {
        // Through a handle of its own: Windows does not let one opened to
        // append shorten the file. A log that stays long is still a log.
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path);
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).ok()
}

#[cfg(unix)]
fn point_stderr_at(log: File) {
    use std::os::fd::AsRawFd as _;
    // SAFETY: both are open descriptors of this process; `dup2` leaves stderr
    // as it was when it fails, and `log` is closed here either way.
    unsafe { libc::dup2(log.as_raw_fd(), libc::STDERR_FILENO) };
}

#[cfg(windows)]
fn point_stderr_at(log: File) {
    use std::os::windows::io::IntoRawHandle as _;
    use windows_sys::Win32::System::Console::{STD_ERROR_HANDLE, SetStdHandle};
    // SAFETY: an open handle this process keeps for as long as it runs; the
    // standard library looks stderr up at each write.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, log.into_raw_handle().cast()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn the_log_is_appended_to_and_starts_over_when_it_is_too_long() {
        let dir = crate::test_temp::tempdir().unwrap();
        let name = Path::new("plugin-errors.log");
        let path = dir.path().join(name);
        for text in ["one\n", "two\n"] {
            let mut log = open_log(dir.path(), name).unwrap();
            log.write_all(text.as_bytes()).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");

        std::fs::write(&path, vec![b'x'; MAX_LEN as usize + 1]).unwrap();
        let mut log = open_log(dir.path(), name).unwrap();
        log.write_all(b"three\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three\n");
    }

    #[test]
    fn only_a_file_of_the_state_directory_is_opened() {
        let dir = crate::test_temp::tempdir().unwrap();
        let inner = dir.path().join("state");
        std::fs::create_dir(&inner).unwrap();
        let absolute = dir.path().join("elsewhere.log");
        for name in [Path::new("../elsewhere.log"), &absolute, Path::new("")] {
            assert!(open_log(&inner, name).is_none(), "{name:?}");
        }
        assert!(!absolute.exists());
    }
}
