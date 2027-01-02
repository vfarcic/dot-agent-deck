//! Process lifecycle: agent teardown + daemon-stop termination + orphan
//! watchdog (PRD #42 M1, lifted from `agent_pty.rs`, `build_version_handshake.rs`,
//! and `daemon.rs`).
//!
//! Unix uses POSIX signals: `killpg(SIGTERM/SIGKILL)` to tear down an agent's
//! whole process group, `kill(SIGTERM/SIGKILL)` to stop the daemon by PID, and
//! `getppid` for the (test-only) orphan watchdog. Windows (PRD #163 M3) has no
//! signal analogue and splits the two jobs apart:
//!
//! - **Agent teardown** — each agent is adopted into a **Job Object** at spawn
//!   ([`AgentProcessGroup`]) and the whole descendant tree is reaped with
//!   `TerminateJobObject`, the unconditional backstop that stands in for
//!   `killpg(SIGKILL)`. In the SIGTERM grace window nothing is sent: the agent has
//!   that long to end by itself, see the windows backend for why.
//! - **Daemon stop** — the graceful half is not a signal at all but the existing,
//!   cross-platform `KIND_SHUTDOWN`/ACK protocol frame; only the force escalation
//!   is platform code (`TerminateProcess`). Which of the two a platform uses is
//!   declared by [`GRACEFUL_STOP_DELIVERY`] so the shared caller
//!   ([`crate::build_version_handshake::terminate_daemon_graceful`]) never
//!   branches on `cfg` and the wire format stays identical everywhere. Because
//!   that escalation names a *pid* long after the target was probed,
//!   [`pin_process`] lets the caller hold the target's identity across the whole
//!   sequence — a real handle on Windows, a documented no-op on Unix.
//!
//! Note: peer-credential PID *discovery* (`SO_PEERCRED`) lives in
//! [`crate::platform::peercred`]; this module only owns kill/teardown.
//!
//! PRD #386 M1/M2 adds a second, read-only concern alongside teardown: the
//! **descendant-process scan** the shell-activity signal is built on. Its
//! cross-platform half — [`ProcessInfo`], [`descendants`] and the structural
//! [`descendant_shell_activity`] discriminator — lives in `scan.rs` and
//! compiles everywhere; only the act of sampling the machine is platform code
//! (`ps` on Unix, an unconditional `None` on Windows, matching
//! [`foreground_pgid`]'s existing contract). It comes in two flavours:
//! [`process_table`], which blocks the calling thread, and
//! [`process_table_async`], which the daemon's poll loop uses so a wedged `ps`
//! cannot stall a Tokio worker and so a [`tokio::time::timeout`] can genuinely
//! kill it (issue #429).

mod scan;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub use scan::{
    AgentServer, CLAUDE_BASH_TOOL_SHAPE, CommandLine, CommandSessions, CommandWrapper,
    MEASURED_SHELL_TOOL_SHAPES, OPENCODE_PROCESS_DAEMON, ProcessInfo, ShellToolShape,
    codex_app_server_daemon_candidates, command_line_targets, command_sessions_in_pane,
    descendant_shell_activity, descendants, detached_descendants, fill_command_lines,
    is_codex_app_server_daemon_executable, is_opencode_private_server_command,
    is_opencode_process_daemon_command, qualifying_command_sessions,
    qualifying_command_sessions_in_pane, qualifying_command_sessions_with_server,
    shell_tool_candidates,
};

/// What a single-agent teardown learned about the direct child's exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildTermination {
    /// `try_wait` collected an exit status.
    Reaped,
    /// The child still had not reported an exit when the reap deadline expired.
    /// The kill flag says whether the forced-termination mechanism reported an
    /// error; `true` is not proof that the child has exited or will exit.
    Unreaped { kill_reported_ok: bool },
}

/// Poll a direct child's exit without ever entering its potentially unbounded
/// blocking `wait`. Errors are not evidence of an exit, so they keep polling
/// until the same deadline as a child that reports `None`.
fn reap_child_with_deadline(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    deadline: std::time::Duration,
) -> bool {
    let deadline = std::time::Instant::now() + deadline;
    loop {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Result of delivering the daemon-stop graceful signal to a PID via
/// [`terminate_pid`].
///
/// The distinction matters to
/// [`crate::build_version_handshake::terminate_daemon_graceful`]: `Delivered`
/// means the signal reached a live process that may still be shutting down, so
/// the caller must poll for it to disappear (and possibly escalate to
/// [`force_kill_pid`]); `AlreadyGone` means the target PID no longer existed
/// (`ESRCH` on Unix, `ERROR_INVALID_PARAMETER` from `OpenProcess` — or an
/// already-signalled exit code — on Windows), so there is nothing to wait for
/// and the caller can report `Stopped` immediately. This mirrors `main`, where an
/// `ESRCH` from the `SIGTERM` `kill(2)` short-circuited straight to
/// `Ok(TerminateOutcome::Stopped)` rather than entering the poll/escalate loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminateSignal {
    /// The signal was delivered to a live process; it may still be dying, so
    /// the caller must poll for the process to disappear.
    Delivered,
    /// The target process was already gone when signalled (`ESRCH`) — an
    /// already-gone success that short-circuits the poll/escalate loop.
    AlreadyGone,
}

/// PRD #163 M3 — how the **graceful** half of `daemon stop` reaches the daemon
/// on this platform. The force half is always platform code
/// ([`force_kill_pid`]: `SIGKILL` / `TerminateProcess`); this enum is only about
/// the polite first ask.
///
/// It exists so [`crate::build_version_handshake::terminate_daemon_graceful`] —
/// which owns the shared *graceful → poll → force* escalation state machine, and
/// is the single path both `daemon stop` and the build-mismatch prompt go
/// through — can pick the right first step without a `cfg` branch of its own and
/// without any per-platform wire format. The platform decision lives here, at
/// the platform seam; the protocol stays identical on every platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GracefulStopDelivery {
    /// Unix: an out-of-band `SIGTERM` delivered by [`terminate_pid`].
    ///
    /// Load-bearing property: **zero protocol bytes are exchanged**, so
    /// `daemon stop` works against *any* daemon version — including the
    /// v0.24.x daemon that predates `KIND_SHUTDOWN` and motivated PRD #103.
    Signal,
    /// Windows: there is no `SIGTERM`. The graceful request is the existing
    /// `KIND_SHUTDOWN`/ACK frame (identical wire on every platform), sent by
    /// the shared caller *before* [`terminate_pid`], which then only classifies
    /// the target as still-alive vs already-gone. `TerminateProcess` remains the
    /// escalation when the daemon does not go away within the grace window.
    ///
    /// The trade-off this makes explicit: unlike [`Signal`](Self::Signal) the
    /// graceful step now needs a daemon that speaks `PROTOCOL_VERSION` ≥ 2.
    /// That is free on Windows — the Windows daemon is unblocked *by* #163, so
    /// no older Windows daemon exists — and a daemon that does not answer just
    /// falls through to the force escalation, exactly like a Unix daemon that
    /// ignores `SIGTERM`.
    ShutdownProtocol,
}

