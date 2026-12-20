//! PRD #1790 stage 1: the task a dispatched unit was given, saved beside its
//! worktree so a later stage can hand it back after a daemon restart.
//!
//! The daemon writes `<worktree>/.dot-agent-deck/dispatch-task-<work id>.md`
//! when it dispatches a unit, for `dot-agent-deck dispatch`
//! ([`crate::dispatch::handle_dispatch`]), holding the task text exactly as
//! the dispatcher gave it. The work id is the unit's work in the journal, so a reader
//! joins the file to the journal by name. The text itself never goes into
//! the journal.
//!
//! What [`save`] guarantees, and only when it answers `Ok`:
//!
//! - **By owner and mode bits, no other account can write the worktree
//!   root or redirect its path** (Unix; an ACL is not seen). Before it
//!   creates or changes anything, the save refuses a worktree root that is
//!   owned by another account, writable by other, or writable by a group
//!   that is not this account's private group
//!   ([`crate::orchestrator_context::project_root_refusal`]); a worktree
//!   path that another account could make name a different directory
//!   ([`crate::orchestrator_context::resolve_trusted_dir_path`], below); and
//!   a worktree that is not a git checkout. That is the trust boundary the
//!   rest relies on: git below is asked by pathname, and an account that
//!   could rename entries of the worktree root could swap `.dot-agent-deck`
//!   for another directory while git looks and put it back before the file
//!   is created; one that could rename entries of any directory above it
//!   could do the same to the whole worktree. Such an account can already
//!   change the worktree's source, or move it, so the save does not try to
//!   bind git's lookup to the directory it holds; it refuses a worktree
//!   where another account has that access.
//! - **The path check** resolves the worktree's path as the kernel does,
//!   from `/`, following each symlink, and judges every directory and
//!   symlink on the way, `/` included, the way OpenSSH's `StrictModes` does:
//!   each is owned by this account or root; a directory another account
//!   can write (other write, or group write for a group that is not this
//!   account's private group) has the sticky bit, and the entry below it on
//!   the path is owned by this account, since the sticky bit only stops an
//!   account renaming entries it does not own. So a worktree under `/tmp`
//!   (`1777`, root's) in a directory of this account's own is accepted, and
//!   one in a non-sticky `0777` directory, or reached through a symlink
//!   placed in one, is refused. The resolved path, which goes through no
//!   symlink, must name the worktree root the save holds open, and is where
//!   git runs.
//! - **The directory is the one it checked.** `.dot-agent-deck` is opened
//!   once, without following a symlink, owned by this account and with group
//!   and other write cleared on the held descriptor (or refused)
//!   ([`crate::orchestrator_context::open_held_context_dir`]); every file
//!   below is created relative to that descriptor. A save refused for its
//!   worktree root, or because the worktree is not a git checkout, has not
//!   created or re-permissioned it.
//! - **Git ignores the file, as git itself reports it, before any task byte
//!   exists.** It adds `.dot-agent-deck/` to the clone's `info/exclude`
//!   (issue #329's mechanism) and, when `.dot-agent-deck/` holds no
//!   `.gitignore`, creates one containing `*`, which a negation in a tracked
//!   `.gitignore` above it cannot override; an existing `.gitignore` there is
//!   never changed, and one that is not a regular file is refused, as is
//!   (Unix) one owned by another account or writable by other or by a group
//!   that is not this account's private group, since such an account could
//!   re-include the task between git's verdict and the file's creation. Then it
//!   asks git (`git check-ignore -q`, whose exit status is the verdict:
//!   0 ignored, 1 not; and `git ls-files --error-unmatch`: 0 tracked, 1 not)
//!   whether the task's path is ignored and untracked, and writes nothing
//!   when it is not, or when either answers anything else: a worktree whose
//!   own rules re-include the file gets no file and a warning. Each git call
//!   runs for at most [`GIT_DEADLINE`]; past it the call's process group is
//!   killed and the child reaped, and the save fails, so the dispatch goes
//!   on without a saved task. The held directory is then checked to still
//!   be the one at that path before the file is created. That holds for
//!   git's rules as they are at the save, not against a `.gitignore` edited
//!   afterwards.
//! - **Whole or absent.** The task is written to the temp name
//!   `.dispatch-task-<work id>.md.tmp` (created `O_EXCL`, owner-only),
//!   `fsync`ed, and only then given its final name, after which the
//!   directory is `fsync`ed. So the final name never holds a cut-off task,
//!   even after a crash mid-write; such a crash leaves only the temp file.
//! - **Never overwritten.** The final name is given by a rename that refuses
//!   an existing entry (`renameat2(RENAME_NOREPLACE)` on Linux, else `linkat`
//!   then `unlinkat` of the temp). Each dispatch mints a new work id, so a
//!   later dispatch into the same worktree writes a new file; a file already
//!   there for the same work id is kept and the save fails with a warning,
//!   never replaced.
//! - **Not swept.** The coordination sweep's age bound
//!   ([`crate::orchestrator_context::is_sweepable_coordination_name`]) and
//!   the inbox spill retention ([`crate::inbox_spills`], which removes only
//!   the `inbox-message-*` files it minted) both leave the published task
//!   alone. It goes with the worktree. A temp file left by a crashed save is
//!   the age sweep's ([`is_temp_file_name`]): it is never read as a task.
//!
//! Off Unix the worktree root's owner and mode are not judged and the
//! directory operations are path operations
//! ([`crate::orchestrator_context::HeldContextDir`]). [`read_saved`] does judge
//! there, by owner and access list, who could have changed what it reads.
//!
//! A reader that acts on a saved task opens it the same way (no symlink
//! followed, owned by the user, not writable by others); the work journal's
//! maintainer page lists what else a restore must check.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::orchestrator_context::{CONTEXT_DIR_NAME, HeldContextDir};
use crate::work_journal::WorkId;

/// The prefix of every saved task's file name.
const PREFIX: &str = "dispatch-task-";

