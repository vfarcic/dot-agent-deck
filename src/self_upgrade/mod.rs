//! Upgrading the copies of dot-agent-deck installed on this machine (issue
//! #1635): the CLI/TUI binary and the desktop app, each through the mechanism it
//! was installed with.
//!
//! One module for both clients, so the TUI and the desktop app say the same
//! thing in the same words (CLAUDE.md rule 22). The desktop crate reaches it
//! through its path dependency on this package. The pieces, in the order a
//! client uses them:
//!
//! 1. [`detect`] — how a copy was installed. [`detect::detect`] is a pure
//!    function of [`detect::DetectInputs`]; [`detect::inspect`] gathers the real
//!    inputs through a [`Host`].
//! 2. [`plan`] — what to offer for that install and a newer release, and the
//!    user-facing text for it. Every wording a client shows lives there.
//! 3. [`discover`] — the OTHER copy on the machine (the desktop app from the
//!    CLI, the CLI from the desktop app), which gets its own detection and its
//!    own plan.
//! 4. [`verify`] — the release checksum manifest, build provenance through
//!    `gh attestation verify`, the new binary's `--version`, and the re-hash
//!    right before a staged file is installed.
//! 5. [`execute`] — downloading the release assets and carrying a confirmed
//!    plan out.
//! 6. After an upgrade that changed a downloaded CLI: [`collector`] upgrades a
//!    release resource collector in the same folder (issue #2064), and
//!    [`agent_hooks`] refreshes the agents' hooks from the installed copy.
//!
//! Nothing here upgrades anything on its own: a plan is something a client
//! shows and the user confirms ([`cli`] is the `dot-agent-deck upgrade`
//! subcommand, which asks on a terminal and takes `--yes` otherwise).
//!
//! Every subprocess and every filesystem question goes through [`Host`], so a
//! test fakes the machine instead of needing one; [`SystemHost`] is the real
//! one. The staged downloads themselves are real files in a private directory
//! [`execute`] creates per upgrade. `docs/develop/self-upgrade.md` describes
//! the design and the trust boundary.

pub mod agent_hooks;
pub mod check;
pub mod cli;
pub mod collector;
pub mod detect;
pub mod discover;
pub mod execute;
pub mod plan;
pub mod replace_running;
pub mod scoop;
pub mod verify;
#[cfg(test)]
mod windows_app_tests;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub use detect::{CopyKind, HomebrewFormula, InstallMethod, Installation, Platform, SourceReason};
pub use discover::OtherCopy;
pub use execute::{Outcome, ReleaseSource};
pub use plan::PlanLine;
pub use plan::{
    Found, InstallTarget, Interruption, PlanAction, PlanOptions, Releases, UpgradePlan,
};
pub use verify::{Provenance, ProvenanceCheck};

pub use crate::version::ReleaseChannel;

/// The CLI binary's file name, inside every install and every release asset
/// name.
pub const CLI_BINARY: &str = "dot-agent-deck";

/// How often a running client asks again whether a newer release exists, after
/// the check it makes at start. The desktop app uses it; one value so both
/// clients notice a release equally soon (CLAUDE.md rule 22). Six hours keeps a
/// client that runs for days current while staying far inside GitHub's
/// unauthenticated limit of 60 API requests an hour.
pub const UPDATE_RECHECK_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(6 * 60 * 60);

/// The command a client shows where it cannot carry an upgrade out itself.
pub const UPGRADE_COMMAND: &str = "dot-agent-deck upgrade";

/// The release's checksum manifest for the CLI assets (`task checksums` in
/// `Taskfile.yml`, uploaded by `release.yml`).
pub const CLI_MANIFEST: &str = "checksums.txt";

/// The release's checksum manifest for the desktop assets (`release.yml`'s
/// "Generate desktop checksums" step).
///
/// Until issue #2833 the desktop assets and this manifest carried `-alpha` in
/// their names, and a desktop app installed before then still asks every newer
/// release for those names. `release.yml` keeps publishing byte-identical
/// copies under them, with a manifest of their own, until the overlap that
/// `docs/develop/self-upgrade.md` describes ends. This build never asks for
/// them: it only ever upgrades to a release newer than itself, and every such
/// release carries the names here.
pub const DESKTOP_MANIFEST: &str = "checksums-desktop.txt";

/// The checksum manifest that lists `asset`: [`DESKTOP_MANIFEST`] for a
/// desktop asset ([`Platform::desktop_asset`]), [`CLI_MANIFEST`] for every
/// other release asset.
pub fn manifest_for(asset: &str) -> &'static str {
    if asset.starts_with("dot-agent-deck-desktop-") {
        DESKTOP_MANIFEST
    } else {
        CLI_MANIFEST
    }
}

/// The Debian package the desktop `.deb` installs (Tauri derives it from
/// `productName` in `desktop/src-tauri/tauri.conf.json`; `docs/installation.md`
/// names it). It ships `/usr/bin/dot-agent-deck-desktop` and the CLI at
/// [`DEB_BUNDLED_CLI`].
pub const DESKTOP_DEB_PACKAGE: &str = "agent-deck";

/// The CLI the desktop `.deb` installs beside the app. It upgrades with the
/// package and is not a separate copy.
pub const DEB_BUNDLED_CLI: &str = "/usr/bin/dot-agent-deck";

/// The desktop app's program on Windows, and the CLI its installer puts beside it
/// (`desktop/src-tauri/tauri.windows.conf.json`). The CLI upgrades with the app and
/// is not a separate copy.
pub const WINDOWS_APP_EXE: &str = "dot-agent-deck-desktop.exe";
pub const WINDOWS_CLI_EXE: &str = "dot-agent-deck.exe";

/// The key under `HKEY_CURRENT_USER` where the Windows installer records the
/// folder and the version it installed (`productName` in
/// `desktop/src-tauri/tauri.windows.conf.json`).
pub const WINDOWS_UNINSTALL_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DOT Deck";

/// The macOS app bundle's directory name (`productName` plus `.app`).
pub const DESKTOP_APP_BUNDLE: &str = "Agent Deck.app";

/// What a subprocess produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    /// Whether it exited with status 0.
    pub success: bool,
    /// Its exit code, when it exited rather than being killed.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// How long a probe may take: a question asked of the machine while looking
/// at an install or checking a download (`--version`, `dpkg-query`,
/// `brew --prefix`, `gh auth status`, `codesign -dv`, `hdiutil detach`). Each
/// answers in well under a second when it works; one that hangs (a wrapper
/// script waiting on something) must not hold a release check or a dialog.
pub const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// How long a check of a download may take when it asks a service: `gh
/// attestation verify` (GitHub's attestation API and Sigstore), and the new
/// app's `codesign --verify --deep` and `spctl --assess`, which can consult
/// Apple's notarization service.
pub const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// How long a command that carries an upgrade out may take: `brew upgrade`,
/// `pkexec … install` and `pkexec … apt-get install` (which wait for the user
/// to answer the password prompt), `hdiutil attach` and `ditto`. Long enough
/// for a slow download inside `brew` or a user who steps away from the
/// prompt, and still an end: a stuck command is stopped and named rather
/// than leaving the dialog on Upgrading for good.
pub const INSTALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15 * 60);

/// The most of each output stream a command's capture keeps: the head is
/// kept and the rest is read and dropped, so a command (or a descendant still
/// holding its pipes) that writes without end cannot grow the capture.
pub const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