/// The exit code a Windows daemon ends with when a requested stop had to
/// terminate it ([`force_kill_pid`], `daemon stop --force` after the grace
/// window). `TerminateProcess` sets the target's exit code, so this is how
/// `daemon supervise` tells a stop somebody asked for, which stays stopped,
/// from a crash or a kill from outside (Task Manager and `taskkill /F` use 1),
/// which it answers with a restart ([`crate::daemon_supervise::after_exit`]).
/// Any value works that nothing else ends a process with; this one spells
/// `0xDAD`. Unix has no counterpart: `SIGKILL` leaves no exit code.
pub const REQUESTED_STOP_EXIT: i32 = 0xDAD;

/// Unix delivers the graceful stop as a signal — see
/// [`GracefulStopDelivery::Signal`] for the zero-protocol-bytes property this
/// pins.
#[cfg(unix)]
pub const GRACEFUL_STOP_DELIVERY: GracefulStopDelivery = GracefulStopDelivery::Signal;

/// Windows has no `SIGTERM`, so the graceful stop rides the shared
/// `KIND_SHUTDOWN`/ACK protocol — see [`GracefulStopDelivery::ShutdownProtocol`].
#[cfg(windows)]
pub const GRACEFUL_STOP_DELIVERY: GracefulStopDelivery = GracefulStopDelivery::ShutdownProtocol;

/// Guard a `u32` PID before naming it in a Win32 lifecycle call
/// (`OpenProcess` for the daemon-stop path, `GenerateConsoleCtrlEvent`'s
/// process-group id for the agent grace window). The Windows counterpart of the
/// Unix `checked_signal_pid` / `pid_to_pgid` guards, and it exists for the same
/// reason: **0 is not "no process", it is a wildcard.**
///
/// - `GenerateConsoleCtrlEvent(_, 0)` is documented as "signal every process
///   that shares the caller's console" — the exact `killpg(0, …)` hazard, which
///   for a console-hosted registry would mean signalling the TUI itself.
/// - `OpenProcess(_, _, 0)` names the System Idle Process, never a daemon.
///
/// Unlike the Unix guard there is no overflow arm: a Windows PID *is* a `u32`
/// (`DWORD`), so no value other than 0 changes the call's meaning.
///
/// Compiled on every platform — it is pure data, so the rule stays unit-testable
/// on Linux CI where the `#[cfg(windows)]` callers are absent (the same shape
/// [`crate::platform::lock::spawn_mutex_name`] uses).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn checked_target_pid(pid: u32) -> std::io::Result<u32> {
    if pid == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "pid is 0; refusing the Win32 call (0 is a wildcard: it broadcasts to every process \
             sharing the console / names the System Idle Process)",
        ));
    }
    Ok(pid)
}

/// Issue #2779: a process-table sample with the wall-clock time (epoch ms)
/// its process rows were read, when the sampler knows it. The daemon's
/// shell-activity monitor dates a session the sample shows for the first time
/// from that time: the rows are read first and the command lines after them,
/// which can take much longer, so the time the result is collected is later
/// than what it describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampledTable {
    /// The sampled process table.
    pub table: Vec<ProcessInfo>,
    /// When the rows were read, or `None` when the sampler does not say (the
    /// monitor then uses the time the sample was started).
    pub rows_read_ms: Option<i64>,
}

impl From<Vec<ProcessInfo>> for SampledTable {
    fn from(table: Vec<ProcessInfo>) -> Self {
        Self {
            table,
            rows_read_ms: None,
        }
    }
}

/// Issue #2779: [`process_table_async`] with the time its process rows were
/// read ([`SampledTable::rows_read_ms`]).
pub async fn process_table_async_timed(roots: &[i32]) -> Option<SampledTable> {
    #[cfg(unix)]
    {
        unix::process_table_async_timed(roots).await
    }
    #[cfg(windows)]
    {
        process_table_async(roots).await.map(SampledTable::from)
    }
}

#[cfg(target_os = "linux")]
pub use unix::LinuxProcView;
#[cfg(unix)]
pub use unix::{
    AgentProcessGroup, PinnedProcess, current_ppid, environment_of, executable_of,
    force_kill_child_and_wait, force_kill_child_group, force_kill_pid, foreground_pgid, not_a_deck,
    parent_pid_of, pin_process, process_start_of, process_table, process_table_async,
    send_sigterm_to_child_group, terminate_child_with_grace_and_wait, terminate_pid,
};
#[cfg(unix)]
pub(crate) use unix::{answer_signal_request, signal_group};
#[cfg(windows)]
pub(crate) use windows::ProbeJob;
#[cfg(windows)]
pub(crate) use windows::join_wrap_job;
#[cfg(all(test, windows))]
pub(crate) use windows::lingering_launcher;
#[cfg(windows)]
pub use windows::{
    AgentProcessGroup, Detached, JobState, PinnedProcess, children_of, command_line_of,
    current_ppid, end_job, ended_and_held, executable_of, exit_with_ancestors,
    force_kill_child_and_wait, force_kill_child_group, force_kill_pid, foreground_pgid, job_state,
    not_a_deck, parent_even_ended_of, parent_pid_of, pin_process, process_has_ended,
    process_is_gone, process_parents, process_start_of, process_table, process_table_async,
    send_sigterm_to_child_group, spawn_detached, terminate_child_with_grace_and_wait,
    terminate_pid,
};
#[cfg(windows)]
pub(crate) use windows::{Parameters, folder_and_variables_of, listed_processes};

/// The process that started this one, or `None` when it is gone on a system
/// where its number may name another process by now (Windows; on Unix an
/// orphan answers its adoptive parent).
pub fn parent_process_id() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(std::os::unix::process::parent_id())
    }
    #[cfg(windows)]
    {
        parent_pid_of(std::process::id()).filter(|parent| *parent != 0)
    }
}

/// PRD #1666 part 3, round 5-wake (plan §1.3): the session process `pid`
/// belongs to (`getsid(2)`), or `None` when it cannot be read (no such
/// process, or a platform without sessions).
#[cfg(unix)]
pub fn session_of(pid: u32) -> Option<u32> {
    let pid = i32::try_from(pid).ok()?;
    // SAFETY: `getsid(2)` has no side effects and only reads the process table.
    let sid = unsafe { libc::getsid(pid) };
    u32::try_from(sid).ok()
}
#[cfg(windows)]
pub fn session_of(_pid: u32) -> Option<u32> {
    None
}

/// PRD #1790 stage 3 (review R1 / audit B1): what the OS says of process
/// `pid`, keeping "gone" apart from "could not look". [`process_start_of`]
/// answers `None` for both, so a caller deciding that a process is gone must
/// ask this instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessProbe {
    /// The kernel says no process holds the pid (`ESRCH`).
    Absent,
    /// Audit F4b/S3: the process holding the pid has exited and only waits
    /// to be reaped ([`is_zombie`]), so a stop proof and a later "is it gone"
    /// check both read it as gone. A Linux program whose main thread exited
    /// while its other threads run has not exited (issue #2977).
    Exited,
    /// A process holds the pid, and started at this time
    /// ([`process_start_of`]'s unit).
    Started(u64),
    /// Neither could be established: the start time could not be read and
    /// the kernel did not say the pid is free (a process another user owns,
    /// a restricted or missing `/proc`, a refused `proc_pidinfo`, a platform
    /// without start times).
    Unknown,
}