/// The ignore file [`save`] creates in `.dot-agent-deck/` when there is none.
const IGNORE_FILE: &str = ".gitignore";

/// What that ignore file holds: everything in the directory, itself included.
const IGNORE_ALL: &str = "*\n";

/// How long one git call of a [`save`] may run before it is killed. Both
/// calls read a few small files and normally answer in milliseconds, so
/// reaching it means git is blocked (a FIFO among its inputs, a hung
/// filesystem), not slow.
pub const GIT_DEADLINE: Duration = Duration::from_secs(10);

/// The file name of `work`'s saved task: `dispatch-task-<work id>.md`.
pub fn file_name(work: &WorkId) -> String {
    format!("{PREFIX}{work}.md")
}

/// The name [`save`] writes `work`'s task under before publishing it as
/// [`file_name`]: `.dispatch-task-<work id>.md.tmp`.
fn temp_file_name(work: &WorkId) -> String {
    format!(".{}.tmp", file_name(work))
}

/// `name` is exactly a [`save`] temp file's name
/// (`.dispatch-task-<work id>.md.tmp`). The age sweep removes one left by a
/// save that died before publishing it
/// ([`crate::orchestrator_context::is_sweepable_coordination_name`]); the
/// published task is exempt.
pub fn is_temp_file_name(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(is_task_file_name)
}

/// `name` is named as a saved dispatch task ([`file_name`]).
pub fn is_task_file_name(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_suffix(".md"))
        .is_some_and(|work| WorkId::parse(work).is_some())
}

/// PRD #1790 stage 3: the most bytes a saved task [`read_saved`] reads.
pub const MAX_SAVED_TASK_BYTES: u64 = 1024 * 1024;

/// PRD #1790 stage 3: why [`read_saved`] gave no task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedTaskError {
    /// No file of that name (or no `.dot-agent-deck` directory).
    NotSaved,
    /// The directory or the file cannot be trusted: a symlink, not a regular
    /// file or directory, another account's, writable by others (the file:
    /// open to others at all), too large, or not text.
    Unsafe,
}

/// PRD #1790 stage 3: `work`'s saved task in `worktree`, read the way the
/// module docs say a reader must: `.dot-agent-deck` opened without following
/// a symlink, owned by this account and writable by no other (its private
/// group excepted); the file opened relative to that descriptor without
/// following a symlink, a regular file owned by this account with no group
/// or other permission bits, at most [`MAX_SAVED_TASK_BYTES`], and UTF-8.
/// Nothing is created or changed. On Windows owner and access list decide the
/// same.
#[cfg(unix)]
pub fn read_saved(worktree: &Path, work: &WorkId) -> Result<String, SavedTaskError> {
    use std::os::fd::AsFd as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(worktree)
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => SavedTaskError::NotSaved,
            _ => SavedTaskError::Unsafe,
        })?;
    read_saved_in(folder.as_fd(), work)
}

/// [`read_saved`] relative to `worktree`, a directory descriptor the caller
/// holds (a restore's verified folder, audit "later slices" 4), so nothing
/// on the folder's path is resolved again.
#[cfg(unix)]
pub fn read_saved_in(
    worktree: std::os::fd::BorrowedFd<'_>,
    work: &WorkId,
) -> Result<String, SavedTaskError> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
    use std::os::unix::fs::MetadataExt as _;

    let open_error = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => SavedTaskError::NotSaved,
        _ => SavedTaskError::Unsafe,
    };
    let context = std::ffi::CString::new(CONTEXT_DIR_NAME).map_err(|_| SavedTaskError::Unsafe)?;
    // SAFETY: a directory descriptor the caller holds and a NUL-terminated
    // name; the result is a fresh descriptor we take sole ownership of, or -1.
    let fd = unsafe {
        libc::openat(
            worktree.as_raw_fd(),
            context.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(open_error(io::Error::last_os_error()));
    }
    // SAFETY: `fd` was just returned by `openat` and is owned by nothing else.
    let dir = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let meta = dir.metadata().map_err(|_| SavedTaskError::Unsafe)?;
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    let private = if meta.mode() & 0o020 != 0 {
        crate::platform::paths::effective_private_group()
    } else {
        None
    };
    if !meta.is_dir()
        || crate::orchestrator_context::project_root_refusal(
            meta.uid(),
            meta.gid(),
            meta.mode() & 0o7777,
            euid,
            private,
        )
        .is_some()
    {
        return Err(SavedTaskError::Unsafe);
    }
    let name = std::ffi::CString::new(file_name(work)).map_err(|_| SavedTaskError::Unsafe)?;
    // SAFETY: a directory descriptor we hold and a NUL-terminated name; the
    // result is a fresh descriptor we take sole ownership of, or -1.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(open_error(io::Error::last_os_error()));
    }
    // SAFETY: `fd` was just returned by `openat` and is owned by nothing else.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let meta = file.metadata().map_err(|_| SavedTaskError::Unsafe)?;
    if !meta.file_type().is_file()
        || meta.uid() != euid
        || meta.mode() & 0o077 != 0
        || meta.len() > MAX_SAVED_TASK_BYTES
    {
        return Err(SavedTaskError::Unsafe);
    }
    read_text(file)
}

/// [`read_saved`] on Windows, by owner and access list. The folder is held
/// while its file is read, so it cannot be replaced meanwhile. A caller that
/// wants the same of `worktree` holds that one
/// ([`crate::project_resolve::VerifiedProjectDir`]).
#[cfg(windows)]
pub fn read_saved(worktree: &Path, work: &WorkId) -> Result<String, SavedTaskError> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

    use crate::platform::{fsperm, held_dir::HeldDir};

    let open_error = |e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => SavedTaskError::NotSaved,
        _ => SavedTaskError::Unsafe,
    };
    let dir = HeldDir::open(&worktree.join(CONTEXT_DIR_NAME)).map_err(open_error)?;
    if fsperm::others_can_change(dir.file()).is_some() {
        return Err(SavedTaskError::Unsafe);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        // A link itself, not what it leads to.
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(dir.path().join(file_name(work)))
        .map_err(open_error)?;
    let meta = file.metadata().map_err(|_| SavedTaskError::Unsafe)?;
    if !meta.file_type().is_file()
        || meta.len() > MAX_SAVED_TASK_BYTES
        || fsperm::others_can_open(&file).is_some()
    {
        return Err(SavedTaskError::Unsafe);
    }
    read_text(file)
}