/// The machine, as far as upgrading needs to ask about it. [`SystemHost`] is
/// the real one; tests implement it to fake an install.
pub trait Host: Send + Sync {
    /// Run `program` with `args` as a probe, bounded by [`PROBE_TIMEOUT`].
    fn run(&self, program: &Path, args: &[&OsStr]) -> std::io::Result<CommandOutput> {
        self.run_within(program, args, PROBE_TIMEOUT)
    }
    /// Run `program` with `args` and wait for it for at most `timeout`. One
    /// still running then is stopped, and the error says so
    /// ([`std::io::ErrorKind::TimedOut`]).
    fn run_within(
        &self,
        program: &Path,
        args: &[&OsStr],
        timeout: std::time::Duration,
    ) -> std::io::Result<CommandOutput>;
    /// Run `program` with `args` as [`Self::run`] does, for a command that
    /// cleans up after an upgrade or reports what one left: the disk-image
    /// detach ([`execute`]'s `hdiutil detach`, plain and `-force`), and the
    /// `dpkg-deb -f … Version` and `dpkg-query -W` that read the package's
    /// state once a `.deb` install stopped. A client that refuses commands
    /// once the user cancelled (the CLI's [`cli::CliHost`]) still runs these,
    /// so a cancelled upgrade is cleaned up and says what it left.
    fn run_cleanup(&self, program: &Path, args: &[&OsStr]) -> std::io::Result<CommandOutput> {
        self.run(program, args)
    }
    /// Run `program` as [`Self::run_within`] does, for a command that must not
    /// be ended half way: the Windows installer. A client that stops commands
    /// once the user cancelled still does not start this one then, and lets one
    /// that started finish.
    fn run_to_the_end(
        &self,
        program: &Path,
        args: &[&OsStr],
        timeout: std::time::Duration,
    ) -> std::io::Result<CommandOutput> {
        self.run_within(program, args, timeout)
    }
    /// The first executable called `name` on `PATH`.
    fn find_program(&self, name: &str) -> Option<PathBuf>;
    /// Whether `path` is an executable regular file.
    fn is_executable(&self, path: &Path) -> bool;
    /// Whether `path` exists.
    fn exists(&self, path: &Path) -> bool;
    /// `path` with every symlink resolved, when it exists.
    fn canonicalize(&self, path: &Path) -> Option<PathBuf>;
    /// Whether the current user can create files in `dir`.
    fn dir_writable(&self, dir: &Path) -> bool;
    /// The user's home directory.
    fn home(&self) -> Option<PathBuf>;
    /// The environment variable `name`, read to find where Scoop installs
    /// ([`scoop::roots`]). Unset unless the host reads an environment.
    fn env(&self, _name: &str) -> Option<std::ffi::OsString> {
        None
    }
    /// The text of the file `path`, read to find the folders Scoop's own
    /// configuration names ([`scoop::roots`]). `None` when it cannot be read,
    /// and for a host that reads no files.
    fn read_text(&self, _path: &Path) -> Option<String> {
        None
    }
    /// The text of the registry value `name` in the key `key` under
    /// `HKEY_CURRENT_USER`, read to find what the Windows installer installed.
    /// `None` when there is none, and off Windows.
    fn registry_string(&self, _key: &str, _name: &str) -> Option<String> {
        None
    }
    /// Make `text` the registry value `name` in the key `key` under
    /// `HKEY_CURRENT_USER`, or delete that value when `text` is `None`, to undo
    /// what an installer that was stopped wrote there. An error off Windows.
    fn set_registry_string(
        &self,
        _key: &str,
        _name: &str,
        _text: Option<&str>,
    ) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    /// Whether this is Linux running under WSL.
    fn is_wsl(&self) -> bool;
    /// Whether the user has cancelled the upgrade. Asked by the install work
    /// that runs no command right before it changes the installed copy (a
    /// rename), so a cancellation that arrived during synchronous work, such
    /// as the last hash, still stops it there. False for a client that does
    /// not cancel; the CLI's [`cli::CliHost`] reads its interruption.
    fn cancelled(&self) -> bool {
        false
    }
    /// Flush `dir`'s entries to disk, so a rename in it survives a power
    /// loss ([`execute::atomic_replace`]). Nothing to do off Unix.
    fn sync_dir(&self, dir: &Path) -> std::io::Result<()> {
        sync_dir_on_disk(dir)
    }
}