/// Probe process `pid` ([`ProcessProbe`]). The start time first; when it
/// cannot be read, `kill(pid, 0)`, whose `ESRCH` is the one answer taken as
/// absence (`EPERM` means a process holds the pid).
pub fn probe_process(pid: u32) -> ProcessProbe {
    match probe_process_with(pid, process_start_of, pid_is_free) {
        ProcessProbe::Started(_) if is_zombie(pid) => ProcessProbe::Exited,
        probe => probe,
    }
}

/// [`probe_process`], with [`ProcessProbe::Exited`] answered on macOS as well,
/// for the command scan ([`CommandSessions::without_ended`]). Kept apart from
/// [`probe_process`], whose callers prove a stop and were built on macOS
/// reading an unreaped process as still there.
pub fn probe_command(pid: u32) -> ProcessProbe {
    #[cfg(target_os = "macos")]
    if unix::is_unreaped(pid) {
        return ProcessProbe::Exited;
    }
    probe_process(pid)
}

/// [`probe_process`] with its two observations injected, for a test.
pub fn probe_process_with(
    pid: u32,
    start_of: impl Fn(u32) -> Option<u64>,
    is_free: impl Fn(u32) -> Option<bool>,
) -> ProcessProbe {
    if let Some(started) = start_of(pid) {
        return ProcessProbe::Started(started);
    }
    match is_free(pid) {
        Some(true) => ProcessProbe::Absent,
        Some(false) | None => ProcessProbe::Unknown,
    }
}

/// Whether no process holds `pid`: `Some(true)` on `ESRCH` from
/// `kill(pid, 0)`, `Some(false)` when the signal could be sent or was refused
/// for permission, `None` otherwise (a pid `pid_t` cannot hold, a platform
/// without the call).
#[cfg(unix)]
fn pid_is_free(pid: u32) -> Option<bool> {
    let pid = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0)?;
    // SAFETY: signal 0 delivers nothing; the call only checks the pid.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Some(false);
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Some(true),
        Some(libc::EPERM) => Some(false),
        _ => None,
    }
}

#[cfg(windows)]
fn pid_is_free(_pid: u32) -> Option<bool> {
    None
}

/// PRD #1790 stage 3 (audit "later slices" 2): whether any process is in
/// the session `sid` names, `getsid(2)` asked of every process the OS lists
/// (Linux: `/proc`; macOS: `proc_listallpids`). `None` when that cannot be
/// established: the list could not be read, or a listed process's session
/// could not be read for any reason but the process having exited. Elsewhere
/// always `None`.
pub fn session_has_members(sid: u32) -> Option<bool> {
    session_has_members_in(sid, all_pids()?, running_session_of)
}

/// PRD #1790 (audit B1, round 4): every session that has a process in it,
/// one exited and not yet reaped included, from one listing. `None` when
/// that cannot be established for every session: the list could not be
/// read, a listed process's session could not be read, or a listed process
/// was gone by the time its session was read.
///
/// Round-4 re-audit C: the listing and the reads after it are not one
/// atomic look. A process missing from the listing was forked after it, by
/// a process in the same session, which descends from one the listing has;
/// so a session the listing misses had a listed member exit before its
/// session was read, and that read answers "gone". A listing with such a
/// read answers `None`. A process exited and not yet reaped is still in its
/// session, and counted: it may have forked before exiting. What this does
/// not see is a pid that was freed and reissued to another process between
/// the listing and its read, which takes the pid space wrapping inside one
/// listing; [`AgentPtyRegistry::pane_process_ids`] also never retires a
/// session on one listing.
///
/// [`AgentPtyRegistry::pane_process_ids`]: crate::agent_pty::AgentPtyRegistry::pane_process_ids
pub fn sessions_with_members() -> Option<std::collections::HashSet<u32>> {
    #[cfg(test)]
    if let Some((pids, session_of)) =
        origin_test_table::MEMBERS.with(|table| table.borrow_mut().take())
    {
        return sessions_with_members_in(pids, session_of);
    }
    sessions_with_members_in(all_pids()?, session_of_checked)
}

/// Thread-local, test-only process observations for origin generation tests.
#[cfg(test)]
pub(crate) mod origin_test_table {
    use super::ProcessProbe;
    type HeldProbe = fn(u32) -> ProcessProbe;
    type MemberListing = (Vec<u32>, fn(u32) -> Option<Option<u32>>);
    #[cfg(target_os = "linux")]
    type SnapshotHook = Box<dyn FnOnce(&[u32])>;
    thread_local! {
        pub(crate) static HELD: std::cell::Cell<Option<HeldProbe>> = const { std::cell::Cell::new(None) };
        pub(crate) static MEMBERS: std::cell::RefCell<Option<MemberListing>> = const { std::cell::RefCell::new(None) };
        #[cfg(target_os = "linux")]
        pub(crate) static AFTER_PID_LIST: std::cell::RefCell<Option<SnapshotHook>> = const { std::cell::RefCell::new(None) };
    }
}

/// [`sessions_with_members`] over `pids`, with `session_of` answering
/// `Some(Some(sid))` for a process in `sid`, `Some(None)` for one gone since
/// it was listed, and `None` for one whose session could not be read; either
/// of the last two answers `None` for the whole listing.
///
/// Round-6 audit: pid 0 is skipped before that rule applies. macOS lists
/// the kernel task as pid 0, which no session read can answer (`getsid(0)`
/// asks about the caller), so [`session_of_checked`] answers it "gone"; were
/// it counted, every macOS listing would answer `None` and an ended pane's
/// session could never be seen empty. Only pid 0 is skipped: a positive pid
/// that is gone still answers `None` for the listing.
pub fn sessions_with_members_in(
    pids: impl IntoIterator<Item = u32>,
    session_of: impl Fn(u32) -> Option<Option<u32>>,
) -> Option<std::collections::HashSet<u32>> {
    let mut sessions = std::collections::HashSet::new();
    for pid in pids.into_iter().filter(|pid| *pid != KERNEL_TASK_PID) {
        sessions.insert(session_of(pid)??);
    }
    Some(sessions)
}

/// The pid macOS's process listing gives the kernel task. No user process
/// can hold it, and it is in no session a pane could own.
const KERNEL_TASK_PID: u32 = 0;

/// Audit F4b/S3: the one definition of "a process that can still run" that
/// a stop proof ([`session_members`]) and every later check of a session
/// ([`session_has_members`]) share: a process that exists and has not exited
/// waiting to be reaped. `Some(Some(sid))` for such a process in `sid`,
/// `Some(None)` for one that is gone or a zombie, `None` when its session
/// could not be read. A state that cannot be read is not taken for a zombie,
/// so it stays unknown or running, never gone.
fn running_session_of(pid: u32) -> Option<Option<u32>> {
    if is_zombie(pid) {
        Some(None)
    } else {
        session_of_checked(pid)
    }
}

/// [`session_has_members`] over `pids`, with `session_of` answering
/// `Some(Some(sid))`, `Some(None)` for a process that exited meanwhile, and
/// `None` for one whose session could not be read.
pub fn session_has_members_in(
    sid: u32,
    pids: impl IntoIterator<Item = u32>,
    session_of: impl Fn(u32) -> Option<Option<u32>>,
) -> Option<bool> {
    let mut unknown = false;
    for pid in pids {
        match session_of(pid) {
            Some(Some(found)) if found == sid => return Some(true),
            Some(_) => {}
            None => unknown = true,
        }
    }
    (!unknown).then_some(false)
}

