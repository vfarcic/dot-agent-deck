//! Issue #2468: the log a daemon writes when nobody asked for one.
//!
//! `daemon serve` without `DOT_AGENT_DECK_LOG` appends to [`FILE_NAME`] in its
//! owner-only state directory, so a message that was held overnight still has
//! its reason in the morning. The variable, when set, replaces this log.
//!
//! **What it holds.** Two kinds of line:
//!
//! - the doorbell's own account in full ([`FULL_TARGETS`], `INFO` and above):
//!   why it holds, what a try ended in, which release a pane's agent showed.
//!   Those callsites log ids, fixed words and counts, never what a message
//!   says or what is on a screen. **A field added under one of those targets
//!   is written to every user's disk: keep it to the same kinds.**
//! - every other warning and error of the deck's as its callsite alone: the
//!   level, the target, the source file and line, and the names of its fields.
//!   Their text and values can hold anything the daemon was handling, so they
//!   are left out here for the reason `telemetry::logs` leaves them out.
//!
//! `RUST_LOG` does not change either: it is often exported by a shell for
//! other programs, and this log's contents are a promise.
//!
//! **What bounds it.** The file is renamed to `<name>.1`, over the one before,
//! when the next line would take it past [`MAX_BYTES`], and one line is cut at
//! [`MAX_LINE_BYTES`], so the two files stay within twice [`MAX_BYTES`]. A
//! line that can be neither rotated for nor written is dropped, as is one that
//! would wait on another daemon's lock ([`LOCK_WAIT`]).
//!
//! The writer is synchronous and starts no thread: it is installed in the
//! single-threaded window `daemon serve` changes its environment in (PRD #170).

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::level_filters::LevelFilter;
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::format::{Format, Writer};
use tracing_subscriber::fmt::{FmtContext, FormatEvent, FormatFields};
use tracing_subscriber::layer::Layer;
use tracing_subscriber::registry::LookupSpan;

/// The log's name in the state directory. Not `daemon.log`, which is where a
/// detached daemon's stdout and stderr go and cannot be rotated under it.
pub const FILE_NAME: &str = "daemon-events.log";

/// The most one of the two files holds.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;

/// The most one line holds.
pub const MAX_LINE_BYTES: usize = 8 * 1024;

/// This module's own target, for the line a daemon starts the log with.
pub const TARGET: &str = "daemon_log";

/// The targets written in full. See the module docs before adding one.
const FULL_TARGETS: [&str; 5] = [
    TARGET,
    "doorbell",
    "dot_agent_deck::doorbell",
    "pane_release",
    "pane_input_mode",
];

/// The log's path under `state_dir`.
pub fn path_in(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE_NAME)
}

/// A file of at most `max` bytes and the one before it.
#[derive(Debug)]
struct RotatingFile {
    path: PathBuf,
    max: u64,
    file: File,
}

/// How long a line waits for other daemons' to be written, in all its turns.
const LOCK_WAIT: Duration = Duration::from_millis(50);

/// Open the log at `path`, made if it is not there, for this user alone. A
/// link, and a file that cannot be kept from other accounts, are refused.
fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    // Read as well: Windows does not lock a file opened only to append.
    options.create(true).append(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Nobody else can write to the directory; a link there is refused all
        // the same, as `daemon.log`'s opener does, and a pipe is not waited
        // on.
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_WRITE_DATA,
            WRITE_DAC,
        };
        // What `append` and `read` ask for, and the right `keep_private` needs.
        // Without `FILE_WRITE_DATA`, which would put a line where this handle
        // stands and not at the end, over another daemon's.
        options
            .access_mode(FILE_GENERIC_READ | (FILE_GENERIC_WRITE & !FILE_WRITE_DATA) | WRITE_DAC)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("a link, not a regular file"));
        }
        keep_private(&file)?;
    }
    Ok(file)
}