/// [`Host::sync_dir`] on the machine this process runs on.
pub(crate) fn sync_dir_on_disk(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// [`Host`] for the machine this process runs on.
#[derive(Debug, Clone, Default)]
pub struct SystemHost {
    /// The `PATH` to search, when it is not this process's own (the desktop
    /// app passes its login shell's).
    pub path: Option<std::ffi::OsString>,
}

impl SystemHost {
    /// [`Host::run_within`], also ended early once `cancelled` answers true:
    /// the command is then stopped as one past its bound is, and the error
    /// says it was cancelled ([`std::io::ErrorKind::Interrupted`]) and
    /// whether it was stopped ([`unfinished_stopped`]). `cancelled` is asked
    /// every few milliseconds while the command runs, so it must be cheap.
    /// For a client that forwards its own interruption to the command (the
    /// CLI's Ctrl+C, [`cli`]); nothing here touches a signal disposition.
    pub fn run_within_cancellable(
        &self,
        program: &Path,
        args: &[&OsStr],
        timeout: std::time::Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> std::io::Result<CommandOutput> {
        let mut command = std::process::Command::new(program);
        command.args(args);
        crate::platform::shell::skip_working_directory(&mut command);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        run_bounded(&mut command, timeout, cancelled, &stop_child)
    }
}

impl Host for SystemHost {
    fn run_within(
        &self,
        program: &Path,
        args: &[&OsStr],
        timeout: std::time::Duration,
    ) -> std::io::Result<CommandOutput> {
        let mut command = std::process::Command::new(program);
        command.args(args);
        self.run_within_cancellable(program, args, timeout, &|| false)
    }

    fn find_program(&self, name: &str) -> Option<PathBuf> {
        let path = self.path.clone().or_else(|| std::env::var_os("PATH"))?;
        // On Windows `gh` is `gh.exe`: the name plus a `PATHEXT` extension.
        let names = crate::platform::exe_lookup::LookupStyle::host().file_names(name);
        std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .flat_map(|dir| names.iter().map(|name| dir.join(name)).collect::<Vec<_>>())
            .find(|candidate| self.is_executable(candidate))
    }

    fn is_executable(&self, path: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn read_text(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
        let canonical = std::fs::canonicalize(path).ok()?;
        // Windows answers `\\?\C:\…`, which is not how a user, or a hook
        // command made from it, names the file.
        #[cfg(windows)]
        if let Some(text) = canonical.to_str() {
            return Some(
                crate::platform::paths::without_verbatim_prefix(text)
                    .into_owned()
                    .into(),
            );
        }
        Some(canonical)
    }

    fn dir_writable(&self, dir: &Path) -> bool {
        // Creating a file is the only answer that accounts for ACLs, a
        // read-only mount and root-owned directories alike.
        let probe = dir.join(format!(
            ".dot-agent-deck-write-probe-{}",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
        {
            Ok(_) => {
                let _ = std::fs::remove_file(&probe);
                true
            }
            Err(_) => false,
        }
    }

    fn home(&self) -> Option<PathBuf> {
        Some(crate::platform::paths::home_dir())
    }

    fn env(&self, name: &str) -> Option<std::ffi::OsString> {
        std::env::var_os(name)
    }

    #[cfg(windows)]
    fn registry_string(&self, key: &str, name: &str) -> Option<String> {
        crate::platform::registry::current_user_string(key, name)
    }

    #[cfg(windows)]
    fn set_registry_string(
        &self,
        key: &str,
        name: &str,
        text: Option<&str>,
    ) -> std::io::Result<()> {
        match text {
            Some(text) => crate::platform::registry::set_current_user_string(key, name, text),
            None => crate::platform::registry::delete_current_user_value(key, name),
        }
    }

    fn is_wsl(&self) -> bool {
        if !cfg!(target_os = "linux") {
            return false;
        }
        std::env::var_os("WSL_DISTRO_NAME").is_some()
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft"))
    }
}

/// How long the output of a command that exited is still read, so a
/// descendant that inherited its pipes and keeps them open cannot hold the
/// call until its bound.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a command signalled to stop is given to exit before it is taken
/// to be one that cannot be stopped.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How often a reader looks at whether it has been told to stop.
#[cfg(any(unix, windows))]
const READ_POLL_MS: i32 = 50;

/// Run `command` (stdin closed, stdout and stderr captured) for at most
/// `timeout`, or until `cancelled` answers true.
///
/// On Unix the command runs in a session of its own (`setsid`), so it has no
/// controlling terminal: one that opens `/dev/tty` fails at once with
/// `ENXIO` instead of being stopped by `SIGTTIN` as a background job of the
/// user's terminal, and the terminal's `^C` does not reach it (the CLI
/// forwards its own as cancellation, [`cli`]). The session's id is its
/// process group's, and one still running at the bound, or when cancelled,
/// is stopped by `SIGKILL` to that group alone, so what it started dies with
/// it; a descendant that moved to another group or session escapes it. The
/// error says how long the command was given, or that it was cancelled, and
/// whether it was stopped (`stop` returning whether it exited): a command
/// `pkexec` started runs as root, which this user cannot signal, so it may
/// still be running, and a thread waits for it so it does not stay a zombie.
///
/// The output is read on two threads, so a chatty command cannot fill a pipe
/// and stall. Each keeps at most [`MAX_CAPTURE_BYTES`] of its stream and
/// reads and drops the rest. They stop at the bound, or [`EXIT_GRACE`] after
/// the command exits, even when a descendant still holds the pipes: they wait
/// for data with `poll` (`PeekNamedPipe` on Windows) and look at a stop flag
/// between waits, and once they stop the read ends are closed, so a descendant
/// still writing gets `EPIPE`.
///
/// On Windows the command gets a console of its own that is never shown
/// (`CREATE_NO_WINDOW`), so the terminal's Ctrl+C does not reach it there
/// either. When the runner gives up on it, the processes in its Job Object are
/// stopped, best effort: a job that could not be set up, a descendant started
/// before the command was in it, or a termination that fails leaves processes
/// running (the limits on `AgentProcessGroup::adopt`, `platform/proc/windows.rs`).
///
/// Signalling the command's pid and group is safe only while this runner has
/// not reaped it, because until then the pid cannot be reissued. That rests
/// on an assumption: nothing else in the process reaps these children (no
/// `waitpid(-1)` elsewhere, no inherited `SIGCHLD=SIG_IGN`, under which the
/// kernel reaps them itself). Where a wait fails anyway, ownership is taken
/// to be lost: no signal is sent, and the error says the command may still
/// be running ([`unfinished_stopped`] reads `Some(false)`).
fn run_bounded(
    command: &mut std::process::Command,
    timeout: std::time::Duration,
    cancelled: &dyn Fn() -> bool,
    stop: &dyn Fn(&mut std::process::Child) -> bool,
) -> std::io::Result<CommandOutput> {
    use std::process::Stdio;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: the closure runs in the forked child before `exec`, and
        // calls only setsid(2), which is async-signal-safe and allocates
        // nothing. A forked child is never a process group leader, so it
        // cannot fail with EPERM; any failure aborts the spawn.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Every error return below drops this, which stops the whole tree.
    #[cfg(windows)]
    let tree = crate::platform::proc::ProbeJob::adopt(&child, "bounded command");
    let stop_reading = Arc::new(AtomicBool::new(false));
    let readers = [
        drain(child.stdout.take(), stop_reading.clone()),
        drain(child.stderr.take(), stop_reading.clone()),
    ];
    let finish = |readers: [std::thread::JoinHandle<Vec<u8>>; 2]| {
        stop_reading.store(true, Ordering::SeqCst);
        readers.map(|reader| reader.join().unwrap_or_default())
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        let now = Instant::now();
        let exited = match child.try_wait() {
            Ok(exited) => exited,
            Err(e) => {
                // Not ours to signal any more: see the ownership note above.
                finish(readers);
                return Err(ownership_lost(&e));
            }
        };
        if let Some(status) = exited {
            break status;
        }
        let was_cancelled = cancelled();
        if was_cancelled || now >= deadline {
            let stopped = stop(&mut child);
            if stopped {
                let _ = child.wait();
            } else {
                reap_later(child);
            }
            finish(readers);
            return Err(if was_cancelled {
                cancelled_error(stopped)
            } else {
                timed_out(timeout, stopped)
            });
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    };
    #[cfg(windows)]
    tree.release();
    let until = deadline.min(Instant::now() + EXIT_GRACE);
    while !readers.iter().all(std::thread::JoinHandle::is_finished) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let [stdout, stderr] = finish(readers);
    Ok(CommandOutput {
        success: status.success(),
        code: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

/// A child's output pipe, as [`drain`] reads it.
#[cfg(unix)]
trait Pipe: std::io::Read + std::os::fd::AsRawFd + Send + 'static {}
#[cfg(unix)]
impl<T: std::io::Read + std::os::fd::AsRawFd + Send + 'static> Pipe for T {}
#[cfg(windows)]
trait Pipe: std::io::Read + std::os::windows::io::AsRawHandle + Send + 'static {}
#[cfg(windows)]
impl<T: std::io::Read + std::os::windows::io::AsRawHandle + Send + 'static> Pipe for T {}
#[cfg(not(any(unix, windows)))]
trait Pipe: std::io::Read + Send + 'static {}
#[cfg(not(any(unix, windows)))]
impl<T: std::io::Read + Send + 'static> Pipe for T {}

/// Whether `pipe` has something to read (its end included), waiting at most
/// [`READ_POLL_MS`].
#[cfg(unix)]
fn readable(pipe: &impl Pipe) -> std::io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid `pollfd` for a descriptor `pipe` owns and keeps open
    // for the duration of the call.
    match unsafe { libc::poll(&mut fd, 1, READ_POLL_MS) } {
        -1 => {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                Ok(false)
            } else {
                Err(error)
            }
        }
        0 => Ok(false),
        _ => Ok(true),
    }
}

/// Whether `pipe` has something to read, or has ended, after at most
/// [`READ_POLL_MS`]: an anonymous pipe cannot be waited on, so it is asked how
/// many bytes are there. A failed peek means its write ends are gone, which
/// the read that follows reports as the end.
#[cfg(windows)]
fn readable(pipe: &impl Pipe) -> std::io::Result<bool> {
    let mut available: u32 = 0;
    // SAFETY: `pipe` owns the handle and keeps it open for the call; no buffer
    // is passed, only the out-parameter for the available count.
    let peeked = unsafe {
        windows_sys::Win32::System::Pipes::PeekNamedPipe(
            pipe.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut available,
            std::ptr::null_mut(),
        )
    };
    if peeked == 0 || available > 0 {
        return Ok(true);
    }
    std::thread::sleep(std::time::Duration::from_millis(READ_POLL_MS as u64));
    Ok(false)
}

#[cfg(not(any(unix, windows)))]
fn readable(_pipe: &impl Pipe) -> std::io::Result<bool> {
    Ok(true)
}

/// Read `pipe` on a thread of its own until its end or until `stop` is set,
/// keeping the first [`MAX_CAPTURE_BYTES`]. The pipe is closed when the
/// thread ends.
fn drain(
    pipe: Option<impl Pipe>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let Some(mut pipe) = pipe else {
            return kept;
        };
        let mut buffer = [0u8; 8192];
        while !stop.load(std::sync::atomic::Ordering::SeqCst) {
            match readable(&pipe) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => break,
            }
            match pipe.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_CAPTURE_BYTES - kept.len();
                    kept.extend_from_slice(&buffer[..n.min(room)]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        kept
    })
}

/// Stop a command that outlived its bound: `SIGKILL` its process group (on
/// Unix) and the command itself, then wait up to [`STOP_GRACE`] for it to
/// exit. Returns whether it did, which a command running as root does not.
fn stop_child(child: &mut std::process::Child) -> bool {
    use std::time::{Duration, Instant};

    #[cfg(unix)]
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: kill(2) with a negative pid signals the process group
        // `run_bounded` gave the command, whose id is the command's pid. The
        // command is not reaped yet (`run_bounded` calls this only before
        // its own first successful wait, and nothing else reaps it — the
        // assumption it documents), so that id cannot have been reused for
        // somebody else's group. A failure (EPERM for a group of root's,
        // ESRCH for one already gone) leaves the exit check below to decide.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let deadline = Instant::now() + STOP_GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) | Err(_) => return false,
        }
    }
}

/// Wait for `child`, which could not be stopped, on a thread of its own, so
/// it is reaped whenever it exits instead of staying a zombie.
fn reap_later(mut child: std::process::Child) {
    let _ = std::thread::Builder::new()
        .name("self-upgrade-reaper".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

/// A command that did not run to its end under the runner's watch, as the
/// error [`Host::run_within`] returns: it outlived its bound
/// ([`std::io::ErrorKind::TimedOut`]), it was cancelled
/// ([`std::io::ErrorKind::Interrupted`]), or its exit could not be read
/// ([`ownership_lost`]). The message is for the user; `stopped` is whether
/// the command is known to have stopped, which [`unfinished_stopped`] reads
/// back, and `why` which of the three it was.
#[derive(Debug)]
struct Unfinished {
    why: plan::Interruption,
    stopped: bool,
    message: String,
}

impl std::fmt::Display for Unfinished {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Unfinished {}

/// A command that outlived `timeout`, in words for the user. `stopped` is
/// whether it was stopped; one that was not may still be running.
pub fn timed_out(timeout: std::time::Duration, stopped: bool) -> std::io::Error {
    let within = describe_duration(timeout);
    let message = if stopped {
        format!("it did not finish within {within} and was stopped")
    } else {
        format!(
            "it did not finish within {within} and could not be stopped, so it may still be running"
        )
    };
    std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        Unfinished {
            why: plan::Interruption::TimedOut,
            stopped,
            message,
        },
    )
}

/// A command ended early because the client cancelled it, in words for the
/// user. `stopped` is whether it was stopped; one that was not may still be
/// running.
pub fn cancelled_error(stopped: bool) -> std::io::Error {
    let message = if stopped {
        "it was cancelled and stopped".to_string()
    } else {
        "it was cancelled and could not be stopped, so it may still be running".to_string()
    };
    std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        Unfinished {
            why: plan::Interruption::Cancelled,
            stopped,
            message,
        },
    )
}

/// A command a client did not start because the user had already cancelled
/// the upgrade ([`cli::CliHost`]). Nothing ran, so nothing is left running.
pub fn cancelled_before_start() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        Unfinished {
            why: plan::Interruption::Cancelled,
            stopped: true,
            message: "it was not started, because the upgrade was cancelled".to_string(),
        },
    )
}

/// A command that exited successfully, but whose run the user cancelled
/// before its result was used ([`cli::CliHost`]): the upgrade does not act on
/// it. It is no longer running.
pub fn cancelled_after_exit() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        Unfinished {
            why: plan::Interruption::Cancelled,
            stopped: true,
            message: "it finished, but the upgrade was cancelled before its result was used"
                .to_string(),
        },
    )
}

/// Whether `error` says the command was cancelled ([`cancelled_error`],
/// [`cancelled_before_start`], [`cancelled_after_exit`]).
pub fn was_cancelled(error: &std::io::Error) -> bool {
    unfinished(error).is_some_and(|unfinished| unfinished.why == plan::Interruption::Cancelled)
}

/// A probe's result, unless the user cancelled it: then the error the upgrade
/// stops with, named after the command, so a cancelled probe reads as
/// cancelled rather than as a wrong answer (a missing `--version`, a missing
/// Team ID) by the callers that turn a failed probe into one.
pub(crate) fn unless_cancelled(
    result: std::io::Result<CommandOutput>,
    program: &Path,
    args: &[&OsStr],
) -> Result<std::io::Result<CommandOutput>, UpgradeError> {
    match result {
        Err(error) if was_cancelled(&error) => Err(UpgradeError::CommandFailed {
            command: display_command(program, args),
            detail: error.to_string(),
        }),
        result => Ok(result),
    }
}

/// A command whose wait failed with `error`: it may have been reaped by
/// something else, so its pid is no longer known to be its own and it is not
/// signalled. Whether it finished is not known.
fn ownership_lost(error: &std::io::Error) -> std::io::Error {
    std::io::Error::other(Unfinished {
        why: plan::Interruption::ExitUnread,
        stopped: false,
        message: format!("its exit could not be read ({error}), so it may still be running"),
    })
}

/// For an error [`timed_out`] or [`cancelled_error`] made, or one from a
/// command whose exit could not be read, whether the command is known to
/// have stopped; `None` for any other error.
pub fn unfinished_stopped(error: &std::io::Error) -> Option<bool> {
    unfinished(error).map(|unfinished| unfinished.stopped)
}

fn unfinished(error: &std::io::Error) -> Option<&Unfinished> {
    error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<Unfinished>())
}