/// PRD #1790 stage 3 (audit F4): the processes in the session `sid` names
/// that can still run, as [`session_has_members`] finds them, each with the
/// start time it had when listed ([`process_start_of`]); `None` when that
/// cannot be established. A member is named by both, so a pid reissued to
/// another process after the listing does not answer to it
/// ([`SessionMember`]).
pub fn session_members(sid: u32) -> Option<Vec<SessionMember>> {
    let pids = session_members_in(sid, all_pids()?, running_session_of)?;
    let mut members = Vec::with_capacity(pids.len());
    for pid in pids {
        match process_start_of(pid) {
            Some(start) => members.push(SessionMember { pid, start }),
            // Gone since it was listed: nothing to stop.
            None if pid_is_free(pid) == Some(true) => {}
            None => return None,
        }
    }
    Some(members)
}

/// One process of a session, as [`session_members`] listed it: its pid and
/// its start time, which together name one process and not whichever holds
/// the pid later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionMember {
    pub pid: u32,
    pub start: u64,
}

/// Audit F4a/S2: a handle on one process that a signal sent through it
/// reaches only that process, never one that holds its pid after it. Linux
/// holds a pidfd (`pidfd_open(2)`); a kernel without the call (`ENOSYS`,
/// before 5.3), and every other Unix, holds the bare pid, so there a pid
/// reissued between the last check and the signal is the documented
/// residual window (`docs/develop/agent-restore.md`). On a kernel that has
/// the call, any other failure to open one leaves the process unopened
/// ([`Opened::Unusable`], round-4 F5): it is not signalled by its bare pid.
#[cfg(unix)]
pub struct ProcessHandle {
    pid: u32,
    #[cfg(target_os = "linux")]
    fd: Option<std::os::fd::OwnedFd>,
}

/// What opening a handle on a process found ([`ProcessHandle::open`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Opened<H> {
    /// A handle on the process that held the pid when it was opened.
    Handle(H),
    /// No process holds the pid, or it is not one a process can hold.
    Absent,
    /// A process may hold it, but no handle that pins it could be had (a
    /// full descriptor table, a refused call): it must not be signalled.
    Unusable,
}

/// Round-4 F5: what a failed `pidfd_open(2)`, its `errno` `errno`, leaves
/// [`ProcessHandle::open`] with: `ESRCH` names no process; `ENOSYS`, a
/// kernel without the call, falls back to the bare pid (`Handle(())`, the
/// documented window); anything else is [`Opened::Unusable`].
#[cfg(unix)]
pub fn pidfd_open_failure(errno: Option<i32>) -> Opened<()> {
    match errno {
        Some(libc::ESRCH) => Opened::Absent,
        Some(libc::ENOSYS) => Opened::Handle(()),
        _ => Opened::Unusable,
    }
}

#[cfg(unix)]
impl ProcessHandle {
    /// Open a handle on the process holding `pid` now ([`Opened`]).
    pub fn open(pid: u32) -> Opened<Self> {
        let Some(raw) = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0) else {
            return Opened::Absent;
        };
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::FromRawFd as _;
            // SAFETY: `pidfd_open(2)` takes a pid and flags and returns a
            // new descriptor or -1; it touches no memory of ours.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0) };
            if fd >= 0 {
                // SAFETY: a descriptor the kernel just returned to us, owned
                // by nothing else.
                let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as i32) };
                return Opened::Handle(ProcessHandle { pid, fd: Some(fd) });
            }
            match pidfd_open_failure(std::io::Error::last_os_error().raw_os_error()) {
                Opened::Handle(()) => Opened::Handle(ProcessHandle { pid, fd: None }),
                Opened::Absent => Opened::Absent,
                Opened::Unusable => Opened::Unusable,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = raw;
            Opened::Handle(ProcessHandle { pid })
        }
    }

    /// The pid the handle was opened for.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the handle pins its process: a signal through it cannot
    /// reach a later holder of the pid.
    pub fn is_pinned(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.fd.is_some()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    /// Send `SIGKILL` through the handle. `true` when it was delivered.
    pub fn kill(&self) -> bool {
        self.signal(libc::SIGKILL)
    }

    /// Send `SIGSTOP` through the handle. `true` when it was delivered.
    pub fn stop(&self) -> bool {
        self.signal(libc::SIGSTOP)
    }

    fn signal(&self, signal: libc::c_int) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(fd) = &self.fd {
            use std::os::fd::AsRawFd as _;
            // SAFETY: a pidfd we own, a valid signal number, no siginfo,
            // no flags.
            let sent = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
            return sent == 0;
        }
        let Ok(pid) = libc::pid_t::try_from(self.pid) else {
            return false;
        };
        // SAFETY: a positive pid the caller checked was the listed process
        // just now; see the type's docs for the window that remains.
        unsafe { libc::kill(pid, signal) == 0 }
    }
}

/// Round-4 F5: [`probe_process`] without its reading of a zombie as
/// [`ProcessProbe::Exited`]: a process that exited and waits to be reaped
/// still holds its pid, and is named by its start time like a running one.
pub fn probe_process_held(pid: u32) -> ProcessProbe {
    #[cfg(test)]
    if let Some(probe) = origin_test_table::HELD.with(|table| table.get()) {
        return probe(pid);
    }
    probe_process_with(pid, process_start_of, pid_is_free)
}

/// Whether `pid` has exited, every thread of it, and only waits to be reaped,
/// which neither [`session_members`] nor [`session_has_members`] counts.
/// `false` wherever that cannot be read.
#[cfg(target_os = "linux")]
pub fn is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| stat_says_exited(&stat))
}

/// Whether a `/proc/<pid>/stat` read is of a process that has exited: its
/// state (field 3) is `Z` or `X` and its thread count (field 20) is exactly 1.
///
/// The state is the main thread's alone: a program whose main thread called
/// `pthread_exit` shows `Z` while its other threads run (issue #2977), and
/// the count has those. A count of 0 is of a main thread already detached
/// from its process, by a reap or by another thread's `exec` taking its
/// place, so it does not say the process has exited; the callers' next look
/// at the pid tells which. Both fields come from one read, so an `exec`
/// between two reads cannot make a running program look exited.
#[cfg(target_os = "linux")]
fn stat_says_exited(stat: &str) -> bool {
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    let mut fields = rest.split_whitespace();
    // `rest` starts at field 3, so field 20 is the 17th after it.
    matches!(fields.next(), Some("Z" | "X")) && fields.nth(16) == Some("1")
}

#[cfg(not(target_os = "linux"))]
pub fn is_zombie(_pid: u32) -> bool {
    false
}

/// [`session_members`] over `pids`, with `session_of` as for
/// [`session_has_members_in`].
pub fn session_members_in(
    sid: u32,
    pids: impl IntoIterator<Item = u32>,
    session_of: impl Fn(u32) -> Option<Option<u32>>,
) -> Option<Vec<u32>> {
    let mut members = Vec::new();
    for pid in pids {
        match session_of(pid)? {
            Some(found) if found == sid => members.push(pid),
            _ => {}
        }
    }
    Some(members)
}