/// Leave `file` to this user alone, or refuse it. A new one takes the state
/// directory's entry, but one that was there can have permissions of its own,
/// which that directory's do not replace.
///
/// One the computer's administrators own is this user's too: a daemon that ran
/// as administrator made it.
#[cfg(windows)]
fn keep_private(file: &File) -> io::Result<()> {
    use crate::platform::fsperm;
    use std::os::windows::io::AsRawHandle;
    let handle = file.as_raw_handle();
    fsperm::verify_owner_is_user_or_administrators(handle).map_err(io::Error::other)?;
    if fsperm::verify_dacl_owner_only(handle).is_err() {
        fsperm::set_file_owner_only(file)?;
        fsperm::verify_dacl_owner_only(handle).map_err(io::Error::other)?;
    }
    Ok(())
}

/// What tells a file from another that took its name.
fn identity(file: &File) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok().map(|meta| (meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        crate::platform::held_dir::file_identity(file)
    }
}

/// [`identity`] of the file at `path`, which is not made by asking. Of a link
/// it is the link's own, so never that of a file [`open`] accepted.
fn named(path: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path).ok()?;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        identity(&options.open(path).ok()?)
    }
}

/// Lock `file` against the other daemons on this state directory. Not for
/// longer than until `deadline`, so a stopped one never stops this one: `false`
/// then. A filesystem without locks counts as locked.
fn lock(file: &File, deadline: Instant) -> bool {
    loop {
        match file.try_lock() {
            Ok(()) | Err(TryLockError::Error(_)) => return true,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(TryLockError::WouldBlock) => return false,
        }
    }
}

impl RotatingFile {
    fn open(path: PathBuf, max: u64) -> io::Result<Self> {
        // The path is looked up again for each line, and a Windows daemon
        // leaves the folder it was started in once this is open
        // (`project_resolve::leave_startup_folder`).
        let path = std::path::absolute(path)?;
        let file = open(&path)?;
        Ok(RotatingFile { path, max, file })
    }

    /// Whether the open file is still the one at the path: another daemon on
    /// the same state directory may have rotated it, or a person removed it.
    fn is_current(&self) -> bool {
        named(&self.path).is_some_and(|id| Some(id) == identity(&self.file))
    }

    fn line(&mut self, line: &[u8]) -> io::Result<()> {
        let cut;
        let line = if line.len() > MAX_LINE_BYTES {
            cut = [&line[..MAX_LINE_BYTES - 1], b"\n"].concat();
            &cut[..]
        } else {
            line
        };
        // A few turns are enough, as each needs another rotation.
        let deadline = Instant::now() + LOCK_WAIT;
        for _ in 0..4 {
            if self.turn(line, deadline)? {
                return Ok(());
            }
        }
        Err(io::ErrorKind::WouldBlock.into())
    }

    /// Lock the open file and write `line` to it: whether it was written. It
    /// is not when the file is no longer the one at the path, or was full and
    /// has been rotated. The one at the path is open then, and not locked, so
    /// another daemon may fill it first: it takes a turn of its own.
    fn turn(&mut self, line: &[u8], deadline: Instant) -> io::Result<bool> {
        if !lock(&self.file, deadline) {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        // Asked with the lock held: it says who may rotate this file only
        // while the file is still the one at the path.
        let written = if self.is_current() {
            self.append(line)
        } else {
            Ok(false)
        };
        let _ = self.file.unlock();
        if !matches!(written, Ok(true)) {
            self.file = open(&self.path)?;
        }
        written
    }

    /// With the file locked, write `line`, or rotate the file when the line
    /// does not fit: whether it was written.
    fn append(&mut self, line: &[u8]) -> io::Result<bool> {
        let held = self.file.metadata()?.len();
        if held > 0 && held + line.len() as u64 > self.max {
            let mut previous = self.path.clone().into_os_string();
            previous.push(".1");
            std::fs::rename(&self.path, previous)?;
            return Ok(false);
        }
        self.file.write_all(line)?;
        Ok(true)
    }
}

/// The log as the writer its layer asks for each event.
#[derive(Debug, Clone)]
struct Log(Arc<Mutex<RotatingFile>>);

impl Write for Log {
    /// One call is one line: the formatter hands each event over whole. A line
    /// that could not be written is dropped, and the daemon goes on.
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).line(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether this log takes the event at all. Spans are left out: their fields
/// would be printed with the events inside them.
fn takes(meta: &Metadata<'_>) -> bool {
    let most = if FULL_TARGETS.contains(&meta.target()) {
        Level::INFO
    } else if meta.target().starts_with("dot_agent_deck") {
        Level::WARN
    } else {
        Level::ERROR
    };
    meta.is_event() && *meta.level() <= most
}

/// Writes an event of [`FULL_TARGETS`] whole, and of any other its callsite
/// and nothing it was logged with.
struct Line(Format);

impl<S, N> FormatEvent<S, N> for Line
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    N: for<'a> FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &Event<'_>,
    ) -> std::fmt::Result {
        let meta = event.metadata();
        if FULL_TARGETS.contains(&meta.target()) {
            return self.0.format_event(ctx, writer, event);
        }
        let fields: Vec<&str> = meta.fields().iter().map(|f| f.name()).collect();
        writeln!(
            writer,
            "{} {:>5} {}: at {}:{} (text not kept; fields: {})",
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            meta.level(),
            meta.target(),
            meta.file().unwrap_or("?"),
            meta.line().unwrap_or(0),
            fields.join(", "),
        )
    }
}