/// `duration` in the largest whole unit that fits: "15 minutes", "60
/// seconds", "200 milliseconds".
fn describe_duration(duration: std::time::Duration) -> String {
    let plural = |n: u128, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    let ms = duration.as_millis();
    if ms.is_multiple_of(60_000) && ms > 0 {
        plural(ms / 60_000, "minute")
    } else if ms.is_multiple_of(1000) && ms > 0 {
        plural(ms / 1000, "second")
    } else {
        plural(ms, "millisecond")
    }
}

/// Why an upgrade did not happen. Every message is written for the user.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpgradeError {
    #[error("Cannot find the running dot-agent-deck executable.")]
    NoExecutable,
    #[error("Cannot check for a newer release: {0}")]
    ReleaseLookup(String),
    #[error("Cannot download {url}: {detail}")]
    Download { url: String, detail: String },
    #[error("{manifest} has no entry for {asset}, so it cannot be checked. Nothing was changed.")]
    ChecksumMissing { asset: String, manifest: String },
    #[error(
        "{manifest} lists {asset} more than once with different checksums, so it cannot be checked. Nothing was changed."
    )]
    ChecksumAmbiguous { asset: String, manifest: String },
    #[error(
        "{asset} does not match {manifest} (expected {expected}, got {actual}). Nothing was changed."
    )]
    ChecksumMismatch {
        asset: String,
        manifest: String,
        expected: String,
        actual: String,
    },
    #[error(
        "The build provenance of {manifest} could not be verified, so nothing was changed. `gh attestation verify` said: {detail}"
    )]
    ProvenanceFailed { manifest: String, detail: String },
    #[error(
        "The upgrade plan said build provenance would be checked, but it cannot be now: {reason}. Nothing was changed."
    )]
    ProvenanceUnavailable { reason: String },
    #[error(
        "{path} changed after it was checked (expected {expected}, got {actual}), so it was not installed. Nothing was changed."
    )]
    StagedChanged {
        path: String,
        expected: String,
        actual: String,
    },
    #[error(
        "WARNING: {target} was installed, but it is NOT the verified build (expected {expected}, got {actual}). It was not run. Do not use it: reinstall dot-agent-deck from {release}."
    )]
    InstalledMismatch {
        target: String,
        expected: String,
        actual: String,
        release: String,
    },
    #[error(
        "The download folder {root} is not safe to use: {why}. Nothing was changed. Remove it or make it private to you, then try again."
    )]
    StagingUnsafe { root: String, why: String },
    /// The privilege prompt (`pkexec`) did not install a file that was
    /// downloaded and checked. `install` is the command that installs the
    /// staged file instead, when one can be shown safely.
    #[error("`{command}` failed: {detail}")]
    PrivilegeFailed {
        command: String,
        detail: String,
        install: Option<String>,
        version: String,
    },
    /// A privileged install started and did not complete
    /// ([`UnfinishedInstall`]).
    #[error("`{}` failed: {}", .0.command, .0.detail)]
    InstallUnfinished(Box<UnfinishedInstall>),
    #[error(
        "The downloaded binary reports {actual} instead of dot-agent-deck {expected}. Nothing was changed."
    )]
    VersionMismatch { expected: String, actual: String },
    #[error("The new DOT Deck app failed a check, so nothing was changed: {0}")]
    AppCheckFailed(String),
    /// The Windows installer did not install the release
    /// ([`execute::run_installer`]). `left` is what it left behind.
    #[error("DOT Deck's installer did not install v{version}: {detail}. {left}")]
    InstallerFailed {
        version: String,
        detail: String,
        left: InstallerLeft,
    },
    /// The Windows installer said it finished, but what is installed is not
    /// the release it was for.
    #[error("DOT Deck's installer finished, but {dir} holds {actual} instead of v{version}.")]
    InstallerMismatch {
        dir: String,
        actual: String,
        version: String,
    },
    #[error("`{command}` failed: {detail}")]
    CommandFailed { command: String, detail: String },
    #[error("{0}")]
    Io(String),
    #[error("This install is not upgraded from here: {0}")]
    NotActionable(String),
    /// The user cancelled the upgrade while it downloaded the release, or
    /// later but before it changed the installed copy.
    #[error("The upgrade was cancelled before it changed the installed copy. Nothing was changed.")]
    Cancelled,
    /// `error` stopped the app swap, and the release's disk image could not
    /// be detached afterwards: it is still attached at `mount`.
    #[error("{error}")]
    StillMounted {
        error: Box<UpgradeError>,
        mount: PathBuf,
    },
}

/// A privileged install that started and did not complete: it failed once
/// past the prompt, or did not finish within its bound. Whether the new
/// version is installed is not known from that alone, so `found` is what was
/// found at `target` afterwards — not looked at while the install
/// `may_still_be_running` (`Some`, saying why it was not seen to finish). `install` is the command that installs the
/// verified file again, offered only when `found` shows the target is not the
/// new version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfinishedInstall {
    pub command: String,
    pub detail: String,
    pub may_still_be_running: Option<plan::Interruption>,
    pub target: plan::InstallTarget,
    pub found: plan::Found,
    pub install: Option<String>,
    pub version: String,
}