/// `getsid(pid)`: `Some(Some(sid))`, `Some(None)` on `ESRCH` (or a pid no
/// process can hold), `None` on any other error.
#[cfg(unix)]
fn session_of_checked(pid: u32) -> Option<Option<u32>> {
    let Some(pid) = libc::pid_t::try_from(pid).ok().filter(|p| *p > 0) else {
        return Some(None);
    };
    // SAFETY: `getsid(2)` has no side effects and only reads the process table.
    let sid = unsafe { libc::getsid(pid) };
    if sid >= 0 {
        return Some(u32::try_from(sid).ok());
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Some(None),
        _ => None,
    }
}

#[cfg(windows)]
fn session_of_checked(_pid: u32) -> Option<Option<u32>> {
    None
}

/// Every process id the OS lists, or `None` when the list cannot be read.
#[cfg(target_os = "linux")]
fn all_pids() -> Option<Vec<u32>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut pids = Vec::new();
    for entry in entries {
        let entry = entry.ok()?;
        if let Some(pid) = entry.file_name().to_str().and_then(|n| {
            (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .then(|| n.parse::<u32>().ok())
                .flatten()
        }) {
            pids.push(pid);
        }
    }
    #[cfg(test)]
    if let Some(hook) = origin_test_table::AFTER_PID_LIST.with(|hook| hook.borrow_mut().take()) {
        hook(&pids);
    }
    // A `/proc` that lists no process at all (not mounted, a bare directory)
    // cannot answer: this process is always in a real one.
    (!pids.is_empty()).then_some(pids)
}

/// See the Linux variant.
#[cfg(target_os = "macos")]
fn all_pids() -> Option<Vec<u32>> {
    // SAFETY: a null buffer of size 0 asks only for the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let count = usize::try_from(count).ok().filter(|c| *c > 0)?;
    // Room for processes started between the two calls.
    let capacity = count + 256;
    let mut buffer: Vec<libc::pid_t> = vec![0; capacity];
    let bytes = libc::c_int::try_from(capacity * std::mem::size_of::<libc::pid_t>()).ok()?;
    // SAFETY: `buffer` is a live, writable buffer of exactly `bytes` bytes;
    // the call writes at most that many and answers how many pids it wrote.
    let written = unsafe { libc::proc_listallpids(buffer.as_mut_ptr().cast(), bytes) };
    let written = usize::try_from(written).ok().filter(|w| *w > 0)?;
    // A full buffer may have been cut short: refuse to answer from it.
    if written >= capacity {
        return None;
    }
    buffer.truncate(written);
    Some(
        buffer
            .into_iter()
            .filter_map(|pid| u32::try_from(pid).ok())
            .collect(),
    )
}

/// See the Linux variant.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn all_pids() -> Option<Vec<u32>> {
    None
}

/// R2-fix4 (U2): the parent a placement walk follows ([`ancestry_with`]).
/// [`parent_pid_of`] itself on Unix; on Windows `None`, not `Some(0)`, for a
/// recorded parent that cannot be opened or whose pid was reused.
#[cfg(unix)]
pub fn placement_parent_of(pid: u32) -> Option<u32> {
    parent_pid_of(pid)
}
#[cfg(windows)]
pub use windows::placement_parent_of;

/// [`parent_pid_of`], for a walk that looks for one process above another. The
/// Windows variant also answers a parent that exited and is still held open.
#[cfg(unix)]
pub fn parent_even_ended_of(pid: u32) -> Option<u32> {
    parent_pid_of(pid)
}

/// Whether process `pid` exited and only a handle somebody holds keeps its
/// number: Windows alone has that.
#[cfg(unix)]
pub fn ended_and_held(_pid: u32) -> bool {
    false
}

/// PR #1735 second review: whether [`parent_pid_of`] reads parents on this
/// platform: Linux (`/proc`), macOS (`proc_pidinfo`) and Windows (a Toolhelp
/// snapshot). Elsewhere it always answers `None`, so [`descends_from`] can
/// never give positive evidence and a check that requires it would refuse
/// every caller.
pub const ANCESTRY_LOOKUP: bool = cfg!(any(target_os = "linux", target_os = "macos", windows));

/// PRD #1666 hardening M2: whether process `pid` is `root` or descends from
/// it, walking parents with [`parent_even_ended_of`]. `None` when the walk
/// cannot be completed — the platform cannot read a parent, or a process on the
/// way exited — so the caller can tell "no" from "cannot say". A process above
/// `pid` that exited and is still held open ([`ended_and_held`]) is compared
/// with `root` too, and has none above it.
pub fn descends_from(pid: u32, root: u32) -> Option<bool> {
    descends_from_with(pid, root, |current| {
        parent_even_ended_of(current)
            .or_else(|| (current != pid && ended_and_held(current)).then_some(0))
    })
}

/// [`descends_from`] over any parent lookup. A walk that runs out of steps
/// ([`Ancestry::TooDeep`]) answers `Some(false)`, as a top-of-tree end does.
pub fn descends_from_with(
    pid: u32,
    root: u32,
    parent_of: impl Fn(u32) -> Option<u32>,
) -> Option<bool> {
    match ancestry_with(pid, root, parent_of) {
        Ancestry::Descends => Some(true),
        Ancestry::Outside | Ancestry::TooDeep => Some(false),
        Ancestry::Unreadable => None,
    }
}

/// How a walk up from a process toward a root ended ([`ancestry_with`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ancestry {
    /// The process is the root or descends from it.
    Descends,
    /// The walk reached a process with no parent to follow (pid 0 or 1, or
    /// one that is its own parent) without meeting the root.
    Outside,
    /// A parent could not be read: the platform cannot, or a process on the
    /// way exited.
    Unreadable,
    /// The walk took [`MAX_ANCESTRY_DEPTH`] steps without ending; a deeper
    /// tree, or a table that changed under the walk.
    TooDeep,
}

/// How many parents [`ancestry_with`] follows before answering
/// [`Ancestry::TooDeep`]. A bound on the walk, not on how deep a process
/// tree can be.
pub const MAX_ANCESTRY_DEPTH: usize = 128;

/// Walk `pid`'s parents with `parent_of` toward `root`, and say how the walk
/// ended. Unlike [`descends_from_with`] it keeps a walk that ran out of steps
/// apart from one that ended outside `root`'s tree.
pub fn ancestry_with(pid: u32, root: u32, parent_of: impl Fn(u32) -> Option<u32>) -> Ancestry {
    let mut current = pid;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        if current == root {
            return Ancestry::Descends;
        }
        if current <= 1 {
            return Ancestry::Outside;
        }
        let Some(parent) = parent_of(current) else {
            return Ancestry::Unreadable;
        };
        if parent == current {
            return Ancestry::Outside;
        }
        current = parent;
    }
    Ancestry::TooDeep
}