/// The layer that writes the log at `path`, whose directory must exist.
///
/// One layer with one filter: of two filtered layers joined with `and_then`
/// straight on a `Registry`, tracing-subscriber counts only the outer one's
/// level, which turned the doorbell's `INFO` off.
pub fn layer<S>(path: PathBuf) -> io::Result<impl Layer<S>>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    let log = Log(Arc::new(Mutex::new(RotatingFile::open(path, MAX_BYTES)?)));
    Ok(tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .event_format(Line(tracing_subscriber::fmt::format()))
        .with_writer(move || log.clone())
        .with_filter(filter_fn(takes).with_max_level_hint(LevelFilter::INFO)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::layer::SubscriberExt as _;

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// The doorbell's lines are written whole; any other warning leaves only
    /// its callsite, so neither its text nor a value reaches the disk; and an
    /// `INFO` line from elsewhere is not written.
    #[test]
    fn only_the_doorbells_lines_keep_their_text() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let subscriber = tracing_subscriber::registry().with(layer(path.clone()).unwrap());
        let capture = crate::test_isolation::capture_tracing_on_this_thread(subscriber);
        let span = tracing::error_span!(target: "doorbell", "turn", body = "SECRET-SPAN").entered();
        tracing::info!(target: "dot_agent_deck::doorbell", cause = "scanner_geometry", "doorbell hold");
        tracing::warn!(target: "dot_agent_deck::daemon", body = "SECRET-VALUE", "SECRET-TEXT {}", 1);
        tracing::error!(target: "some_library", "SECRET-LIBRARY");
        tracing::info!(target: "dot_agent_deck::daemon", "SECRET-INFO");
        tracing::debug!(target: "doorbell", "SECRET-DEBUG");
        tracing::info!(target: "dot_agent_deck::doorbell_other", "SECRET-NEIGHBOUR");
        drop(span);
        drop(capture);
        let log = read(&path);
        assert_eq!(log.lines().count(), 3, "{log}");
        assert!(
            log.contains("doorbell hold") && log.contains("scanner_geometry"),
            "{log}"
        );
        assert!(!log.contains("SECRET"), "{log}");
        assert!(
            log.contains(&format!("WARN dot_agent_deck::daemon: at {}:", file!())),
            "{log}"
        );
        assert!(log.contains("fields: message, body"), "{log}");
        assert!(log.contains("ERROR some_library: at "), "{log}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    /// However much is logged, the two files stay within twice the bound, the
    /// newest line is kept, and one huge line is cut.
    #[test]
    fn the_log_never_grows_past_its_bound() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let max = 4 * MAX_LINE_BYTES as u64;
        let mut log = Log(Arc::new(Mutex::new(
            RotatingFile::open(path.clone(), max).unwrap(),
        )));
        for n in 0..2000 {
            let line = format!("line {n} {}\n", "x".repeat(100));
            log.write_all(line.as_bytes()).unwrap();
        }
        log.write_all(&vec![b'y'; 1024 * 1024]).unwrap();
        log.write_all(b"newest\n").unwrap();
        let files: Vec<u64> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .collect();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|len| *len <= max), "{files:?} over {max}");
        assert!(read(&path).ends_with("y\nnewest\n"));
    }

    /// Two daemons on one state directory: once one has rotated the file, the
    /// other goes on in the new one instead of growing the old one. A file a
    /// person removed is made again.
    #[test]
    fn a_file_rotated_or_removed_by_another_is_opened_again() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let mut one = RotatingFile::open(path.clone(), 20).unwrap();
        let mut two = RotatingFile::open(path.clone(), 20).unwrap();
        one.line(b"one: first line\n").unwrap();
        one.line(b"one: second\n").unwrap();
        two.line(b"two\n").unwrap();
        assert_eq!(read(&path), "one: second\ntwo\n");
        std::fs::remove_file(&path).unwrap();
        two.line(b"again\n").unwrap();
        assert_eq!(read(&path), "again\n");
    }

    /// A daemon that has just rotated finds the fresh file filled by another
    /// before it writes: it rotates again, and does not write past the bound.
    #[test]
    fn a_fresh_file_filled_by_another_daemon_is_not_written_past_its_bound() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let mut one = RotatingFile::open(path.clone(), 20).unwrap();
        let mut other = RotatingFile::open(path.clone(), 20).unwrap();
        one.line(b"first 789\n").unwrap();
        one.line(b"second 89\n").unwrap();
        let deadline = Instant::now() + LOCK_WAIT;
        assert!(!one.turn(b"third 789\n", deadline).unwrap(), "only rotates");
        other.line(b"other 1 9\n").unwrap();
        other.line(b"other 2 9\n").unwrap();
        assert!(!one.turn(b"third 789\n", deadline).unwrap(), "full again");
        assert!(one.turn(b"third 789\n", deadline).unwrap());
        assert_eq!(read(&path), "third 789\n");
        let archive = dir.path().join(format!("{FILE_NAME}.1"));
        assert_eq!(read(&archive), "other 1 9\nother 2 9\n");
    }

    /// A turn whose line has waited out its time gives up on a locked file at
    /// once, and the line is dropped.
    #[test]
    fn a_later_turn_gets_no_new_wait_for_a_locked_file() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let mut log = RotatingFile::open(path.clone(), 20).unwrap();
        let other = open(&path).unwrap();
        assert!(lock(&other, Instant::now()));
        let late = log.turn(b"late\n", Instant::now());
        assert_eq!(late.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        assert!(log.line(b"late\n").is_err());
        other.unlock().unwrap();
        log.line(b"on time\n").unwrap();
        assert_eq!(read(&path), "on time\n");
    }

    /// Two daemons filling one log at once: each rotation keeps a full file as
    /// the previous one, never the fresh one the other has just started.
    #[test]
    fn two_daemons_rotating_at_once_keep_a_full_archive() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let archive = dir.path().join(format!("{FILE_NAME}.1"));
        const MAX: u64 = 2000;
        std::thread::scope(|scope| {
            for writer in ["a", "b"] {
                let mut log = RotatingFile::open(path.clone(), MAX).unwrap();
                scope.spawn(move || {
                    for n in 0..1000 {
                        let _ =
                            log.line(format!("{writer} {n:04} {}\n", "x".repeat(92)).as_bytes());
                    }
                });
            }
            for _ in 0..200 {
                if let Ok(meta) = std::fs::metadata(&archive) {
                    // One line is 100 bytes, so a full file is within one.
                    assert!(
                        meta.len() > MAX - 100 && meta.len() <= MAX,
                        "{}",
                        meta.len()
                    );
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        assert!(std::fs::metadata(&path).unwrap().len() <= MAX);
        assert!(read(&archive).lines().all(|line| line.len() == 99));
    }

    /// A relative state directory: the log keeps to the file it opened when the
    /// daemon goes on to work in another folder.
    #[cfg(unix)]
    #[test]
    fn a_relative_path_is_fixed_when_the_log_is_opened() {
        let dir = crate::test_temp::tempdir().unwrap();
        let here = std::env::current_dir().unwrap();
        let mut relative: PathBuf = here.components().skip(1).map(|_| "..").collect();
        relative.push(path_in(dir.path()).strip_prefix("/").unwrap());
        assert!(relative.is_relative());
        let mut log = RotatingFile::open(relative, 20).unwrap();
        assert!(log.path.is_absolute(), "{}", log.path.display());
        log.line(b"kept\n").unwrap();
        assert_eq!(read(&path_in(dir.path())), "kept\n");
    }

    /// A link where the log should be is refused, both when a daemon starts
    /// and when the link takes the log's place later: nothing is written to
    /// the file it leads to, and whoever logs is told of no failure.
    #[test]
    fn a_link_at_the_path_is_refused_and_its_target_left_alone() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let target = dir.path().join("target");
        std::fs::write(&target, "mine\n").unwrap();
        if !crate::test_links::symlink_file(&target, &path) {
            return;
        }
        assert!(layer::<tracing_subscriber::Registry>(path.clone()).is_err());

        std::fs::remove_file(&path).unwrap();
        let file = RotatingFile::open(path.clone(), MAX_BYTES).unwrap();
        let mut log = Log(Arc::new(Mutex::new(file)));
        log.write_all(b"kept\n").unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(crate::test_links::symlink_file(&target, &path));
        log.write_all(b"dropped\n").unwrap();
        assert_eq!(read(&target), "mine\n");

        std::fs::remove_file(&path).unwrap();
        log.write_all(b"again\n").unwrap();
        assert_eq!(read(&path), "again\n");
    }

    /// A log that other accounts may read, by permissions of its own, is taken
    /// from them before a line is written, also when it takes the log's place
    /// while the daemon runs. What it held stays.
    #[cfg(windows)]
    #[test]
    fn a_log_others_may_read_is_made_private_before_it_is_written() {
        let others = |path: &Path| {
            crate::platform::fsperm::others_can_open(&File::open(path).expect("open the log"))
        };
        let shared = |path: &Path, text: &str| {
            std::fs::write(path, text).unwrap();
            let icacls = crate::platform::exe_lookup::system_program("icacls.exe").unwrap();
            // Everyone who may log on can read it, and it takes nothing from
            // its folder any more.
            for change in [["/grant", "*S-1-5-32-545:(R)"], ["/inheritance:d", "/q"]] {
                let out = std::process::Command::new(&icacls)
                    .arg(path)
                    .args(change)
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{out:?}");
            }
            let why = others(path).expect("others can read it");
            assert!(why.contains("grants access to"), "{why}");
        };
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        shared(&path, "old\n");
        let mut log = RotatingFile::open(path.clone(), MAX_BYTES).unwrap();
        assert_eq!(others(&path), None, "before the first line");
        log.line(b"new\n").unwrap();
        assert_eq!(read(&path), "old\nnew\n");

        std::fs::remove_file(&path).unwrap();
        log.line(b"made again\n").unwrap();
        assert_eq!(others(&path), None, "a new file");

        let other = dir.path().join("other");
        shared(&other, "put here\n");
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&other, &path).unwrap();
        log.line(b"later\n").unwrap();
        assert_eq!(others(&path), None, "opened again");
        assert_eq!(read(&path), "put here\nlater\n");

        let mut small = RotatingFile::open(path.clone(), 20).unwrap();
        small.line(b"after a rotation\n").unwrap();
        assert_eq!(others(&path), None, "rotated");
        assert_eq!(read(&path), "after a rotation\n");
    }

    /// A pipe or a folder where the log should be is refused at once.
    #[cfg(unix)]
    #[test]
    fn a_pipe_at_the_path_is_refused_without_waiting() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = path_in(dir.path());
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: `name` is a NUL-terminated path that lives for the call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(open(&path).is_err());
    }
}