/// What `file` holds, as a saved task: at most [`MAX_SAVED_TASK_BYTES`] of
/// UTF-8.
fn read_text(file: std::fs::File) -> Result<String, SavedTaskError> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    file.take(MAX_SAVED_TASK_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| SavedTaskError::Unsafe)?;
    if bytes.len() as u64 > MAX_SAVED_TASK_BYTES {
        return Err(SavedTaskError::Unsafe);
    }
    String::from_utf8(bytes).map_err(|_| SavedTaskError::Unsafe)
}

/// Save `task` as `work`'s dispatched task in `worktree`, only once git
/// ignores it there. Answers the file's path. See the module docs.
pub fn save(worktree: &Path, work: &WorkId, task: &str) -> io::Result<PathBuf> {
    save_with(worktree, work, task, &crate::git_env::git_at, GIT_DEADLINE)
}

/// [`save`] with the git command (`git(dir)`, a `git` to run in `dir`) and
/// each call's deadline passed in, so a test can stand in a git that hangs.
fn save_with(
    worktree: &Path,
    work: &WorkId,
    task: &str,
    git: &dyn Fn(&Path) -> Command,
    deadline: Duration,
) -> io::Result<PathBuf> {
    save_writing(worktree, work, task, git, deadline, &write_synced)
}

/// What [`save`] writes into its temp file: every byte, then `fsync`.
fn write_synced(file: &mut std::fs::File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes).and_then(|()| file.sync_all())
}

/// [`save_with`] with the write into the temp file passed in too, so a test
/// can stand in a write that fails or dies half way.
fn save_writing(
    worktree: &Path,
    work: &WorkId,
    task: &str,
    git: &dyn Fn(&Path) -> Command,
    deadline: Duration,
    write: &dyn Fn(&mut std::fs::File, &[u8]) -> io::Result<()>,
) -> io::Result<PathBuf> {
    let name = file_name(work);
    let held = crate::orchestrator_context::open_held_context_dir(worktree)?;
    ensure_ignore_file(&held)?;
    ensure_ignored(
        held.project_path(),
        &format!("{CONTEXT_DIR_NAME}/{name}"),
        git,
        deadline,
    )?;
    if !held.unchanged() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{CONTEXT_DIR_NAME} was replaced while the task was being saved"),
        ));
    }
    if held.has_entry(&name) {
        return Err(already_saved(&name));
    }
    // The task is written whole under a temp name and only then given its
    // final one, so the final name never holds a cut-off task, not even
    // after a crash mid-write (which leaves only the temp, for the sweep).
    let temp = temp_file_name(work);
    let mut file = held.create_new(&temp)?;
    if let Err(error) = write(&mut file, task.as_bytes()) {
        drop(file);
        let _ = held.remove(&temp);
        return Err(error);
    }
    drop(file);
    if let Err(error) = held.rename_noreplace(&temp, &name) {
        let _ = held.remove(&temp);
        return Err(if error.kind() == io::ErrorKind::AlreadyExists {
            already_saved(&name)
        } else {
            error
        });
    }
    if let Err(error) = held.sync() {
        // The file under its final name is complete (it was synced before
        // the rename); only its directory entry may not survive a crash.
        tracing::warn!(
            %error,
            "dispatch: the saved task's directory could not be synced; the task may not survive a crash"
        );
    }
    Ok(held.path().join(name))
}

/// The error for a task already saved under `name`.
fn already_saved(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{name} already exists; the saved task is kept, not replaced"),
    )
}

/// Create `.dot-agent-deck/.gitignore` holding `*` when the directory has no
/// entry of that name. An existing regular file, whatever it holds, is left
/// as it is, but only when no other account could rewrite it: on Unix it
/// must be owned by this account and writable by neither other nor a group
/// that is not this account's private group ([`ignore_file_refusal`]),
/// since git's verdict below reads it and an account that could edit it
/// could re-include the task between that verdict and the file's creation.
/// An existing entry of any other kind (a FIFO, a symlink, a directory) is
/// refused, since git would block on or follow it. A refusal writes nothing.
fn ensure_ignore_file(held: &HeldContextDir) -> io::Result<()> {
    if existing_ignore_file_trusted(held)? {
        return Ok(());
    }
    let mut file = match held.create_new(IGNORE_FILE) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return if existing_ignore_file_trusted(held)? {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "{CONTEXT_DIR_NAME}/{IGNORE_FILE} appeared and vanished while it was being created"
                )))
            };
        }
        Err(e) => return Err(e),
    };
    let written = file
        .write_all(IGNORE_ALL.as_bytes())
        .and_then(|()| file.sync_all());
    if let Err(error) = written {
        drop(file);
        let _ = held.remove(IGNORE_FILE);
        return Err(error);
    }
    Ok(())
}