/// What a Windows installer that did not install the release left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallerLeft {
    /// The previous version, whole.
    Previous,
    /// It could not be stopped, so it may still be replacing files.
    MayStillBeRunning,
    /// Files of the previous version that could not be put back, and why.
    Damaged(String),
}

impl std::fmt::Display for InstallerLeft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Previous => f.write_str("Nothing was changed."),
            Self::MayStillBeRunning => f.write_str(
                "It may still be running. Wait a few minutes, then restart DOT Deck and look at its version.",
            ),
            Self::Damaged(why) => write!(
                f,
                "The previous version could not be put back ({why}). Install DOT Deck again."
            ),
        }
    }
}

impl UpgradeError {
    /// Whether what this error stopped may still be changing the copy, so
    /// that starting it again would race it.
    pub fn may_still_be_running(&self) -> bool {
        match self {
            Self::InstallUnfinished(unfinished) => unfinished.may_still_be_running.is_some(),
            Self::InstallerFailed { left, .. } => *left == InstallerLeft::MayStillBeRunning,
            _ => false,
        }
    }

    /// What the user can do instead, shown after the error itself: for a
    /// failed privilege prompt, the command that installs the file that was
    /// already downloaded and checked, or how to upgrade manually when that
    /// command cannot be shown safely; for an install that did not complete,
    /// what was found and how to check it.
    pub fn fallback(&self) -> Vec<PlanLine> {
        match self {
            Self::StillMounted { error, mount } => {
                let mut lines = error.fallback();
                lines.extend(execute::still_mounted(mount));
                lines
            }
            Self::PrivilegeFailed {
                install: Some(command),
                ..
            } => vec![
                PlanLine::Text(plan::PROMPT_FAILED.to_string()),
                PlanLine::Command(command.clone()),
            ],
            Self::PrivilegeFailed {
                install: None,
                version,
                ..
            } => vec![PlanLine::Text(plan::manual_upgrade_line(version))],
            Self::InstallUnfinished(unfinished) => plan::install_unfinished_lines(
                &unfinished.target,
                &unfinished.found,
                unfinished.may_still_be_running,
                unfinished.install.as_deref(),
                &unfinished.version,
            ),
            Self::InstallerFailed {
                left: InstallerLeft::Previous | InstallerLeft::Damaged(_),
                version,
                ..
            }
            | Self::InstallerMismatch { version, .. } => Platform::WindowsAmd64
                .desktop_asset()
                .map(|asset| plan::release_asset_url(version, asset))
                .map(|url| PlanLine::Text(plan::installer_line(&url)))
                .into_iter()
                .collect(),
            _ => Vec::new(),
        }
    }
}

impl From<std::io::Error> for UpgradeError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

/// Run `program args` through `host` for at most `timeout`, mapping a
/// failure, a timeout included, to [`UpgradeError::CommandFailed`] named
/// after the command line.
pub(crate) fn run_checked(
    host: &dyn Host,
    program: &Path,
    args: &[&OsStr],
    timeout: std::time::Duration,
) -> Result<CommandOutput, UpgradeError> {
    let command = display_command(program, args);
    let output =
        host.run_within(program, args, timeout)
            .map_err(|e| UpgradeError::CommandFailed {
                command: command.clone(),
                detail: e.to_string(),
            })?;
    if output.success {
        Ok(output)
    } else {
        let detail = failure_detail(&output);
        Err(UpgradeError::CommandFailed { command, detail })
    }
}

/// How a command that exited unsuccessfully failed: its stderr, or its exit.
pub(crate) fn failure_detail(output: &CommandOutput) -> String {
    match output.stderr.trim() {
        "" => match output.code {
            Some(code) => format!("exit {code}"),
            None => "killed by a signal".to_string(),
        },
        stderr => stderr.to_string(),
    }
}