/// A [`portable_pty::Child`] stand-in over a real [`std::process::Child`], so the
/// teardown state machines in both backends can be driven against **real**
/// processes without a PTY (PRD #163 review).
///
/// Lives here, not in a backend, because both the shared cross-platform test
/// below and the Windows backend's descendant-leak test need it. Only the three
/// methods the teardown path actually calls do anything; `clone_killer` is not on
/// that path and returns a no-op killer rather than pretending to duplicate the
/// handle.
#[cfg(test)]
pub(crate) mod test_child {
    /// Wraps a real OS child. `Debug` is required by the `portable_pty` traits.
    #[derive(Debug)]
    pub(crate) struct StdChild(pub(crate) std::process::Child);

    fn to_pty_status(status: std::process::ExitStatus) -> portable_pty::ExitStatus {
        portable_pty::ExitStatus::with_exit_code(status.code().unwrap_or(0) as u32)
    }

    /// Stand-in for the killer handle `clone_killer` is contractually required to
    /// produce. Nothing in the teardown path clones a killer, so it is never used.
    #[derive(Debug)]
    struct NoopKiller;

    impl portable_pty::ChildKiller for NoopKiller {
        fn kill(&mut self) -> std::io::Result<()> {
            Ok(())
        }
        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(NoopKiller)
        }
    }

    impl portable_pty::ChildKiller for StdChild {
        fn kill(&mut self) -> std::io::Result<()> {
            self.0.kill()
        }
        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            Box::new(NoopKiller)
        }
    }

    impl portable_pty::Child for StdChild {
        fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
            Ok(self.0.try_wait()?.map(to_pty_status))
        }
        fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
            self.0.wait().map(to_pty_status)
        }
        fn process_id(&self) -> Option<u32> {
            Some(self.0.id())
        }
        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    /// A latch the test flips to let a deliberately-wedged reap finally
    /// complete, so a teardown thread can always be joined.
    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    #[derive(Debug, Default)]
    pub(crate) struct WedgeGate {
        released: std::sync::Mutex<bool>,
        wake: std::sync::Condvar,
    }

    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    impl WedgeGate {
        fn is_released(&self) -> bool {
            *self.released.lock().unwrap()
        }

        pub(crate) fn block_until_released(&self) {
            let mut released = self.released.lock().unwrap();
            while !*released {
                released = self.wake.wait(released).unwrap();
            }
        }

        pub(crate) fn release(&self) {
            *self.released.lock().unwrap() = true;
            self.wake.notify_all();
        }
    }

    /// A [`portable_pty::Child`] whose *reap* is under the test's control while
    /// its *kill* is observable. It models a child stuck in uninterruptible
    /// kernel I/O, which no ordinary test process can reproduce deterministically.
    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    #[derive(Debug)]
    pub(crate) struct WedgedChild {
        /// `Some` makes Unix's production `killpg` target that process group;
        /// `None` drives the portable `Child::kill` fallback on both backends.
        pub(crate) pid: Option<u32>,
        /// A count because phase 1's graceful ask also uses the fallback on Unix.
        pub(crate) kills: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// Set when either `wait` or `try_wait` actually collects an exit.
        pub(crate) reaped: std::sync::Arc<std::sync::atomic::AtomicBool>,
        /// Until released, `wait` blocks and `try_wait` reports no exit.
        pub(crate) gate: std::sync::Arc<WedgeGate>,
        /// Models a blocking `wait` that never returns even after `try_wait` can
        /// collect the child, proving the teardown uses nonblocking polling.
        pub(crate) wait_never_returns: bool,
    }

    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    impl WedgedChild {
        pub(crate) fn new(pid: Option<u32>, gate: std::sync::Arc<WedgeGate>) -> Self {
            Self {
                pid,
                kills: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                reaped: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                gate,
                wait_never_returns: false,
            }
        }
    }

    impl portable_pty::ChildKiller for WedgedChild {
        fn kill(&mut self) -> std::io::Result<()> {
            self.kills.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }

        fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
            unreachable!("no teardown path clones a killer")
        }
    }

    impl portable_pty::Child for WedgedChild {
        fn try_wait(&mut self) -> std::io::Result<Option<portable_pty::ExitStatus>> {
            if !self.gate.is_released() {
                return Ok(None);
            }
            self.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(Some(portable_pty::ExitStatus::with_exit_code(0)))
        }

        fn wait(&mut self) -> std::io::Result<portable_pty::ExitStatus> {
            if self.wait_never_returns {
                loop {
                    std::thread::park();
                }
            }
            self.gate.block_until_released();
            self.reaped.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(portable_pty::ExitStatus::with_exit_code(0))
        }

        fn process_id(&self) -> Option<u32> {
            self.pid
        }

        #[cfg(windows)]
        fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
            None
        }
    }

    /// Poll `done` until it holds or `budget` elapses. Returns what it last saw.
    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    pub(crate) fn holds_within(
        budget: std::time::Duration,
        mut done: impl FnMut() -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + budget;
        while std::time::Instant::now() < deadline {
            if done() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        done()
    }

    /// How long a wedged teardown gets before its test calls it hung.
    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    pub(crate) const WEDGE_TEST_BUDGET: std::time::Duration = std::time::Duration::from_secs(10);

    /// Kills phase 1 contributes for a pid-less child before the force phase.
    #[cfg_attr(windows, allow(dead_code))] // portable; its callers are still Unix-only tests
    pub(crate) const PHASE_ONE_FALLBACK_KILLS: usize = if cfg!(unix) { 1 } else { 0 };
}

/// A real program whose main thread has exited while another thread runs
/// (issue #2977), for the tests of what counts as a running process.
#[cfg(all(test, target_os = "linux"))]
pub(crate) mod test_program {
    /// The program, leading a session of its own. Killed and reaped on drop.
    pub(crate) struct MainThreadExited(libc::pid_t);

    extern "C" fn wait_forever(_: *mut libc::c_void) -> libc::c_int {
        loop {
            // SAFETY: only waits for a signal.
            unsafe { libc::pause() };
        }
    }

    impl MainThreadExited {
        /// Start it, and wait until its main thread has exited.
        pub(crate) fn start() -> Self {
            // `std::process::Command` cannot make this child: it waits for an
            // exec.
            let mut stack = vec![0u128; 4096];
            // SAFETY: after the fork the child makes async-signal-safe calls
            // only: it leads a session of its own, bounds its life with an
            // alarm, starts a second thread on `stack` (its own copy) and
            // exits its main thread.
            let pid = unsafe {
                let top = stack.as_mut_ptr().add(stack.len()).cast();
                let pid = libc::fork();
                if pid == 0 {
                    libc::setsid();
                    libc::alarm(60);
                    let flags = libc::CLONE_VM
                        | libc::CLONE_FS
                        | libc::CLONE_FILES
                        | libc::CLONE_SIGHAND
                        | libc::CLONE_THREAD;
                    if libc::clone(wait_forever, top, flags, std::ptr::null_mut()) < 0 {
                        libc::_exit(1);
                    }
                    libc::syscall(libc::SYS_exit, 0);
                }
                pid
            };
            assert!(pid > 0, "fork: {}", std::io::Error::last_os_error());
            let program = Self(pid);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !program.main_thread_exited() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the main thread never exited"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(!program.has_ended(), "its other thread runs");
            program
        }

        pub(crate) fn pid(&self) -> u32 {
            u32::try_from(self.0).unwrap()
        }