/// `Ok(true)` when `.dot-agent-deck/.gitignore` exists and may be relied on,
/// `Ok(false)` when there is none, and `PermissionDenied` when one exists
/// that may not (not a regular file, or, on Unix, one another account could
/// write).
fn existing_ignore_file_trusted(held: &HeldContextDir) -> io::Result<bool> {
    let refused = |why: String| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{CONTEXT_DIR_NAME}/{IGNORE_FILE} {why}"),
        )
    };
    #[cfg(unix)]
    {
        let Some(entry) = held.entry_stat(IGNORE_FILE)? else {
            return Ok(false);
        };
        if !entry.regular {
            return Err(refused("is not a regular file".into()));
        }
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let euid = unsafe { libc::geteuid() };
        let private = if entry.mode & 0o020 != 0 {
            crate::platform::paths::effective_private_group()
        } else {
            None
        };
        match ignore_file_refusal(entry.uid, entry.gid, entry.mode, euid, private) {
            Some(why) => Err(refused(why)),
            None => Ok(true),
        }
    }
    #[cfg(not(unix))]
    match held.is_regular_file(IGNORE_FILE)? {
        Some(true) => Ok(true),
        Some(false) => Err(refused("is not a regular file".into())),
        None => Ok(false),
    }
}

/// Why an existing `.dot-agent-deck/.gitignore` owned by `uid` with group
/// `gid` and permission bits `mode` is one another account than `euid`
/// could rewrite, or `None` when, by owner and mode bits, only `euid` (and
/// root) can: the policy the worktree root is held to
/// ([`crate::orchestrator_context::project_root_refusal`]), its private
/// group exception included. Pure, so every branch is testable. Mode bits
/// only: an ACL is not seen.
#[cfg_attr(not(unix), allow(dead_code))]
fn ignore_file_refusal(
    uid: u32,
    gid: u32,
    mode: u32,
    euid: u32,
    private_group: Option<u32>,
) -> Option<String> {
    if uid != euid {
        return Some(format!("is owned by uid {uid}, not by this account"));
    }
    if mode & 0o002 != 0 {
        return Some(format!("is writable by every account (mode {mode:o})"));
    }
    if mode & 0o020 != 0 && private_group != Some(gid) {
        return Some(format!(
            "is writable by group {gid}, which is not this account's private group (mode {mode:o})"
        ));
    }
    None
}

/// `Ok` only when git, run in `worktree`, says `relative` is ignored
/// (`check-ignore -q` exits 0; 1 is "not ignored") and not tracked
/// (`ls-files --error-unmatch` exits 1, its "did not match"; 0 is
/// "tracked"). Any other exit, a signal, or a call past `deadline` is an
/// error, never read as either answer.
fn ensure_ignored(
    worktree: &Path,
    relative: &str,
    git: &dyn Fn(&Path) -> Command,
    deadline: Duration,
) -> io::Result<()> {
    let mut check = git(worktree);
    check.args(["check-ignore", "-q", "--", relative]);
    let ignored = status_within(check, deadline)?;
    match ignored.code() {
        Some(0) => {}
        Some(1) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "git does not ignore {relative} in this worktree (its own rules re-include it)"
                ),
            ));
        }
        _ => {
            return Err(io::Error::other(format!(
                "git could not say whether {relative} is ignored ({ignored})"
            )));
        }
    }
    let mut listed = git(worktree);
    listed.args(["ls-files", "--error-unmatch", "--", relative]);
    let tracked = status_within(listed, deadline)?;
    match tracked.code() {
        Some(1) => Ok(()),
        Some(0) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{relative} is tracked by git in this worktree"),
        )),
        _ => Err(io::Error::other(format!(
            "git could not say whether {relative} is tracked ({tracked})"
        ))),
    }
}

/// Run `cmd`, with no stdin and its output discarded, to its exit, or kill
/// it once `deadline` has passed: on Unix its whole process group (it is
/// given one of its own), and the child is reaped before this answers
/// `TimedOut`. The group is signalled while the child is still unreaped, so
/// its id cannot have been reissued.
fn status_within(mut cmd: Command, deadline: Duration) -> io::Result<ExitStatus> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let elapsed = started.elapsed();
        if elapsed >= deadline {
            #[cfg(unix)]
            if let Ok(group) = libc::pid_t::try_from(child.id()) {
                // SAFETY: `kill` has no memory preconditions. The child is
                // not reaped yet (`try_wait` above answered `None`), so its
                // id, which is its group's, is still this command's.
                unsafe {
                    libc::kill(-group, libc::SIGKILL);
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("git did not answer within {deadline:?} and was killed"),
            ));
        }
        std::thread::sleep((deadline - elapsed).min(Duration::from_millis(5)));
    }
}

/// [`save`] off the async runtime, logging a failure instead of answering
/// it: a dispatch whose task could not be saved still runs, it just cannot be
/// handed its task back after a restart. Returns within about two
/// [`GIT_DEADLINE`]s of git time plus the file operations.
pub async fn save_or_warn(worktree: &Path, work: Option<&WorkId>, task: &str) {
    save_or_warn_with(worktree, work, task, crate::git_env::git_at, GIT_DEADLINE).await;
}