/// A command line as a user would type it into a POSIX shell.
pub(crate) fn display_command(program: &Path, args: &[&OsStr]) -> String {
    std::iter::once(program.as_os_str())
        .chain(args.iter().copied())
        .map(|word| shell_word(&word.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `word` quoted for a POSIX shell when it needs to be.
pub(crate) fn shell_word(word: &str) -> String {
    crate::platform::paths::shell_quote_if_needed(word)
}

/// The version `binary --version` reports, without a leading `v`, or `None`
/// when it does not answer as dot-agent-deck.
pub fn reported_version(host: &dyn Host, binary: &Path) -> Option<String> {
    reported_version_from(host.run(binary, &[OsStr::new("--version")]))
}

/// [`reported_version`], except that a cancelled `--version` is the error
/// the upgrade stops with ([`unless_cancelled`]).
pub(crate) fn reported_version_unless_cancelled(
    host: &dyn Host,
    binary: &Path,
) -> Result<Option<String>, UpgradeError> {
    let args = [OsStr::new("--version")];
    unless_cancelled(host.run(binary, &args), binary, &args).map(reported_version_from)
}

/// The version a `--version` run reports ([`reported_version`]).
fn reported_version_from(output: std::io::Result<CommandOutput>) -> Option<String> {
    let output = output.ok()?;
    if !output.success {
        return None;
    }
    let version = crate::version::parse_version_output(&output.stdout)?;
    Some(version.strip_prefix('v').unwrap_or(&version).to_string())
}

/// The release channel `installation` follows: `Prerelease` for the
/// `dot-agent-deck-beta` Homebrew formula or Scoop manifest, which only ever
/// receive prereleases, or for any copy whose own version is a prerelease; `Stable`
/// otherwise. Each copy on the machine is planned on its own channel
/// ([`plan::plan`]), so a stable copy beside a prerelease one is never offered
/// a prerelease, and a copy on the beta formula is offered only a prerelease
/// ([`plan::Releases`]).
pub fn release_channel(installation: &Installation) -> ReleaseChannel {
    match installation.method {
        InstallMethod::Homebrew {
            formula: HomebrewFormula::Beta,
            ..
        }
        | InstallMethod::Scoop {
            manifest: scoop::ScoopManifest::Beta,
            ..
        } => ReleaseChannel::Prerelease,
        _ => ReleaseChannel::of_version(&installation.version),
    }
}

/// Whether `latest` is a newer release than `current` (both with or without a
/// leading `v`). An unparseable version is never newer, and nothing is newer
/// than a `current` that does not know its own version.
pub fn is_newer(current: &str, latest: &str) -> bool {
    // Issue #326: a build that does not know its own version carries the
    // `0.1.0` placeholder marked `+unknown`. Read as `0.1.0` it would be
    // offered every release, on every check, forever.
    if crate::version::is_unknown_version(current) {
        return false;
    }
    let Ok(current) = semver::Version::parse(current.strip_prefix('v').unwrap_or(current)) else {
        return false;
    };
    crate::version::should_notify(&current, latest).is_some()
}

// Real subprocesses through `/bin/sh`; `windows_tests` has the Windows ones.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const SH: &str = "/bin/sh";

    #[test]
    fn host_001_a_command_past_its_bound_is_stopped_and_named() {
        let started = Instant::now();
        let err = SystemHost::default()
            .run_within(
                Path::new(SH),
                &[OsStr::new("-c"), OsStr::new("sleep 30")],
                Duration::from_millis(200),
            )
            .unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        assert_eq!(
            err.to_string(),
            "it did not finish within 200 milliseconds and was stopped"
        );

        // As an upgrade step, the error names the command that timed out.
        let err = run_checked(
            &SystemHost::default(),
            Path::new(SH),
            &[OsStr::new("-c"), OsStr::new("sleep 30")],
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "`/bin/sh -c 'sleep 30'` failed: it did not finish within 200 milliseconds and was stopped"
        );
    }

    #[test]
    fn host_002_a_command_inside_its_bound_answers_in_full() {
        let output = SystemHost::default()
            .run_within(
                Path::new(SH),
                &[
                    OsStr::new("-c"),
                    OsStr::new("echo out; echo err >&2; exit 3"),
                ],
                Duration::from_secs(10),
            )
            .unwrap();
        assert_eq!(
            output,
            CommandOutput {
                success: false,
                code: Some(3),
                stdout: "out\n".into(),
                stderr: "err\n".into(),
            }
        );
    }

    #[test]
    fn host_003_the_bounds_are_ordered_and_described() {
        assert!(PROBE_TIMEOUT < VERIFY_TIMEOUT && VERIFY_TIMEOUT < INSTALL_TIMEOUT);
        assert_eq!(describe_duration(INSTALL_TIMEOUT), "15 minutes");
        assert_eq!(describe_duration(VERIFY_TIMEOUT), "1 minute");
        assert_eq!(describe_duration(PROBE_TIMEOUT), "15 seconds");
        assert_eq!(
            timed_out(INSTALL_TIMEOUT, false).to_string(),
            "it did not finish within 15 minutes and could not be stopped, so it may still be running"
        );
    }

    /// Whether `pid` has been reaped: `kill(pid, 0)` answers `ESRCH` only
    /// once nothing holds the pid, a zombie included.
    fn reaped(pid: i32) -> bool {
        // SAFETY: signal 0 checks only that the pid exists; nothing is sent.
        let rc = unsafe { libc::kill(pid, 0) };
        rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    /// Whether `pid` has exited: reaped, or a zombie waiting for its parent.
    fn exited(pid: i32) -> bool {
        reaped(pid)
            || std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .ok()
                .and_then(|stat| {
                    let (_, rest) = stat.rsplit_once(')')?;
                    rest.split_whitespace().next().map(|state| state == "Z")
                })
                .unwrap_or(false)
    }

    fn eventually(what: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        what()
    }

    fn pid_in(file: &Path) -> i32 {
        assert!(
            eventually(|| std::fs::read_to_string(file).is_ok_and(|s| s.ends_with('\n'))),
            "{} was never written",
            file.display()
        );
        std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// Scenario: a command starts a descendant that keeps writing to the
    /// inherited stdout without end, then exits. The call returns soon after
    /// the command exits, well inside its bound, with the head of the output
    /// capped at `MAX_CAPTURE_BYTES`, and the descendant, whose pipe is
    /// closed, dies of it.
    #[test]
    fn host_004_a_descendant_holding_the_pipes_neither_holds_the_call_nor_grows_the_capture() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("writer.pid");
        let script = format!(
            "yes aaaaaaaaaaaaaaa & echo $! > '{}'; sleep 1; exit 0",
            pid_file.display()
        );
        let started = Instant::now();
        let output = SystemHost::default()
            .run_within(
                Path::new(SH),
                &[OsStr::new("-c"), OsStr::new(&script)],
                Duration::from_secs(30),
            )
            .unwrap();
        let writer = pid_in(&pid_file);
        let elapsed = started.elapsed();
        let writer_died = eventually(|| exited(writer));
        if !writer_died {
            // SAFETY: the pid was just read from the writer itself.
            unsafe { libc::kill(writer, libc::SIGKILL) };
        }
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
        assert!(output.success);
        assert_eq!(output.stdout.len(), MAX_CAPTURE_BYTES);
        assert!(output.stdout.starts_with("aaaaaaaaaaaaaaa\n"));
        assert!(writer_died, "the descendant kept writing to a closed pipe");
    }

    /// Scenario: a command that starts a descendant and then hangs is run
    /// past its bound. The whole process group is stopped, so the descendant
    /// dies with the command rather than running on.
    #[test]
    fn host_005_a_timed_out_command_is_stopped_with_its_descendants() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("descendant.pid");
        let script = format!("sleep 60 & echo $! > '{}'; sleep 60", pid_file.display());
        let err = SystemHost::default()
            .run_within(
                Path::new(SH),
                &[OsStr::new("-c"), OsStr::new(&script)],
                Duration::from_millis(500),
            )
            .unwrap_err();
        let descendant = pid_in(&pid_file);
        let died = eventually(|| exited(descendant));
        if !died {
            // SAFETY: the pid was just read from the descendant itself.
            unsafe { libc::kill(descendant, libc::SIGKILL) };
        }
        assert_eq!(
            err.to_string(),
            "it did not finish within 500 milliseconds and was stopped"
        );
        assert!(died, "the descendant outlived its timed-out command");
    }

    /// Scenario: a command outlives its bound and cannot be stopped, as a
    /// command `pkexec` runs as root cannot be. The kill is faked to be
    /// refused (a real root child is impractical in a test); the error says
    /// it may still be running, and once it exits on its own it is reaped
    /// rather than left a zombie.
    #[test]
    fn host_006_a_child_whose_kill_is_refused_is_reaped_later() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("child.pid");
        let script = format!("echo $$ > '{}'; sleep 1", pid_file.display());
        let mut command = std::process::Command::new(SH);
        command.args(["-c", &script]);
        let refuse = |_: &mut std::process::Child| false;
        let err =
            run_bounded(&mut command, Duration::from_millis(300), &|| false, &refuse).unwrap_err();
        assert_eq!(
            err.to_string(),
            "it did not finish within 300 milliseconds and could not be stopped, so it may still be running"
        );
        let child = pid_in(&pid_file);
        assert!(!reaped(child), "the child was not yet due to exit");
        assert!(
            eventually(|| reaped(child)),
            "the child that could not be stopped was never reaped"
        );
    }

    /// Marks a process as the re-exec'd half of a test: the test runs its
    /// child body instead of re-executing itself again.
    const REEXEC_CHILD: &str = "DOT_AGENT_DECK_SELF_UPGRADE_REEXEC_CHILD";

    /// Run the test at `path` (as libtest names it) again in a process of its
    /// own, marked with [`REEXEC_CHILD`], and return its output once it
    /// exits. For a test that changes something process-wide, or needs a
    /// process with a controlling terminal of its own.
    pub(super) fn reexec(path: &str) -> std::process::Output {
        let exe = std::env::current_exe().expect("current_exe: this is a test binary");
        let output = std::process::Command::new(exe)
            .args(["--exact", path, "--nocapture", "--test-threads=1"])
            .env(REEXEC_CHILD, "1")
            .output()
            .expect("re-exec this test binary");
        assert_child_passed(
            &output.status,
            &String::from_utf8_lossy(&output.stdout),
            &String::from_utf8_lossy(&output.stderr),
        );
        output
    }

    /// That the re-exec'd half exited 0 having run exactly one test: a filter
    /// that matched nothing exits 0 too.
    fn assert_child_passed(status: &std::process::ExitStatus, stdout: &str, stderr: &str) {
        assert!(
            status.success() && stdout.contains("1 passed"),
            "the re-exec'd test failed or did not run\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
    }

    pub(super) fn is_reexec_child() -> bool {
        std::env::var_os(REEXEC_CHILD).is_some()
    }

    /// Run the test at `path` again as [`reexec`] does, but as the leader of
    /// a session of its own whose controlling terminal is a fresh PTY, so it
    /// stands where the CLI stands on a user's terminal: the terminal's
    /// foreground process group.
    fn reexec_on_a_terminal(path: &str) {
        use portable_pty::{CommandBuilder, PtySize, native_pty_system};
        use std::io::Read;

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 200,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open a PTY");
        let exe = std::env::current_exe().expect("current_exe: this is a test binary");
        let mut command = CommandBuilder::new(exe);
        command.args(["--exact", path, "--nocapture", "--test-threads=1"]);
        command.env(REEXEC_CHILD, "1");
        let mut child = pair
            .slave
            .spawn_command(command)
            .expect("re-exec this test binary on the PTY");
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().expect("PTY reader");
        let output = std::thread::spawn(move || {
            let mut output = Vec::new();
            let mut buffer = [0u8; 4096];
            // The read fails (EIO) once the child's side is closed.
            while let Ok(n) = reader.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                output.extend_from_slice(&buffer[..n]);
            }
            String::from_utf8_lossy(&output).into_owned()
        });
        let status = child.wait().expect("wait for the re-exec'd test");
        drop(pair.master);
        let output = output.join().unwrap_or_default();
        assert!(
            status.success() && output.contains("1 passed"),
            "the re-exec'd test failed or did not run\n--- terminal ---\n{output}"
        );
    }

    /// Scenario: run from a process whose controlling terminal is a PTY, as
    /// the CLI runs on a user's terminal, a command opens `/dev/tty` and
    /// reads from it. It has no controlling terminal, so the open fails at
    /// once and the command exits with an error, well inside its 10 s bound,
    /// rather than being stopped by `SIGTTIN` as a background job and looking
    /// hung until the bound.
    #[test]
    fn host_008_a_command_that_opens_the_terminal_fails_at_once() {
        if !is_reexec_child() {
            reexec_on_a_terminal(
                "self_upgrade::tests::host_008_a_command_that_opens_the_terminal_fails_at_once",
            );
            return;
        }
        assert!(
            std::fs::File::open("/dev/tty").is_ok(),
            "the re-exec'd half must have a controlling terminal, or this proves nothing"
        );
        let started = Instant::now();
        let result = SystemHost::default().run_within(
            Path::new(SH),
            &[OsStr::new("-c"), OsStr::new("read line < /dev/tty")],
            Duration::from_secs(10),
        );
        let elapsed = started.elapsed();
        let output = result.expect("the command ends on its own, inside its bound");
        assert!(!output.success, "{output:?}");
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    }

    /// Scenario: a command that started a descendant and then waits on it is
    /// run through the cancellable path with a 60 s bound, and the client
    /// cancels it once both are running. The call returns "cancelled" within
    /// `STOP_GRACE` of the cancellation, the shell is reaped, and its descendant
    /// has exited. On Linux, repeat in an isolated subreaper that leaves the
    /// exited descendant unreaped until after these checks.
    #[test]
    fn host_009_a_cancelled_command_is_stopped_with_its_group() {
        #[cfg(target_os = "linux")]
        if is_reexec_child() {
            // SAFETY: only this test runs in this re-exec'd process; becoming
            // a subreaper changes no other test's orphan adoption or reaping.
            assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }, 0);
        }
        let dir = tempfile::tempdir().unwrap();
        let command_pid = dir.path().join("command.pid");
        let descendant_pid = dir.path().join("descendant.pid");
        let script = format!(
            "sleep 60 & echo $! > '{}'; echo $$ > '{}'; wait",
            descendant_pid.display(),
            command_pid.display()
        );
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired_at = std::sync::Arc::new(std::sync::Mutex::new(None));
        let canceller = {
            let (cancel, fired_at) = (cancel.clone(), fired_at.clone());
            let (command_pid, descendant_pid) = (command_pid.clone(), descendant_pid.clone());
            std::thread::spawn(move || {
                let (command, descendant) = (pid_in(&command_pid), pid_in(&descendant_pid));
                *fired_at.lock().unwrap() = Some(Instant::now());
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                (command, descendant)
            })
        };
        let flag = cancel.clone();
        let result = SystemHost::default().run_within_cancellable(
            Path::new(SH),
            &[OsStr::new("-c"), OsStr::new(&script)],
            Duration::from_secs(60),
            &move || flag.load(std::sync::atomic::Ordering::SeqCst),
        );
        let returned_at = Instant::now();
        let (command, descendant) = canceller.join().unwrap();
        #[cfg(target_os = "linux")]
        let _delayed_reaper = is_reexec_child().then(|| {
            struct AdoptedDescendant(i32);
            impl Drop for AdoptedDescendant {
                fn drop(&mut self) {
                    // Reap only after the lifecycle assertions, including on
                    // panic. Kill a surviving fixture child before waiting.
                    // SAFETY: this pid belongs to our adopted fixture child.
                    unsafe {
                        if !exited(self.0) {
                            libc::kill(self.0, libc::SIGKILL);
                        }
                        libc::waitpid(self.0, std::ptr::null_mut(), 0);
                    }
                }
            }
            AdoptedDescendant(descendant)
        });
        let descendant_died = eventually(|| exited(descendant));
        if !descendant_died {
            // SAFETY: the pid was just read from the descendant itself.
            unsafe { libc::kill(descendant, libc::SIGKILL) };
        }
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Interrupted, "{err:?}");
        assert_eq!(err.to_string(), "it was cancelled and stopped");
        assert_eq!(unfinished_stopped(&err), Some(true));
        let fired_at = fired_at.lock().unwrap().expect("the cancellation fired");
        assert!(
            returned_at.duration_since(fired_at) < STOP_GRACE,
            "{:?}",
            returned_at.duration_since(fired_at)
        );
        assert!(reaped(command), "the cancelled command was not reaped");
        // The fixture's group contains just the shell and this descendant.
        // A zombie has exited but still makes kill(-pgid, 0) succeed until
        // its parent reaps it, so group existence cannot prove it is running.
        assert!(
            descendant_died,
            "the descendant outlived its cancelled command"
        );
        #[cfg(target_os = "linux")]
        if is_reexec_child() {
            assert!(
                !reaped(descendant),
                "the delayed-reaper regression must retain the exited descendant"
            );
        } else {
            reexec("self_upgrade::tests::host_009_a_cancelled_command_is_stopped_with_its_group");
        }
    }

    /// Scenario: something else in the process reaps the command first, as
    /// the kernel does for every child under an inherited `SIGCHLD=SIG_IGN`,
    /// so the runner's own wait fails. The call returns an error and sends no
    /// signal: the pid may already be somebody else's.
    #[test]
    fn host_007_a_child_reaped_elsewhere_is_never_signalled() {
        if !is_reexec_child() {
            reexec("self_upgrade::tests::host_007_a_child_reaped_elsewhere_is_never_signalled");
            return;
        }
        // SAFETY: this process is the re-exec'd half running this one test
        // on one thread, so the disposition changes nothing else.
        unsafe {
            libc::signal(libc::SIGCHLD, libc::SIG_IGN);
        }
        let signalled = std::sync::atomic::AtomicBool::new(false);
        let stop = |_: &mut std::process::Child| {
            signalled.store(true, std::sync::atomic::Ordering::SeqCst);
            true
        };
        let mut command = std::process::Command::new(SH);
        command.args(["-c", "exit 0"]);
        let err = run_bounded(&mut command, Duration::from_secs(10), &|| false, &stop).unwrap_err();
        assert!(
            !signalled.load(std::sync::atomic::Ordering::SeqCst),
            "a child the runner did not reap itself was signalled: {err}"
        );
        assert_eq!(unfinished_stopped(&err), Some(false), "{err:?}");
        assert!(
            err.to_string().ends_with("so it may still be running"),
            "{err}"
        );
    }
}