        /// The main thread's own state, read here so that no test rests on
        /// the reading it checks.
        fn main_thread_exited(&self) -> bool {
            std::fs::read_to_string(format!("/proc/{}/stat", self.0))
                .is_ok_and(|stat| stat.rsplit_once(')').unwrap().1.starts_with(" Z"))
        }

        /// Whether every thread has ended, as `waitid(2)` tells its parent.
        /// Leaves it unreaped.
        pub(crate) fn has_ended(&self) -> bool {
            self.wait(libc::WNOHANG)
        }

        /// Kill it and wait for its end, leaving it unreaped.
        pub(crate) fn kill_and_leave_unreaped(&self) {
            // SAFETY: our own child, not reaped before the drop.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
            assert!(self.wait(0), "it ended");
        }

        fn wait(&self, flags: libc::c_int) -> bool {
            // SAFETY: our own child; WNOWAIT leaves it unreaped, and `info`
            // is writable. A zeroed `info` stays so when nothing has ended.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let flags = flags | libc::WEXITED | libc::WNOWAIT;
                let waited = libc::waitid(libc::P_PID, self.pid(), &mut info, flags);
                assert_eq!(waited, 0, "waitid: {}", std::io::Error::last_os_error());
                info.si_pid() == self.0
            }
        }
    }

    impl Drop for MainThreadExited {
        fn drop(&mut self) {
            // SAFETY: our own child, not reaped before this.
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                libc::waitpid(self.0, std::ptr::null_mut(), 0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PRD #1790 stage 3 (review R1 / audit B1): a start time that cannot be
    /// read is absence only when the kernel says the pid is free; a refused
    /// or failed lookup is unknown, never gone.
    #[test]
    fn a_failed_identity_lookup_is_unknown_and_only_esrch_is_absence() {
        let none = |_| None;
        assert_eq!(
            probe_process_with(42, |_| Some(7), |_| Some(true)),
            ProcessProbe::Started(7)
        );
        assert_eq!(
            probe_process_with(42, none, |_| Some(true)),
            ProcessProbe::Absent
        );
        assert_eq!(
            probe_process_with(42, none, |_| Some(false)),
            ProcessProbe::Unknown,
            "a live process whose start time could not be read"
        );
        assert_eq!(
            probe_process_with(42, none, |_| None),
            ProcessProbe::Unknown
        );
    }

    /// The real probe: this process is running with a start time where the
    /// platform reads one, and a pid no process can hold is absent.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_probe_sees_this_process_and_not_a_free_pid() {
        assert!(matches!(
            probe_process(std::process::id()),
            ProcessProbe::Started(_)
        ));
        assert_eq!(pid_is_free(i32::MAX as u32), Some(true));
    }

    /// PRD #1790 stage 3 (audit F4b/S3): a session whose only process has
    /// exited and is held unreaped (a zombie) is empty for every check alike:
    /// the stop proof's member list, the later "is anything left" scan, and
    /// the leader's own probe.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_retained_zombie_is_gone_for_every_session_check() {
        use std::os::unix::process::CommandExt as _;
        let mut command = std::process::Command::new("sh");
        command.args(["-c", "exit 0"]);
        // SAFETY: `setsid` is async-signal-safe and touches nothing shared.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        // Not reaped: it stays a zombie until `wait` below.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !is_zombie(pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "never became a zombie"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(probe_process(pid), ProcessProbe::Exited);
        assert_eq!(session_has_members(pid), Some(false));
        assert_eq!(session_members(pid), Some(Vec::new()));
        child.wait().unwrap();
    }

    /// PRD #2905: a program whose main thread exited while another thread runs
    /// reads as a zombie (`ps`: `<defunct>`) but is still a command; once the
    /// whole process has ended, unreaped, it is not.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_whose_main_thread_exited_is_still_a_command() {
        let child = test_program::MainThreadExited::start();
        let id = child.pid();
        let pid = libc::pid_t::try_from(id).unwrap();
        let table = [ProcessInfo {
            pid,
            ppid: 1,
            session_id: pid,
            has_controlling_tty: false,
            session_leader: true,
            command_line: CommandLine::Read("[program] <defunct>".into()),
        }];
        let counted = || {
            CommandSessions::from(std::collections::HashSet::from([pid]))
                .without_ended(&table, |pid| probe_command(u32::try_from(pid).unwrap()))
                .sessions
                .len()
        };
        assert!(matches!(probe_command(id), ProcessProbe::Started(_)));
        assert_eq!(counted(), 1, "its other thread still runs");

        child.kill_and_leave_unreaped();
        assert_eq!(probe_command(id), ProcessProbe::Exited);
        assert_eq!(counted(), 0, "every thread has ended");
    }

    /// Issue #2977: a process has exited only when its main thread's state says
    /// so and that thread is the one left; a count of 0 (a main thread being
    /// replaced by another thread's `exec`) or one that is missing says nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stat_read_says_exited_only_for_a_last_thread() {
        let stat = |state: &str, threads: &str| {
            format!("42 (a) Z 1 (b) {state} 1 42 42 0 -1 4 0 0 0 0 0 0 0 0 20 0 {threads} 0 900 0")
        };
        for state in ["Z", "X"] {
            assert!(stat_says_exited(&stat(state, "1")));
            assert!(!stat_says_exited(&stat(state, "2")));
            assert!(!stat_says_exited(&stat(state, "0")));
        }
        assert!(!stat_says_exited(&stat("S", "1")));
        assert!(!stat_says_exited("42 (a) Z 1 42"));
        assert!(!stat_says_exited(""));
    }

    /// Issue #2977: the checks a stop proof is built on count a program whose
    /// main thread exited while another thread runs as running, and as gone
    /// once every thread has ended, unreaped
    /// (`a_retained_zombie_is_gone_for_every_session_check` is the control).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_program_whose_main_thread_exited_still_runs_for_every_session_check() {
        let child = test_program::MainThreadExited::start();
        let pid = child.pid();
        let start = process_start_of(pid).expect("a start time");
        assert_eq!(probe_process(pid), ProcessProbe::Started(start));
        assert_eq!(session_has_members(pid), Some(true));
        assert_eq!(
            session_members(pid),
            Some(vec![SessionMember { pid, start }])
        );

        child.kill_and_leave_unreaped();
        assert_eq!(probe_process(pid), ProcessProbe::Exited);
        assert_eq!(session_has_members(pid), Some(false));
        assert_eq!(session_members(pid), Some(Vec::new()));
    }

    /// PRD #1790 stage 3: a session is empty only when every listed process
    /// answered; one whose session could not be read makes it unknown, one
    /// that exited meanwhile does not.
    #[test]
    fn a_session_scan_that_could_not_read_a_process_is_unknown() {
        let table = |pid: u32| match pid {
            1 => Some(Some(1)),
            2 => Some(Some(50)),
            3 => Some(None),
            _ => None,
        };
        assert_eq!(session_has_members_in(50, [1, 2, 3], table), Some(true));
        assert_eq!(session_has_members_in(60, [1, 2, 3], table), Some(false));
        assert_eq!(session_has_members_in(60, [1, 4], table), None);
        assert_eq!(session_has_members_in(50, [4, 2], table), Some(true));
    }

    /// Round-6 audit: a listing that includes pid 0, as macOS's does for the
    /// kernel task, still answers, while a positive pid gone since the
    /// listing still makes the whole listing unknown. The second half runs
    /// the real session read, which answers pid 0 "gone".
    #[test]
    fn a_session_listing_skips_the_kernel_task_but_not_a_vanished_process() {
        let table = |pid: u32| match pid {
            0 => Some(None),
            10 => Some(Some(5)),
            11 => Some(Some(6)),
            12 => Some(None),
            _ => None,
        };
        assert_eq!(
            sessions_with_members_in([0, 10, 11], table),
            Some([5, 6].into_iter().collect())
        );
        assert_eq!(sessions_with_members_in([0, 10, 12], table), None);
        assert_eq!(sessions_with_members_in([0, 10, 13], table), None);
        #[cfg(unix)]
        {
            assert_eq!(session_of_checked(0), Some(None));
            let own = session_of(std::process::id()).expect("this process's session");
            let sessions = sessions_with_members_in([0, std::process::id()], session_of_checked)
                .expect("a listing with pid 0 answers");
            assert!(sessions.contains(&own));
        }
    }

    /// The real scan: this process's own session has a member, and a session
    /// no process can be in has none.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_session_scan_finds_this_processs_own_session() {
        let own = session_of(std::process::id()).expect("this process's session");
        assert_eq!(session_has_members(own), Some(true));
        assert_ne!(session_has_members(i32::MAX as u32), Some(true));
    }

    /// R2-fix4 (U2): a walk that runs out of steps is told apart from one
    /// that ends outside the root's tree, and from one that cannot read a
    /// parent; [`descends_from_with`] still answers it `Some(false)`.
    #[test]
    fn ancestry_tells_a_walk_out_of_steps_from_one_outside() {
        let chain = |pid: u32| match pid {
            100..300 => Some(pid + 1),
            300 => Some(7),
            _ => None,
        };
        assert_eq!(ancestry_with(100, 7, chain), Ancestry::TooDeep);
        assert_eq!(descends_from_with(100, 7, chain), Some(false));
        assert_eq!(ancestry_with(250, 7, chain), Ancestry::Descends);
        assert_eq!(ancestry_with(250, 9, chain), Ancestry::Unreadable);
        assert_eq!(ancestry_with(250, 9, |_| Some(1)), Ancestry::Outside);
    }

    /// PRD #163 M3 — the platform seam `daemon stop` is built on. On Unix the
    /// graceful step MUST stay a signal: that is the property that lets
    /// `daemon stop` kill a daemon predating every protocol surface (PRD #103's
    /// whole motivation). A regression to `ShutdownProtocol` here would silently
    /// add a `KIND_SHUTDOWN` round-trip to the Unix path and break that.
    #[test]
    fn graceful_stop_delivery_matches_the_platform_mechanism() {
        #[cfg(unix)]
        assert_eq!(GRACEFUL_STOP_DELIVERY, GracefulStopDelivery::Signal);
        #[cfg(windows)]
        assert_eq!(
            GRACEFUL_STOP_DELIVERY,
            GracefulStopDelivery::ShutdownProtocol
        );
    }

    /// The Win32 pid guard: everything but 0 passes through untouched (a Windows
    /// PID is a full `u32`, so there is no overflow arm to check).
    #[test]
    fn checked_target_pid_accepts_every_nonzero_pid() {
        assert_eq!(checked_target_pid(1).unwrap(), 1);
        assert_eq!(checked_target_pid(12345).unwrap(), 12345);
        // Above i32::MAX — legal on Windows, unlike the Unix `pid_t` guards.
        assert_eq!(checked_target_pid(u32::MAX).unwrap(), u32::MAX);
    }

    /// 0 is a wildcard on both Win32 calls this guards, so it must be refused
    /// with `InvalidInput` rather than passed through — the Windows analogue of
    /// the `kill(0, …)` / `killpg(0, …)` broadcast hazard.
    #[test]
    fn checked_target_pid_rejects_zero_pid() {
        let err = checked_target_pid(0).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        let msg = err.to_string();
        assert!(msg.contains("wildcard"), "{msg:?}");
    }

    /// PRD #163 review — the teardown contract both backends owe the caller for
    /// the case `close_agent` hits whenever the user closes a pane whose agent
    /// quit on its own: a child that exits **inside** the grace window must be
    /// torn down promptly rather than costing the whole window, and must not panic
    /// on a process there is nothing left to signal.
    ///
    /// Un-gated on purpose — it runs on the Linux and the `windows-latest`
    /// `cargo nextest run` jobs, driving each backend's real state machine against
    /// a real OS process. The Windows-specific half of the same fix (the job is
    /// still terminated, so descendants of an exited child are reaped instead of
    /// leaking) needs a second process in the job and lives in that backend's
    /// tests.
    #[test]
    fn terminating_a_child_that_exits_during_the_grace_window_is_prompt() {
        // A process that exits immediately, on either platform. Deliberately NOT
        // reaped here: production reaps through the teardown call itself, so the
        // pid must still be the child's (a zombie on Unix, a live process object
        // on Windows) when the state machine runs.
        let program = if cfg!(windows) { "cmd" } else { "true" };
        let args: &[&str] = if cfg!(windows) {
            &["/C", "exit", "0"]
        } else {
            &[]
        };
        let spawned = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn a short-lived helper");

        let group = AgentProcessGroup::adopt(Some(spawned.id()));
        let mut child: Box<dyn portable_pty::Child + Send + Sync> =
            Box::new(super::test_child::StdChild(spawned));

        let grace = std::time::Duration::from_secs(3);
        let started = std::time::Instant::now();
        terminate_child_with_grace_and_wait(
            &mut child,
            grace,
            &group,
            std::time::Duration::from_secs(1),
        );
        assert!(
            started.elapsed() < grace,
            "an already-exited child must not cost the full grace window (took {:?})",
            started.elapsed()
        );
    }

    /// PRD #1790 stage 3 (round-4 F5): a `pidfd_open` that fails says the
    /// process is gone only on `ESRCH`; a kernel without the call falls back
    /// to the bare pid; every other failure (a full descriptor table, a
    /// refused call) leaves nothing that may be signalled.
    #[cfg(unix)]
    #[test]
    fn a_pidfd_that_cannot_be_opened_is_not_signalled_by_its_pid() {
        assert_eq!(pidfd_open_failure(Some(libc::ESRCH)), Opened::Absent);
        assert_eq!(pidfd_open_failure(Some(libc::ENOSYS)), Opened::Handle(()));
        for errno in [
            Some(libc::EMFILE),
            Some(libc::ENFILE),
            Some(libc::EPERM),
            Some(libc::EINVAL),
            Some(libc::ENOMEM),
            None,
        ] {
            assert_eq!(pidfd_open_failure(errno), Opened::Unusable, "{errno:?}");
        }
        // A pid no process can hold opens nothing.
        assert!(matches!(ProcessHandle::open(0), Opened::Absent));
        assert!(matches!(ProcessHandle::open(u32::MAX), Opened::Absent));
        // This process, which the test may name, is held, never absent.
        match ProcessHandle::open(std::process::id()) {
            Opened::Handle(handle) => assert_eq!(handle.pid(), std::process::id()),
            Opened::Unusable => {}
            Opened::Absent => panic!("this process reads as absent"),
        }
    }
}