/// [`save_or_warn`] with [`save_with`]'s seams.
async fn save_or_warn_with(
    worktree: &Path,
    work: Option<&WorkId>,
    task: &str,
    git: impl Fn(&Path) -> Command + Send + 'static,
    deadline: Duration,
) {
    let Some(work) = work.cloned() else {
        return;
    };
    let (dir, text) = (worktree.to_path_buf(), task.to_string());
    let saved = tokio::task::spawn_blocking(move || {
        save_with(&dir, &work, &text, &git, deadline).map_err(|e| (work, e))
    })
    .await;
    match saved {
        Ok(Ok(_)) => {}
        Ok(Err((work, error))) => tracing::warn!(
            worktree = %worktree.display(),
            %work,
            %error,
            "dispatch: the dispatched task was not saved beside its worktree, so a restore cannot hand it back"
        ),
        Err(error) => tracing::warn!(
            worktree = %worktree.display(),
            %error,
            "dispatch: saving the dispatched task did not finish"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deck_identity::DeckId;

    fn work() -> WorkId {
        WorkId::mint(&DeckId::parse("abcdefgh").unwrap()).unwrap()
    }

    #[test]
    fn its_name_is_recognised_and_nothing_else_is() {
        let w = work();
        let name = file_name(&w);
        assert!(name.starts_with("dispatch-task-w-abcdefgh-"));
        assert!(is_task_file_name(&name));
        for other in [
            "dispatch-task-.md",
            "dispatch-task-not-a-work.md",
            "worker-task-coder.md",
            "dispatch-task-w-abcdefgh-0123456789abcdef.txt",
        ] {
            assert!(!is_task_file_name(other), "{other}");
        }
    }

    /// The two retention sweeps in the worktree's `.dot-agent-deck/` leave a
    /// saved task alone: the coordination sweep by name, and the inbox spill
    /// retention because it is not one of its files.
    #[test]
    fn neither_sweep_takes_a_saved_task() {
        let name = file_name(&work());
        assert!(!crate::orchestrator_context::is_sweepable_coordination_name(&name));
        assert!(!crate::inbox_spills::is_spill_file_name(&name));
        // Control: an ordinary coordination file is still swept.
        assert!(crate::orchestrator_context::is_sweepable_coordination_name(
            "worker-task-coder.md"
        ));
    }

    #[test]
    fn a_task_outside_a_git_checkout_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        crate::orchestrator_context::assert_outside_any_repo(dir.path());
        let w = work();
        let error = save(dir.path(), &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(
            !dir.path()
                .join(".dot-agent-deck")
                .join(file_name(&w))
                .exists()
        );
    }

    /// A one-commit repository at `root/repo`, its tracked `.gitignore`
    /// holding `gitignore` when given; answers the repository's path.
    fn repo(root: &Path, gitignore: Option<&str>) -> PathBuf {
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = crate::git_env::fixture_git(&repo, root)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        };
        // Owner-only write, whatever the umask: the root check refuses a
        // root another account could write.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("README"), "x\n").unwrap();
        if let Some(rules) = gitignore {
            std::fs::write(repo.join(".gitignore"), rules).unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "init"]);
        repo
    }

    /// Whether git, from `dir`, reports `path` ignored (exit status of the
    /// non-verbose `check-ignore -q`).
    fn git_ignores(dir: &Path, sandbox: &Path, path: &str) -> bool {
        crate::git_env::fixture_git(dir, sandbox)
            .args(["check-ignore", "-q", "--", path])
            .status()
            .unwrap()
            .success()
    }

    fn task_path(dir: &Path, work: &WorkId) -> PathBuf {
        dir.join(CONTEXT_DIR_NAME).join(file_name(work))
    }

    /// R3/A1: a tracked `.gitignore` at the root that re-includes
    /// `.dot-agent-deck/` does not expose the task: the local `.gitignore`
    /// the save creates in the directory wins, git reports the file ignored,
    /// and the tracked file is not changed.
    #[test]
    fn a_root_negation_does_not_expose_the_task() {
        let root = tempfile::tempdir().unwrap();
        let negation = "!.dot-agent-deck/\n!.dot-agent-deck/**\n";
        let repo = repo(root.path(), Some(negation));
        let w = work();
        let saved = save(&repo, &w, "TASK BODY").unwrap();
        assert_eq!(saved, task_path(&repo, &w));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "TASK BODY");
        let relative = format!("{CONTEXT_DIR_NAME}/{}", file_name(&w));
        assert!(git_ignores(&repo, root.path(), &relative));
        assert_eq!(
            std::fs::read_to_string(repo.join(".gitignore")).unwrap(),
            negation
        );
        let status = crate::git_env::fixture_git(&repo, root.path())
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(
            status.stdout.is_empty(),
            "{}",
            String::from_utf8_lossy(&status.stdout)
        );
    }

    /// R3/A1: a `.gitignore` the user keeps in `.dot-agent-deck/` that
    /// re-includes the task, under a tracked root rule that re-includes the
    /// directory, is never overwritten, so git does not ignore the task there
    /// and no file is written. (A nested negation alone cannot expose it: git
    /// re-includes nothing inside a directory `info/exclude` excludes.)
    #[test]
    fn a_nested_negation_means_no_task_is_written() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), Some("!.dot-agent-deck/\n"));
        let dir = repo.join(CONTEXT_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(".gitignore"), "!dispatch-task-*.md\n").unwrap();
        let w = work();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(!task_path(&repo, &w).exists());
        assert_eq!(
            std::fs::read_to_string(dir.join(".gitignore")).unwrap(),
            "!dispatch-task-*.md\n"
        );
    }

    /// R3/A1: in an ordinary linked worktree (what a dispatch makes) the task
    /// is saved and ignored there.
    #[test]
    fn a_linked_worktree_gets_an_ignored_task() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let linked = root.path().join("linked");
        let out = crate::git_env::fixture_git(&repo, root.path())
            .args(["worktree", "add", "-q", "-b", "unit"])
            .arg(&linked)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&linked, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let w = work();
        save(&linked, &w, "TASK").unwrap();
        let relative = format!("{CONTEXT_DIR_NAME}/{}", file_name(&w));
        assert!(git_ignores(&linked, root.path(), &relative));
        assert!(task_path(&linked, &w).exists());
    }

    /// A2 and re-dispatch: a second save under the same work id keeps the
    /// first file and fails, and a new work id (a later dispatch into the
    /// same worktree) writes its own file.
    #[test]
    fn a_saved_task_is_never_replaced() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let w = work();
        save(&repo, &w, "FIRST").unwrap();
        let error = save(&repo, &w, "SECOND").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            std::fs::read_to_string(task_path(&repo, &w)).unwrap(),
            "FIRST"
        );
        let later = work();
        save(&repo, &later, "LATER").unwrap();
        assert_eq!(
            std::fs::read_to_string(task_path(&repo, &later)).unwrap(),
            "LATER"
        );
    }

    /// A2: a `.dot-agent-deck` that group or other can write is repaired on
    /// the held descriptor before the task is written; the file is
    /// owner-only.
    #[cfg(unix)]
    #[test]
    fn a_group_writable_directory_is_repaired_before_the_save() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let dir = repo.join(CONTEXT_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let w = work();
        let saved = save(&repo, &w, "TASK").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o755, "group and other write cleared");
        assert_eq!(mode(&saved), 0o600);
    }

    /// A2: a `.dot-agent-deck` that is a symlink is refused, and nothing is
    /// written where it points.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let elsewhere = root.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, repo.join(CONTEXT_DIR_NAME)).unwrap();
        let w = work();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
    }

    /// A stand-in for git: `sh -c <script>`, the git arguments reaching the
    /// script as `$1`, `$2`, ...
    #[cfg(unix)]
    fn fake_git(script: &'static str) -> impl Fn(&Path) -> Command + Send + 'static {
        move |dir: &Path| {
            let mut cmd = Command::new("/bin/sh");
            cmd.current_dir(dir).args(["-c", script, "sh"]);
            cmd
        }
    }

    /// F2: a git that never answers is killed at the deadline and reaped:
    /// the save fails `TimedOut` within a bound, writes no task, and the
    /// process it started is gone (not a zombie).
    #[cfg(unix)]
    #[test]
    fn a_hanging_git_is_killed_and_reaped_at_the_deadline() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let pid_file = root.path().join("git.pid");
        let script: &'static str = Box::leak(
            format!("echo $$ > '{}'; exec sleep 30", pid_file.display()).into_boxed_str(),
        );
        let w = work();
        let started = Instant::now();
        let error = save_with(
            &repo,
            &w,
            "TASK",
            &fake_git(script),
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert!(!task_path(&repo, &w).exists());
        let pid: libc::pid_t = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: signal 0 probes only; `pid` is a number, not memory.
        let alive = unsafe { libc::kill(pid, 0) } == 0;
        assert!(!alive, "the timed-out git is still there (or unreaped)");
    }

    /// F2: the dispatch path's save returns within its bound when git
    /// hangs, so the caller goes on to spawn the unit.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_dispatch_save_returns_when_git_hangs() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let w = work();
        let started = Instant::now();
        tokio::time::timeout(
            Duration::from_secs(5),
            save_or_warn_with(
                &repo,
                Some(&w),
                "TASK",
                fake_git("exec sleep 30"),
                Duration::from_millis(300),
            ),
        )
        .await
        .expect("the save did not return within its bound");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!task_path(&repo, &w).exists());
    }

    /// F2 control: a git that answers at once ("ignored", "not tracked")
    /// is not cut short by the deadline, and the task is saved.
    #[cfg(unix)]
    #[test]
    fn a_git_that_answers_saves_within_the_deadline() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let w = work();
        let git =
            fake_git(r#"case "$1" in check-ignore) exit 0;; ls-files) exit 1;; esac; exit 2"#);
        let saved = save_with(&repo, &w, "TASK", &git, Duration::from_secs(10)).unwrap();
        assert_eq!(std::fs::read_to_string(saved).unwrap(), "TASK");
    }

    /// F2: `ls-files --error-unmatch` failing for any reason but its "did
    /// not match" (exit 1) is a git error, not proof the task is untracked,
    /// and nothing is written; its exit 0 means tracked.
    #[cfg(unix)]
    #[test]
    fn a_git_error_is_not_read_as_untracked() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        for (script, kind) in [
            (
                r#"case "$1" in check-ignore) exit 0;; esac; exit 128"#,
                io::ErrorKind::Other,
            ),
            (
                r#"case "$1" in check-ignore) exit 0;; esac; exit 0"#,
                io::ErrorKind::PermissionDenied,
            ),
            (
                r#"case "$1" in check-ignore) exit 128;; esac; exit 1"#,
                io::ErrorKind::Other,
            ),
        ] {
            let w = work();
            let error = save_with(
                &repo,
                &w,
                "TASK",
                &fake_git(script),
                Duration::from_secs(10),
            )
            .unwrap_err();
            assert_eq!(error.kind(), kind, "{script}: {error}");
            assert!(!task_path(&repo, &w).exists(), "{script}");
        }
    }

    /// F2: an existing `.dot-agent-deck/.gitignore` that is a FIFO (git
    /// would block opening it once a tracked rule re-includes the
    /// directory) is refused before git runs, and no task is written.
    #[cfg(unix)]
    #[test]
    fn a_fifo_ignore_file_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), Some("!.dot-agent-deck/\n"));
        let dir = repo.join(CONTEXT_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        let fifo = std::ffi::CString::new(dir.join(".gitignore").to_str().unwrap()).unwrap();
        // SAFETY: a NUL-terminated path; `mkfifo` reads nothing else.
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let w = work();
        let started = Instant::now();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!task_path(&repo, &w).exists());
    }

    /// PR #2363 review (Greptile): a write into the task file that fails
    /// part way leaves nothing under the final name, and no temp either.
    #[test]
    fn a_failed_write_leaves_no_task_under_its_final_name() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let w = work();
        let short = |file: &mut std::fs::File, bytes: &[u8]| -> io::Result<()> {
            file.write_all(&bytes[..bytes.len() / 2])?;
            Err(io::Error::new(io::ErrorKind::StorageFull, "disk full"))
        };
        let error = save_writing(
            &repo,
            &w,
            "THE WHOLE TASK",
            &crate::git_env::git_at,
            GIT_DEADLINE,
            &short,
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull, "{error}");
        assert!(
            !task_path(&repo, &w).exists(),
            "a cut-off task was published"
        );
        assert!(
            !repo
                .join(CONTEXT_DIR_NAME)
                .join(temp_file_name(&w))
                .exists(),
            "the failed save's temp was left behind"
        );
    }

    /// PR #2363 review (Greptile): a save that dies in the middle of its
    /// write (the process killed, so no cleanup runs; here a panic) leaves
    /// no file under the task's final name, only its temp, which the age
    /// sweep takes and which is not read as a task. A later save is not
    /// stopped by it.
    #[test]
    fn a_save_that_dies_mid_write_publishes_no_task() {
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let w = work();
        let dies = |file: &mut std::fs::File, bytes: &[u8]| -> io::Result<()> {
            file.write_all(&bytes[..bytes.len() / 2]).unwrap();
            panic!("the daemon died mid-write");
        };
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            save_writing(
                &repo,
                &w,
                "THE WHOLE TASK",
                &crate::git_env::git_at,
                GIT_DEADLINE,
                &dies,
            )
        }));
        assert!(died.is_err(), "the stand-in write did not die");
        assert!(
            !task_path(&repo, &w).exists(),
            "a cut-off task sits under its final name"
        );
        let temp = temp_file_name(&w);
        assert!(repo.join(CONTEXT_DIR_NAME).join(&temp).exists());
        assert!(is_temp_file_name(&temp));
        assert!(!is_task_file_name(&temp), "a temp is never read as a task");
        assert!(crate::orchestrator_context::is_sweepable_coordination_name(
            &temp
        ));
        let later = work();
        save(&repo, &later, "LATER").unwrap();
        assert_eq!(
            std::fs::read_to_string(task_path(&repo, &later)).unwrap(),
            "LATER"
        );
    }

    /// PR #2363 review (Qodo): the decision on an existing
    /// `.dot-agent-deck/.gitignore`'s owner and mode.
    #[test]
    fn only_an_ignore_file_this_account_alone_can_write_is_trusted() {
        let (me, other, private, shared) = (1000, 1001, 1000, 100);
        assert_eq!(ignore_file_refusal(me, shared, 0o644, me, None), None);
        assert_eq!(ignore_file_refusal(me, shared, 0o600, me, None), None);
        assert_eq!(
            ignore_file_refusal(me, private, 0o664, me, Some(private)),
            None
        );
        assert!(ignore_file_refusal(me, shared, 0o664, me, Some(private)).is_some());
        assert!(ignore_file_refusal(me, private, 0o664, me, None).is_some());
        assert!(ignore_file_refusal(me, private, 0o646, me, Some(private)).is_some());
        assert!(ignore_file_refusal(other, shared, 0o644, me, None).is_some());
    }

    /// PR #2363 review (Qodo): an existing `.dot-agent-deck/.gitignore`
    /// that every account can write (or a group other than this account's
    /// private group) is refused before git is asked: no task is written and
    /// the file is left as it was. The same file at 0644 is relied on.
    #[cfg(unix)]
    #[test]
    fn an_ignore_file_others_can_write_is_refused() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let dir = repo.join(CONTEXT_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        let ignore = dir.join(".gitignore");
        std::fs::write(&ignore, "*\n").unwrap();
        let set = |bits| std::fs::set_permissions(&ignore, std::fs::Permissions::from_mode(bits));

        set(0o646).unwrap();
        let w = work();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(error.to_string().contains(".gitignore"), "{error}");
        assert!(!task_path(&repo, &w).exists());
        assert_eq!(std::fs::read_to_string(&ignore).unwrap(), "*\n");
        let mode = std::fs::metadata(&ignore).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o646, "the refused file was changed");

        set(0o664).unwrap();
        let gid = std::fs::metadata(&ignore).unwrap().gid();
        let private = crate::platform::paths::effective_private_group() == Some(gid);
        let saved = save(&repo, &w, "TASK");
        if private {
            saved.unwrap();
        } else {
            assert_eq!(saved.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert!(!task_path(&repo, &w).exists());
            // Control: owner-only write is relied on.
            set(0o644).unwrap();
            save(&repo, &w, "TASK").unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(task_path(&repo, &w)).unwrap(),
            "TASK"
        );
    }

    /// F3: the decision on the worktree root's owner and mode.
    #[test]
    fn only_a_root_this_account_alone_can_write_is_accepted() {
        let (me, other, private, shared) = (1000, 1001, 1000, 100);
        let refusal = crate::orchestrator_context::project_root_refusal;
        assert_eq!(refusal(me, shared, 0o755, me, Some(private)), None);
        assert_eq!(refusal(me, shared, 0o700, me, None), None);
        // The user's private group may write (what `umask 002` gives).
        assert_eq!(refusal(me, private, 0o775, me, Some(private)), None);
        // Any other group may not, nor a group when no private group exists.
        assert!(refusal(me, shared, 0o775, me, Some(private)).is_some());
        assert!(refusal(me, private, 0o775, me, None).is_some());
        // Other write, or another owner, is refused whatever the group.
        assert!(refusal(me, private, 0o757, me, Some(private)).is_some());
        assert!(refusal(other, shared, 0o755, me, Some(private)).is_some());
    }

    /// G1: the decision on each entry met while resolving the worktree's
    /// path: owned by this account or root; a directory others can write
    /// only with the sticky bit; an entry of such a directory owned by this
    /// account; the private group's write is this account's own.
    #[test]
    fn only_a_path_other_accounts_cannot_redirect_is_accepted() {
        use crate::orchestrator_context::{PathEntry, path_entry_refusal as refusal};
        let (me, other, private, shared) = (1000, 1001, 1000, 100);
        let dir = |uid, gid, mode| PathEntry {
            uid,
            gid,
            mode,
            dir: true,
        };
        let link = |uid| PathEntry {
            uid,
            gid: shared,
            mode: 0o777,
            dir: false,
        };
        let slash = dir(0, 0, 0o755);
        // An ordinary path: `/`, `/home`, the user's own directories.
        assert_eq!(refusal(None, slash, me, Some(private)), None);
        assert_eq!(refusal(Some(slash), dir(0, 0, 0o755), me, None), None);
        assert_eq!(refusal(Some(slash), dir(me, shared, 0o755), me, None), None);
        assert_eq!(refusal(Some(slash), link(me), me, None), None);
        assert_eq!(refusal(Some(slash), link(0), me, None), None);
        // The private group may write; any other group, or other, may not
        // without the sticky bit.
        assert_eq!(
            refusal(Some(slash), dir(me, private, 0o775), me, Some(private)),
            None
        );
        assert!(refusal(Some(slash), dir(me, private, 0o775), me, None).is_some());
        assert!(refusal(Some(slash), dir(0, shared, 0o775), me, Some(private)).is_some());
        assert!(refusal(Some(slash), dir(0, 0, 0o777), me, None).is_some());
        assert!(
            refusal(None, dir(0, 0, 0o777), me, None).is_some(),
            "`/` too"
        );
        // Another account's directory or symlink, whatever its mode.
        assert!(refusal(Some(slash), dir(other, shared, 0o755), me, None).is_some());
        assert!(refusal(Some(slash), link(other), me, None).is_some());
        // A sticky shared directory is accepted, and then its entry on the
        // path must be this account's own.
        let tmp = dir(0, 0, 0o1777);
        assert_eq!(refusal(Some(slash), tmp, me, None), None);
        assert_eq!(refusal(Some(tmp), dir(me, shared, 0o700), me, None), None);
        assert_eq!(refusal(Some(tmp), link(me), me, None), None);
        assert!(refusal(Some(tmp), dir(0, 0, 0o755), me, None).is_some());
        assert!(refusal(Some(tmp), link(0), me, None).is_some());
        assert!(refusal(Some(tmp), dir(other, other, 0o700), me, None).is_some());
    }

    /// G1 (reviewer finding 1, auditor A1): a worktree whose parent every
    /// account can write, without the sticky bit, is refused before
    /// anything is created, since another account could rename the whole
    /// worktree aside while git looks; the same parent with the sticky bit
    /// (as `/tmp`) is saved into, and so is an ordinary parent only this
    /// account writes.
    #[cfg(unix)]
    #[test]
    fn a_worktree_under_a_shared_parent_is_saved_only_when_the_parent_is_sticky() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        let repo = repo(&shared, None);
        let exclude = repo.join(".git/info/exclude");
        let exclude_before = std::fs::read(&exclude).ok();
        let mode = |bits| std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(bits));
        mode(0o777).unwrap();
        let w = work();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(error.to_string().contains("shared"), "{error}");
        assert!(!repo.join(CONTEXT_DIR_NAME).exists(), "nothing created");
        assert_eq!(
            std::fs::read(&exclude).ok(),
            exclude_before,
            "nothing changed"
        );
        mode(0o1777).unwrap();
        save(&repo, &w, "TASK").unwrap();
        assert!(task_path(&repo, &w).exists(), "a sticky parent is accepted");
        mode(0o755).unwrap();
        let w2 = work();
        save(&repo, &w2, "TASK").unwrap();
        assert!(
            task_path(&repo, &w2).exists(),
            "an ordinary parent is accepted"
        );
    }

    /// G1: a worktree named through a symlink that sits in a directory every
    /// account can write is refused (that account could point the link at
    /// another checkout while git looks); the same link in a directory only
    /// this account writes is followed, and the task is saved in the
    /// checkout it names.
    #[cfg(unix)]
    #[test]
    fn a_worktree_path_through_a_shared_symlink_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let shared = root.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        std::os::unix::fs::symlink(&repo, shared.join("link")).unwrap();
        let w = work();
        let error = save(&shared.join("link"), &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(!repo.join(CONTEXT_DIR_NAME).exists(), "nothing created");
        let own = root.path().join("own");
        std::fs::create_dir(&own).unwrap();
        std::fs::set_permissions(&own, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(&repo, own.join("link")).unwrap();
        save(&own.join("link"), &w, "TASK").unwrap();
        assert!(task_path(&repo, &w).exists());
    }

    /// F3: a worktree root every account can write is refused before
    /// anything is created: no `.dot-agent-deck`, no exclude rule, no task.
    /// The same root at 0755 is saved into.
    #[cfg(unix)]
    #[test]
    fn a_root_other_accounts_can_write_is_refused_and_nothing_is_written() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        let exclude = repo.join(".git/info/exclude");
        let exclude_before = std::fs::read(&exclude).ok();
        std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o757)).unwrap();
        let w = work();
        let error = save(&repo, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        assert!(!repo.join(CONTEXT_DIR_NAME).exists(), "nothing created");
        assert_eq!(std::fs::read(&exclude).ok(), exclude_before);
        // Control: owner-only write is accepted.
        std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o755)).unwrap();
        save(&repo, &w, "TASK").unwrap();
        assert!(task_path(&repo, &w).exists());
    }

    /// F3: a group-writable worktree root is refused unless its group is
    /// this account's private group, and nothing is written when refused.
    #[cfg(unix)]
    #[test]
    fn a_group_writable_root_is_saved_into_only_for_the_private_group() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let root = tempfile::tempdir().unwrap();
        let repo = repo(root.path(), None);
        std::fs::set_permissions(&repo, std::fs::Permissions::from_mode(0o775)).unwrap();
        let gid = std::fs::metadata(&repo).unwrap().gid();
        let private = crate::platform::paths::effective_private_group() == Some(gid);
        let w = work();
        let saved = save(&repo, &w, "TASK");
        if private {
            saved.unwrap();
        } else {
            assert_eq!(saved.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert!(!repo.join(CONTEXT_DIR_NAME).exists(), "nothing created");
        }
    }

    /// F6: a save refused because the worktree is not a git checkout
    /// leaves an existing `.dot-agent-deck` exactly as it was, 0777
    /// included, since eligibility is settled before the directory is
    /// opened or repaired.
    #[cfg(unix)]
    #[test]
    fn a_refused_save_leaves_the_directory_mode_as_it_was() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("not-a-checkout");
        std::fs::create_dir(&project).unwrap();
        crate::orchestrator_context::assert_outside_any_repo(&project);
        std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = project.join(CONTEXT_DIR_NAME);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let w = work();
        let error = save(&project, &w, "TASK").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o777, "a refused save changed the directory's mode");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }
}