/// The bounded runner and [`SystemHost`] with real Windows programs.
#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn cmd(line: &str, bound: Duration) -> std::io::Result<CommandOutput> {
        let shell = std::env::var_os("ComSpec").expect("Windows sets ComSpec");
        let args: Vec<&OsStr> = std::iter::once("/C")
            .chain(line.split(' '))
            .map(OsStr::new)
            .collect();
        SystemHost::default().run_within(Path::new(&shell), &args, bound)
    }

    #[test]
    fn host_windows_001_output_and_exit_code_are_captured() {
        let output = cmd("echo out& exit 3", Duration::from_secs(30)).unwrap();
        assert_eq!(output.code, Some(3));
        assert_eq!(output.stdout.trim(), "out");
    }

    #[test]
    fn host_windows_002_a_command_past_its_bound_is_stopped() {
        let started = Instant::now();
        let error = SystemHost::default()
            .run_within(
                Path::new(r"C:\Windows\System32\PING.EXE"),
                &["-n", "60", "127.0.0.1"].map(OsStr::new),
                Duration::from_millis(500),
            )
            .unwrap_err();
        assert_eq!(unfinished_stopped(&error), Some(true), "{error}");
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    /// Scenario: a command starts a program that inherits its output and keeps
    /// running, then exits. The call returns soon after the command does,
    /// instead of waiting for that program to close the output.
    #[test]
    fn host_windows_003_a_descendant_holding_the_output_does_not_hold_the_call() {
        let started = Instant::now();
        let output = cmd("start /B ping -n 30 127.0.0.1", Duration::from_secs(60)).unwrap();
        assert!(output.success);
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn host_windows_004_programs_are_found_by_extension_and_paths_are_not_verbatim() {
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh.exe");
        std::fs::write(&gh, b"MZ").unwrap();
        let host = SystemHost {
            path: Some(dir.path().into()),
        };
        assert_eq!(host.find_program("gh"), Some(gh.clone()));
        let canonical = host.canonicalize(&gh).unwrap();
        assert!(
            !canonical.to_string_lossy().starts_with(r"\\?\"),
            "{}",
            canonical.display()
        );
        assert!(canonical.is_file());
    }

    /// Scenario: a command that is still running at its bound started a program
    /// of its own. Both are stopped, not the command alone.
    #[test]
    fn host_windows_005_what_a_stopped_command_started_is_stopped_too() {
        use crate::platform::proc::lingering_launcher::{BOUND, LingeringLauncher};
        let launcher = LingeringLauncher::new("tool", true);
        let error = SystemHost::default()
            .run_within(&launcher.program, &[], BOUND)
            .unwrap_err();
        assert_eq!(unfinished_stopped(&error), Some(true), "{error}");
        launcher.assert_child_stopped();
    }
}

#[cfg(test)]
pub(crate) mod test_host {
    //! A fake [`Host`]: a set of files, a table of command answers, and a log
    //! of what ran.

    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;

    type Handler = Box<dyn Fn(&[String]) -> std::io::Result<CommandOutput> + Send + Sync>;

    #[derive(Default)]
    pub struct FakeHost {
        pub executables: HashSet<PathBuf>,
        pub files: HashSet<PathBuf>,
        pub links: HashMap<PathBuf, PathBuf>,
        pub writable: HashSet<PathBuf>,
        pub path: Vec<PathBuf>,
        pub home: Option<PathBuf>,
        pub env: HashMap<String, std::ffi::OsString>,
        /// What [`Host::read_text`] answers, by path.
        pub texts: HashMap<PathBuf, String>,
        /// What [`Host::registry_string`] answers, by key and value name. Shared,
        /// so a handler can change it as an installer does.
        pub registry: std::sync::Arc<Mutex<HashMap<(String, String), String>>>,
        pub wsl: bool,
        pub answers: HashMap<String, CommandOutput>,
        pub handlers: HashMap<String, Handler>,
        pub log: Mutex<Vec<String>>,
        /// Each command line run, with the bound it was given.
        pub bounds: Mutex<Vec<(String, std::time::Duration)>>,
        /// What [`Host::cancelled`] answers. Shared, so a handler can cancel
        /// the upgrade while it runs.
        pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
        /// When set, [`Host::sync_dir`] fails instead of syncing.
        pub dir_sync_fails: bool,
    }

    pub fn ok(stdout: &str) -> CommandOutput {
        CommandOutput {
            success: true,
            code: Some(0),
            stdout: stdout.to_string(),
            stderr: String::new(),
        }
    }

    pub fn fail(stderr: &str) -> CommandOutput {
        CommandOutput {
            success: false,
            code: Some(1),
            stdout: String::new(),
            stderr: stderr.to_string(),
        }
    }

    impl FakeHost {
        pub fn new() -> Self {
            Self::default()
        }

        /// An executable at `path`.
        pub fn exe(mut self, path: &str) -> Self {
            self.executables.insert(PathBuf::from(path));
            self.files.insert(PathBuf::from(path));
            self
        }

        /// A deck binary at `path` that answers `--version` with `version`.
        pub fn deck(self, path: &str, version: &str) -> Self {
            self.exe(path).answer(
                &format!("{path} --version"),
                ok(&format!("dot-agent-deck {version}\n")),
            )
        }

        // Used only by Unix-gated tests.
        #[cfg(unix)]
        pub fn link(mut self, from: &str, to: &str) -> Self {
            self.links.insert(PathBuf::from(from), PathBuf::from(to));
            self
        }

        pub fn writable(mut self, dir: &str) -> Self {
            self.writable.insert(PathBuf::from(dir));
            self
        }

        // Used only by Unix-gated tests.
        #[cfg(unix)]
        pub fn on_path(mut self, dir: &str) -> Self {
            self.path.push(PathBuf::from(dir));
            self
        }

        pub fn env(mut self, name: &str, value: &str) -> Self {
            self.env.insert(name.to_string(), value.into());
            self
        }

        /// A file at `path` holding `text`.
        pub fn text(mut self, path: &str, text: &str) -> Self {
            self.texts.insert(PathBuf::from(path), text.to_string());
            self
        }

        /// The registry value `name` in `key`, holding `text`.
        pub fn registry(self, key: &str, name: &str, text: &str) -> Self {
            self.registry
                .lock()
                .unwrap()
                .insert((key.to_string(), name.to_string()), text.to_string());
            self
        }

        pub fn home(mut self, dir: &str) -> Self {
            self.home = Some(PathBuf::from(dir));
            self
        }

        // Used only by Unix-gated tests.
        #[cfg(unix)]
        pub fn wsl(mut self) -> Self {
            self.wsl = true;
            self
        }

        /// What `command_line` (program and arguments joined by spaces)
        /// answers.
        pub fn answer(mut self, command_line: &str, output: CommandOutput) -> Self {
            self.answers.insert(command_line.to_string(), output);
            self
        }

        /// Run `handler` for every invocation of `program`.
        pub fn handle(
            self,
            program: &str,
            handler: impl Fn(&[String]) -> CommandOutput + Send + Sync + 'static,
        ) -> Self {
            self.handle_io(program, move |args| Ok(handler(args)))
        }

        /// [`Self::handle`] for a handler that can fail to run the command,
        /// a timeout ([`super::timed_out`]) included.
        pub fn handle_io(
            mut self,
            program: &str,
            handler: impl Fn(&[String]) -> std::io::Result<CommandOutput> + Send + Sync + 'static,
        ) -> Self {
            self.handlers.insert(program.to_string(), Box::new(handler));
            self
        }

        pub fn ran(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }

        /// The bound the command line starting with `prefix` was run with.
        pub fn bound_of(&self, prefix: &str) -> Option<std::time::Duration> {
            self.bounds
                .lock()
                .unwrap()
                .iter()
                .find(|(line, _)| line.starts_with(prefix))
                .map(|(_, bound)| *bound)
        }
    }

    impl Host for FakeHost {
        fn registry_string(&self, key: &str, name: &str) -> Option<String> {
            self.registry
                .lock()
                .unwrap()
                .get(&(key.to_string(), name.to_string()))
                .cloned()
        }

        fn set_registry_string(
            &self,
            key: &str,
            name: &str,
            text: Option<&str>,
        ) -> std::io::Result<()> {
            let mut registry = self.registry.lock().unwrap();
            let value = (key.to_string(), name.to_string());
            match text {
                Some(text) => registry.insert(value, text.to_string()),
                None => registry.remove(&value),
            };
            Ok(())
        }

        fn read_text(&self, path: &Path) -> Option<String> {
            self.texts.get(path).cloned()
        }

        fn run_within(
            &self,
            program: &Path,
            args: &[&OsStr],
            timeout: std::time::Duration,
        ) -> std::io::Result<CommandOutput> {
            let words: Vec<String> = std::iter::once(program.as_os_str())
                .chain(args.iter().copied())
                .map(|w| w.to_string_lossy().into_owned())
                .collect();
            let line = words.join(" ");
            self.log.lock().unwrap().push(line.clone());
            self.bounds.lock().unwrap().push((line.clone(), timeout));
            if let Some(handler) = self.handlers.get(&words[0]) {
                return handler(&words[1..]);
            }
            match self.answers.get(&line) {
                Some(output) => Ok(output.clone()),
                None if self.executables.contains(program) => Ok(fail("no answer configured")),
                None => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
            }
        }

        fn find_program(&self, name: &str) -> Option<PathBuf> {
            self.path
                .iter()
                .map(|dir| dir.join(name))
                .find(|candidate| self.is_executable(candidate))
        }

        fn is_executable(&self, path: &Path) -> bool {
            let path = self.links.get(path).map_or(path, PathBuf::as_path);
            self.executables.contains(path)
        }

        fn exists(&self, path: &Path) -> bool {
            self.files.contains(path)
                || self.links.contains_key(path)
                || self.files.iter().any(|file| file.starts_with(path))
        }

        fn canonicalize(&self, path: &Path) -> Option<PathBuf> {
            if let Some(target) = self.links.get(path) {
                return Some(target.clone());
            }
            self.exists(path).then(|| path.to_path_buf())
        }

        fn dir_writable(&self, dir: &Path) -> bool {
            self.writable.contains(dir)
        }

        fn home(&self) -> Option<PathBuf> {
            self.home.clone()
        }

        fn env(&self, name: &str) -> Option<std::ffi::OsString> {
            self.env.get(name).cloned()
        }

        fn is_wsl(&self) -> bool {
            self.wsl
        }
        fn cancelled(&self) -> bool {
            self.cancel.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn sync_dir(&self, dir: &Path) -> std::io::Result<()> {
            if self.dir_sync_fails {
                return Err(std::io::Error::other("the folder could not be synced"));
            }
            sync_dir_on_disk(dir)
        }
    }
}
