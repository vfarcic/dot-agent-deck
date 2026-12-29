//! Windows process lifecycle (PRD #163 M3): Job-Object agent teardown +
//! `TerminateProcess` daemon-stop escalation.
//!
//! ## Agent teardown — Job Object, not `killpg`
//!
//! The Unix backend reaches an agent *and everything it spawned* with
//! `killpg(pid, …)`, which works because `portable-pty` `setsid`s the child into
//! its own process group. Windows has no such implicit grouping: a ConPTY child
//! is just a process, and terminating it leaves its descendants (the sub-shells
//! and tool processes an agent like Claude Code spawns) orphaned and running.
//!
//! The faithful analogue is a **Job Object**: [`AgentProcessGroup::ready`]
//! creates one per agent and [`AgentProcessGroup::start`] starts the child in
//! it, so every process the child creates is in the job too, and one `TerminateJobObject` call
//! reaps the whole tree atomically. That is the unconditional backstop —
//! the `killpg(SIGKILL)` equivalent — and it is what makes
//! [`force_kill_child_and_wait`] and the last phase of
//! [`terminate_child_with_grace_and_wait`] leak-free.
//!
//! Two consequences of "job membership is inherited forward only" are load-bearing
//! and easy to get wrong, so both are pinned by tests and spelled out where they
//! live:
//!
//! - The job must be created and joined **at spawn**, not at teardown — see
//!   [`AgentProcessGroup::start`], and [`AgentProcessGroup::adopt`] for what a
//!   process that joins later may leave outside.
//! - The **job handle**, never the direct child's exit status, decides the final
//!   reap. A ConPTY child that exits while its own descendants keep running is
//!   ordinary (a shell wrapper whose tool process outlives it), so a teardown that
//!   short-circuits on "the direct child is gone" leaks exactly the tree the job
//!   exists to reap — see phase 3 of [`terminate_child_with_grace_and_wait`].
//!
//! ## An agent gets time to end, and no signal to do so
//!
//! Unix starts a teardown with `killpg(SIGTERM)`. Windows has nothing to put in
//! its place (PRD #163 records the difference). `CTRL_BREAK_EVENT`, which this
//! backend used to send, never reached an agent, so none loses time to finish by
//! its absence: `GenerateConsoleCtrlEvent` signals processes on the *caller's*
//! console, and an agent's is its pane's. Measured on Windows (PRD #2828), the key
//! sent for an agent in a pane also left the sender alone, while for a child that
//! ran on the sender's console, leading no process group of its own, it ended the
//! sender. The deck has no such child; tests have, and it ended whole CI runs.
//!
//! So [`terminate_child_with_grace_and_wait`] polls `try_wait` for the same grace
//! budget as on Unix, so that an agent that ends by itself is not cut off, and
//! then `TerminateJobObject` guarantees the teardown. Where the caller has closed
//! the pane's console first (a restart of the agent, the daemon's own end), that
//! asks the agent to end; a closed pane keeps its console until after the wait.
//!
//! Writing `ETX` (Ctrl-C) into the ConPTY *input* stream would be a real request,
//! but it needs the agent's PTY writer, which this teardown seam does not own,
//! and PRD #163 lists "faithful SIGTERM-trap graceful-shutdown parity" as out of
//! scope for v1.
//!
//! ## Daemon stop — protocol first, `TerminateProcess` second
//!
//! There is no `SIGTERM` to send a detached daemon, and `CTRL_BREAK` cannot reach
//! it, because it has no console. So the graceful half is the existing, cross-platform
//! `KIND_SHUTDOWN`/ACK frame — declared via
//! [`super::GRACEFUL_STOP_DELIVERY`] and sent by the shared caller — while
//! [`terminate_pid`] only classifies liveness and [`force_kill_pid`] escalates
//! with `TerminateProcess`. No wire format branches on the platform.

mod agent_job;
mod detached;

pub use agent_job::{JobState, end_job, job_state};
pub use detached::{Detached, spawn_detached};

use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BAD_EXE_FORMAT, ERROR_DIRECTORY, ERROR_ELEVATION_REQUIRED,
    ERROR_EXE_MACHINE_TYPE_MISMATCH, ERROR_FILE_NOT_FOUND, ERROR_FILENAME_EXCED_RANGE,
    ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
    ERROR_VIRUS_INFECTED, HANDLE,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_TERMINATE, TerminateProcess,
};

use super::{TerminateSignal, checked_target_pid};

/// Exit code stamped on an agent tree we tore down ourselves. It reads as
/// "killed, did not exit on its own" — the closest thing to the Unix `SIGKILL`
/// wait-status.
const TEARDOWN_EXIT_CODE: u32 = 1;

/// `GetExitCodeProcess`'s "still running" sentinel (`STILL_ACTIVE` = 259 =
/// `STATUS_PENDING`). Spelled out locally rather than imported so the constant's
/// meaning is documented at the one place that compares against it.
///
/// Carries the well-known Win32 ambiguity: a process that *exits* with code 259
/// is indistinguishable from a running one. Harmless here — the only process this
/// is asked about is our own daemon, which never exits 259, and the caller's
/// authoritative liveness signal is the connect-poll, not this classification.
const STILL_ACTIVE: u32 = 259;

/// Owns a Win32 handle and closes it exactly once, on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` came from a successful `CreateJobObjectW` /
        // `OpenProcess` (constructors only ever wrap a non-null handle) and is
        // closed exactly once, here; nothing reads it afterwards.
        unsafe { CloseHandle(self.0) };
    }
}

/// The Windows counterpart of an agent's Unix process group: the **Job Object**
/// the agent and every process it spawns belong to.
///
/// Created and populated at spawn ([`Self::start`]) because job membership is
/// only inherited *forward* — assigning a process to a job later would leave the
/// descendants it had already spawned outside, so a retroactive
/// `TerminateJobObject` would miss exactly the processes it exists to reap.
/// Carried on [`crate::agent_pty::AgentPty`] / [`crate::agent_pty::RunningAgent`]
/// for the agent's lifetime and handed to the teardown helpers.
///
/// **The agent's processes end with the last handle to the job**
/// (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, PRD #2828), and this struct holds the
/// only one: it is never duplicated or handed out, and it is not inheritable.
/// So they end when this is dropped, and with the daemon however it ends, a
/// crash or `taskkill /F` included. That is deliberate. A new daemon restores
/// its agents by starting each one again with its conversation, and must be
/// able to rely on nothing of the old one still running: two agents would
/// otherwise write to one conversation and one checkout, and the old one,
/// whose pane is gone, could be reached by nobody. On Unix the loss of the
/// pane's terminal hangs the agent up; a Windows process with no console is
/// told nothing.
///
/// So drop this only where the agent is to end. **The job permits no
/// breakaway**: it sets neither limit for it, so a process started in it with
/// `CREATE_BREAKAWAY_FROM_JOB` is refused. Git for Windows' runtime asks for
/// breakaway for each program it starts wherever the job permits it, and Claude
/// Code runs its commands through Git Bash, so permitting it would let what an
/// agent starts outlive the daemon, the pane and `daemon stop --force`. A
/// daemon started in a pane therefore ends with that pane. A short probe whose
/// helpers may stay uses [`ProbeJob`], whose job has no such limit.
///
/// [`Default`] is the *unassigned* group — no job, so teardown degrades to a
/// single-process kill. It exists for one purpose: to leave behind as a
/// placeholder when the real group is moved out of a container (the spawn path's
/// `ChildGuard`). Never adopt a child into a defaulted group.
#[derive(Default)]
pub struct AgentProcessGroup {
    /// The job every process in the agent's tree belongs to. `None` when the
    /// grouping could not be established (see [`Self::start`]) — teardown then
    /// degrades to a single-process kill and says so.
    job: Option<OwnedHandle>,
    /// The job's name ([`agent_job`]), when the agent's whole tree is in it and
    /// ends with it.
    name: Option<String>,
}

// SAFETY: unlike a mutex — whose ownership is thread-affine (see
// `platform::lock::windows`) — a job-object handle has no thread affinity:
// `AssignProcessToJobObject`, `TerminateJobObject` and `CloseHandle` may be
// called from any thread and the kernel serializes access internally. The handle
// is owned exclusively by this struct (never duplicated, never handed out) and
// closed exactly once in `OwnedHandle::drop`, so moving the struct between
// threads — which the registry does, e.g. into `spawn_blocking` on the respawn
// path — and sharing it behind the registry's mutex are both sound.
unsafe impl Send for AgentProcessGroup {}
unsafe impl Sync for AgentProcessGroup {}

impl AgentProcessGroup {
    /// Adopt a freshly spawned child into a new Job Object so its whole
    /// descendant tree can later be reaped in one call.
    ///
    /// Infallible by design: every failure below degrades to "no job", which the
    /// teardown helpers handle by killing the direct child only (and logging that
    /// descendants may leak). A Windows-specific job quirk must not be able to
    /// fail an agent spawn that is otherwise fine.
    ///
    /// Failure modes, all warned about:
    /// - `pid` is `None`/0 — `portable-pty`'s `Child::process_id()` is allowed to
    ///   return `None`; the [`checked_target_pid`] guard also refuses 0 (never a
    ///   real child, and a wildcard in the sibling Win32 calls).
    /// - `CreateJobObjectW` fails — an unnamed job with the default security
    ///   descriptor needs no privileges, so this is exceptional.
    /// - `OpenProcess` fails — the child died between spawn and here.
    /// - `AssignProcessToJobObject` fails — most plausibly `ERROR_ACCESS_DENIED`
    ///   from a parent job that forbids nesting. (Nested jobs have been supported
    ///   since Windows 8, i.e. on every host this project targets, but a
    ///   supervisor's job can still be configured to refuse.)
    ///
    /// PID-reuse safety: we resolve the pid through `OpenProcess` rather than
    /// taking the child's handle (`portable-pty`'s `Child` does not expose it),
    /// which is normally a TOCTOU window. It is closed here by the caller's
    /// ownership: the `Child` this pid came from is alive and holds an open
    /// handle to the process, and Windows does not recycle a PID while any handle
    /// to the process object remains — so the pid cannot name a different process
    /// than the one we just spawned.
    ///
    /// # What a process that runs already may leave outside
    ///
    /// Job membership is inherited *forward* only, so what the child started
    /// before it joined did not join with it. That is put in the job too
    /// ([`agent_job::take_in_children_of`]), except a process whose own parent
    /// had ended by then, which nothing connects to the child any more. So an
    /// agent is started inside its job instead ([`Self::start`]); this is for a
    /// process somebody else started, such as a probe's.
    pub fn adopt(pid: Option<u32>) -> Self {
        Self::ready().adopting(pid)
    }

    /// A group with nobody in it yet, made before the agent, which starts in it
    /// ([`Self::start`]).
    pub fn ready() -> Self {
        Self::ready_with(Some(|job| end_with_last_handle(job, 0)))
    }

    /// Start `cmd` on `slave` inside this group's job, so that nothing it
    /// starts, however early, is outside (review of PR #2945).
    ///
    /// A job that cannot be used does not keep the agent from starting: when
    /// the start in the job fails, the agent is started without and then put in
    /// ([`Self::adopting`]). The log says so, and the group gives no name
    /// ([`Self::held_by`]), since the job may not hold all of it.
    ///
    /// There is no second try when the error is about the program or its folder
    /// ([`is_about_the_program`]). Any other error may be the job's, "access
    /// denied" included, which Windows gives for both. When the second try fails
    /// too, its error is returned and the log has both.
    pub fn start(
        mut self,
        slave: &dyn portable_pty::SlavePty,
        cmd: portable_pty::CommandBuilder,
    ) -> anyhow::Result<(Box<dyn portable_pty::Child + Send + Sync>, Self)> {
        let Some(job) = self.job.as_ref() else {
            // `ready` said why there is none.
            return Ok((slave.spawn_command(cmd)?, self));
        };
        let mut inside = cmd.clone();
        inside.start_in_job(job.0);
        let refused = match slave.spawn_command(inside) {
            Ok(child) => return Ok((child, self)),
            Err(refused) if is_about_the_program(&refused) => return Err(refused),
            Err(refused) => refused,
        };
        let child = slave.spawn_command(cmd).inspect_err(|error| {
            tracing::warn!(
                in_job = %refused,
                without_job = %error,
                "the agent started neither inside its job nor without it"
            );
        })?;
        tracing::warn!(
            error = %refused,
            "the agent did not start inside its job, but did without it; it is put in now, but \
             what it started before may survive teardown, and after a restart of the daemon the \
             agent is not brought back by itself"
        );
        self.name = None;
        let pid = child.process_id();
        Ok((child, self.adopting(pid)))
    }

    /// [`Self::ready`], with what gives the job its limit, `None` for a job whose
    /// processes may outlive its last handle. A job that cannot be given the
    /// limit is used without it, says so and has no name ([`Self::held_by`]).
    fn ready_with(limit: Option<fn(&OwnedHandle) -> std::io::Result<()>>) -> Self {
        let named = limit
            .map(|_| agent_job::create())
            .and_then(|made| match made {
                Ok(made) => Some(made),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "cannot give the agent's job a name; after a restart of the daemon the \
                         agent is not brought back by itself"
                    );
                    None
                }
            });
        let (job, mut name) = match named {
            Some((job, name)) => (job, Some(name)),
            None => {
                // SAFETY: NULL attributes = default security descriptor (the job
                // is unnamed, so it is reachable only through this handle); NULL
                // name = an anonymous job. Returns a null handle on failure,
                // checked below.
                let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
                if job.is_null() {
                    tracing::warn!(
                        error = %std::io::Error::last_os_error(),
                        "CreateJobObjectW failed; agent descendants may survive teardown"
                    );
                    return Self::default();
                }
                (OwnedHandle(job), None)
            }
        };
        // Before the child joins, so that it is never in the job without it.
        if let Some(limit) = limit
            && let Err(error) = limit(&job)
        {
            tracing::warn!(
                %error,
                "cannot have the agent's processes end with the daemon; they may outlive it"
            );
            name = None;
        }
        Self {
            job: Some(job),
            name,
        }
    }

    /// Put the freshly spawned child `pid` into this group.
    pub fn adopting(self, pid: Option<u32>) -> Self {
        let unassigned = Self::default();
        let Some(pid) = pid.and_then(|pid| checked_target_pid(pid).ok()) else {
            tracing::warn!(
                ?pid,
                "spawned agent has no usable pid; it will not be adopted into a job object, so \
                 its descendants may survive teardown"
            );
            return unassigned;
        };
        let Self {
            job: Some(job),
            mut name,
        } = self
        else {
            return unassigned;
        };

        // PROCESS_SET_QUOTA + PROCESS_TERMINATE are exactly the rights
        // `AssignProcessToJobObject` documents as required.
        // SAFETY: `binherithandle: 0` (nothing inherits this handle); the pid is
        // guarded non-zero and pinned live by the caller's `Child` handle. A null
        // return means failure, checked below.
        let child = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
        if child.is_null() {
            tracing::warn!(
                pid,
                error = %std::io::Error::last_os_error(),
                "OpenProcess for job assignment failed; agent descendants may survive teardown"
            );
            return unassigned;
        }
        let child = OwnedHandle(child);

        // SAFETY: both handles are live and owned here; the call only records
        // membership in the kernel and retains neither handle — closing the
        // process handle right after (via `child`'s Drop) does not undo it.
        if unsafe { AssignProcessToJobObject(job.0, child.0) } == 0 {
            tracing::warn!(
                pid,
                error = %std::io::Error::last_os_error(),
                "AssignProcessToJobObject failed (a nesting-hostile parent job?); agent \
                 descendants may survive teardown"
            );
            return unassigned;
        }

        if !agent_job::take_in_children_of(&job, pid) && name.is_some() {
            tracing::warn!(
                pid,
                "what the agent started before it was in its job may be outside it; after a \
                 restart of the daemon the agent is not brought back by itself"
            );
            name = None;
        }
        Self {
            job: Some(job),
            name,
        }
    }

    /// The name of the job that holds the agent's whole tree and ends it with
    /// the daemon, which a later daemon can ask ([`job_state`]). `None` when
    /// the deck cannot promise that.
    pub fn held_by(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Reap the agent and every descendant in its job. Returns `false` when
    /// there is no job to terminate (so the caller falls back to a single-process
    /// kill) or the call failed.
    ///
    /// `pub(crate)` for the Claude Code version probe
    /// (`hooks_manage::probe_claude_version`), which adopts its
    /// `claude --version` child into a job for the same reason an agent is
    /// adopted — so a helper that outlives the direct child dies with it. The
    /// other probes go through [`ProbeJob`].
    pub(crate) fn terminate_tree(&self, phase: &'static str) -> bool {
        let Some(job) = self.job.as_ref() else {
            return false;
        };
        // SAFETY: `job.0` is the live job handle this struct owns; the call is
        // idempotent (terminating an already-empty/terminated job succeeds) and
        // affects only processes assigned to this job.
        if unsafe { TerminateJobObject(job.0, TEARDOWN_EXIT_CODE) } == 0 {
            tracing::warn!(
                phase = %phase,
                error = %std::io::Error::last_os_error(),
                "TerminateJobObject failed; falling back to a single-process kill"
            );
            return false;
        }
        true
    }
}

/// Whether a failed start is certain to be about the program or its folder, not
/// the job it was to start in. An error that could be either answers `false`.
fn is_about_the_program(error: &anyhow::Error) -> bool {
    let code = error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error);
    code.is_some_and(|code| {
        matches!(
            code as u32,
            ERROR_FILE_NOT_FOUND
                | ERROR_PATH_NOT_FOUND
                | ERROR_SHARING_VIOLATION
                | ERROR_INVALID_NAME
                | ERROR_BAD_EXE_FORMAT
                | ERROR_FILENAME_EXCED_RANGE
                | ERROR_EXE_MACHINE_TYPE_MISMATCH
                | ERROR_VIRUS_INFECTED
                | ERROR_DIRECTORY
                | ERROR_ELEVATION_REQUIRED
        )
    })
}

/// A short-lived probe's process tree, in a Job Object that is terminated when
/// this is dropped, unless [`Self::release`] was called first. So each way a
/// probe gives up, an early return included, stops the processes in the job:
/// an npm `.cmd` can exit while the Node it ran still holds the output pipe,
/// and a kill of the direct child reaches neither (PRD #164).
///
/// Best effort: [`AgentProcessGroup::adopt`] documents when there is no job and
/// which descendants are never in it, and a termination that fails is logged.
pub(crate) struct ProbeJob {
    group: AgentProcessGroup,
    phase: &'static str,
    released: bool,
}

impl ProbeJob {
    /// Adopt `child` right after it was spawned. [`AgentProcessGroup::adopt`]
    /// has the window this leaves and what a failed adoption means.
    pub(crate) fn adopt(child: &std::process::Child, phase: &'static str) -> Self {
        Self::adopt_pid(Some(child.id()), phase)
    }

    /// [`Self::adopt`] for a child of another library, by the id it has while
    /// its handle is held open.
    pub(crate) fn adopt_pid(pid: Option<u32>, phase: &'static str) -> Self {
        Self {
            group: AgentProcessGroup::ready_with(None).adopting(pid),
            phase,
            released: false,
        }
    }

    /// The probe ran to its end: leave whatever it started running.
    pub(crate) fn release(mut self) {
        self.released = true;
    }
}

impl Drop for ProbeJob {
    fn drop(&mut self) {
        if !self.released {
            self.group.terminate_tree(self.phase);
        }
    }
}

/// Tear the agent's whole tree down, falling back to `portable-pty`'s
/// single-process kill when there is no job (see [`AgentProcessGroup::adopt`]).
///
/// Returns whether the JOB-object teardown succeeded. `false` means the
/// single-process fallback below ran instead, so any descendant the agent
/// spawned survives; see the Unix twin for why issue #1118 surfaces this rather
/// than swallowing it.
fn reap_tree_or_fallback(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    group: &AgentProcessGroup,
    phase: &'static str,
) -> bool {
    if group.terminate_tree(phase) {
        return true;
    }
    tracing::warn!(
        pid = ?child.process_id(),
        phase = %phase,
        "no job object for this agent — killing the direct child only; any descendants it \
         spawned will leak"
    );
    let _ = child.kill();
    false
}

/// Forcefully terminate the child *and every descendant in its Job Object* and
/// reap it — the `killpg(SIGKILL)` equivalent. Callers should drop the
/// master/writer/reader handles before invoking this so any I/O blocked on the
/// PTY unblocks first.
pub fn force_kill_child_and_wait(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    group: &AgentProcessGroup,
) {
    // Deliberately discarded, for the same reason as the Unix twin: the blocking
    // `wait()` below is this caller's own answer.
    let _ = force_kill_child_group(child, group);
    let _ = child.wait();
}

/// The TERMINATE half of [`force_kill_child_and_wait`]: run the Job-Object
/// backstop over the agent's whole tree and return **without reaping** the
/// direct child.
///
/// Issue #581 — see the Unix twin for why a caller holding several agents must
/// be able to terminate them all before waiting on any one of them. The Windows
/// hazard is the same shape: `Child::wait` blocks until the direct child's
/// handle signals, and a caller that interleaves terminate-then-wait per agent
/// leaves every later agent's job un-terminated for as long as one child takes
/// to go away.
///
/// **The return value is a NEGATIVE signal, not a delivery receipt** (issue
/// #1118, Greptile P1), and it means the same thing as the Unix twin's even
/// though the mechanism differs: `false` says the primary teardown —
/// `TerminateJobObject` over the agent's whole tree — reported a failure, so the
/// single-process fallback ran and any descendant survives. `true` says nothing
/// reported a failure. `force_kill_and_reap_all` reports it on the agents it
/// gives up on.
#[must_use = "this is how a caller learns the force-kill did not land; issue #1118's Greptile P1 \
              was exactly this value being dropped. Discard it with `let _ =` only where you have \
              another answer (a blocking `wait()` right after), never by accident"]
pub fn force_kill_child_group(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    group: &AgentProcessGroup,
) -> bool {
    reap_tree_or_fallback(child, group, "force-kill")
}

/// Wait-then-force teardown used by the single-pane Ctrl+W path: poll `try_wait`
/// until the child exits or `grace` elapses, then `TerminateJobObject` as the
/// unconditional backstop. The final reap is bounded by `reap_deadline` and never
/// enters blocking `Child::wait`.
///
/// Structurally identical to the Unix `SIGTERM` → poll → `SIGKILL` sequence
/// (same 50 ms poll cadence, same "an early exiter is not penalised by the
/// deadline" property), without its first signal; see the module docs.
///
/// One deliberate structural difference from Unix, and the reason phase 3 is not
/// simply skipped when the child exits inside the grace window (PRD #163 review):
/// **the Job Object, not the direct child, decides when teardown is done.** On
/// Unix an exited child means the process group is addressable but usually empty,
/// and `killpg(SIGKILL)` on a group whose leader is gone is the same "reach the
/// survivors" call phase 3 makes here — so returning early is harmless there. On
/// Windows the direct child exiting says *nothing* about its job: a ConPTY child
/// that spawns a tool process and exits (a shell wrapper, a launcher, `cmd /c`)
/// leaves that tool process running *inside the job*, and nothing else will ever
/// reap it. So an exited child still gets a `TerminateJobObject`.
pub fn terminate_child_with_grace_and_wait(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    grace: Duration,
    group: &AgentProcessGroup,
    reap_deadline: Duration,
) -> super::ChildTermination {
    // Phase 1, which signals on Unix, sends nothing (see the module docs).

    // Phase 2: poll `try_wait` until the child exits or the grace elapses.
    let deadline = std::time::Instant::now() + grace;
    let mut child_exited = false;
    while std::time::Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => {
                child_exited = true;
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    // Phase 3: guaranteed backstop — reaches survivors *and* descendants
    // whether or not the child ended by itself.
    if child_exited {
        // `try_wait` already reaped the direct child, so there is no process for
        // the single-process fallback to kill and no status left to collect —
        // but its descendants may still be in the job, so the job is still
        // terminated. `terminate_tree` is a no-op-safe call on a job whose
        // processes have all exited.
        group.terminate_tree("graceful-close-terminate-job-after-child-exit");
        return super::ChildTermination::Reaped;
    }
    let kill_reported_ok = reap_tree_or_fallback(child, group, "graceful-close-terminate-job");
    if super::reap_child_with_deadline(child, reap_deadline) {
        super::ChildTermination::Reaped
    } else {
        super::ChildTermination::Unreaped { kill_reported_ok }
    }
}

/// The daemon-wide `shutdown_all_graceful` "SIGTERM phase" for one agent: sends
/// nothing and returns without waiting (the caller polls every
/// agent together, then force-kills survivors via
/// [`force_kill_child_and_wait`], which is where the Job-Object backstop runs).
/// `phase` tags the tracing payload, as on Unix.
pub fn send_sigterm_to_child_group(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
    phase: &'static str,
) {
    tracing::debug!(pid = child.process_id(), phase = %phase, "no signal to send on Windows");
}

// ---------------------------------------------------------------------------
// Daemon-stop termination by PID.
// ---------------------------------------------------------------------------

/// Open `pid` with the given access rights, mapping "there is no such process"
/// onto `Ok(None)` — the Windows `ESRCH`.
///
/// `OpenProcess` reports a dead/never-existed pid as `ERROR_INVALID_PARAMETER`
/// (there is no distinct "no such process" code); anything else — notably
/// `ERROR_ACCESS_DENIED` for a process owned by another user — is a genuine
/// failure and is surfaced, never swallowed into "already gone".
fn open_process(pid: u32, access: u32) -> std::io::Result<Option<OwnedHandle>> {
    let pid = checked_target_pid(pid)?;
    // SAFETY: no pointer arguments; `binherithandle: 0`. Returns a null handle on
    // failure, which is checked before the handle is wrapped/used.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(None);
        }
        return Err(err);
    }
    Ok(Some(OwnedHandle(handle)))
}

/// A live claim on the *identity* of a pid: while this is held, Windows cannot
/// hand `pid` to a different process (PRD #163 review — Greptile P1).
///
/// The mechanism is the one Win32 guarantee that makes by-pid termination safe: a
/// process id stays reserved as long as any handle to the process **object** is
/// open, even after the process itself exits. So one handle held across the whole
/// `daemon stop` escalation — graceful ask, 5 s poll for the daemon to die, then
/// `TerminateProcess` — makes it impossible for that final call to reach anything
/// but the daemon we probed. Without it the recycling window is not a theoretical
/// sliver but the *expected* path: we deliberately wait for the target to exit and
/// then name its pid.
///
/// It carries no access rights worth having on purpose —
/// `PROCESS_QUERY_LIMITED_INFORMATION` is the cheapest right that keeps the object
/// alive, and the identity guarantee comes from holding *a* handle, not from which
/// rights it holds. [`terminate_pid`] / [`force_kill_pid`] still open their own
/// handles with the rights they need, and while a pin is held those opens
/// provably resolve to the same process.
///
/// This is the anchor the agent teardown path already has for free (its caller
/// holds a `std::process::Child`, whose handle pins the pid the same way) and that
/// `daemon stop`, which only ever had a number, was missing.
pub struct PinnedProcess(#[allow(dead_code)] OwnedHandle);

impl std::fmt::Debug for PinnedProcess {
    /// Deliberately opaque: the raw handle value is noise in a log line, and the
    /// only thing worth knowing about a pin is that one is held.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PinnedProcess")
    }
}

// SAFETY: `PinnedProcess` wraps a Win32 `HANDLE`, which is `*mut c_void` and so
// `!Send` by inference alone — not because moving one between threads is unsound.
// A handle is a per-process kernel-object reference, valid from any thread in the
// owning process; `CloseHandle` carries no thread affinity either, so the `Drop`
// above is correct wherever it runs. (Thread affinity applies to a few specific
// object types such as window and GDI handles. This one is `OpenProcess` with
// `PROCESS_QUERY_LIMITED_INFORMATION`, which has none.) The wrapper never hands
// out the raw handle and closes it exactly once, so there is no aliasing to race.
//
// This is load-bearing rather than tidiness. `run_daemon_stop` holds the pin
// across `.await`s on purpose — the pin's whole job is to keep the pid's identity
// stable for the escalation window (`src/daemon_stop.rs:168-226`) — which makes
// the enclosing future `!Send` without this. Tauri requires a `Send` future for
// every `#[tauri::command]`, so the desktop crate's `desktop_run_action` failed to
// compile on Windows with E0277 the moment it called into this path. Implemented
// on `PinnedProcess` rather than on `OwnedHandle` to keep the claim as narrow as
// the need: the pin is the only handle that crosses an await.
unsafe impl Send for PinnedProcess {}

/// Pin `pid`'s identity for as long as the returned value is held — see
/// [`PinnedProcess`].
///
/// `Ok(None)` means the process was already gone (the `ESRCH` analogue), so there
/// is nothing to pin *and* nothing to terminate. `Err` means the pin genuinely
/// failed (e.g. `ERROR_ACCESS_DENIED`); callers must treat that as "do not
/// escalate by pid" rather than as "already gone", since an unpinned pid is
/// exactly what makes escalation unsafe.
pub fn pin_process(pid: u32) -> std::io::Result<Option<PinnedProcess>> {
    Ok(open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.map(PinnedProcess))
}

/// Classify the daemon PID for the *graceful* half of `daemon stop`.
///
/// Windows has no `SIGTERM`, so — unlike the Unix backend — this call delivers
/// nothing. Per [`super::GRACEFUL_STOP_DELIVERY`] the graceful request on this
/// platform is the shared `KIND_SHUTDOWN`/ACK frame, which
/// [`crate::build_version_handshake::terminate_daemon_graceful`] has already sent
/// by the time it gets here; what the shared escalation state machine still needs
/// from the platform is the Unix `ESRCH` distinction:
///
/// - [`TerminateSignal::AlreadyGone`] — the daemon is already gone
///   (`OpenProcess` → `ERROR_INVALID_PARAMETER`, or an open handle whose exit
///   code is no longer `STILL_ACTIVE`), so there is nothing to wait for and the
///   caller reports `Stopped` immediately.
/// - [`TerminateSignal::Delivered`] — the daemon is still alive, so the caller
///   polls for it to disappear and escalates to [`force_kill_pid`] if it does
///   not. This is also the answer when the shutdown frame was never acknowledged,
///   which is deliberate: a wedged daemon must reach the force escalation, and it
///   is the same thing Unix does with a `SIGTERM` the daemon ignores.
///
/// A pid of 0 is refused up front (`InvalidInput`) rather than opened — see
/// [`checked_target_pid`].
pub fn terminate_pid(pid: u32) -> std::io::Result<TerminateSignal> {
    let Some(handle) = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)? else {
        return Ok(TerminateSignal::AlreadyGone);
    };

    let mut code: u32 = 0;
    // SAFETY: `handle.0` is a live process handle opened with
    // PROCESS_QUERY_LIMITED_INFORMATION (which is sufficient for
    // `GetExitCodeProcess`); `code` is a stack `u32` that outlives the call and is
    // the only thing written.
    if unsafe { GetExitCodeProcess(handle.0, &mut code) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    if code == STILL_ACTIVE {
        Ok(TerminateSignal::Delivered)
    } else {
        // A process object outlives the process itself while any handle to it is
        // open, so "openable" is not "alive". Its exit code says which.
        Ok(TerminateSignal::AlreadyGone)
    }
}

/// Daemon-stop force escalation by PID: `TerminateProcess`, the Windows
/// `SIGKILL`. Same pid guard as [`terminate_pid`].
///
/// The target ends with [`super::REQUESTED_STOP_EXIT`], not
/// [`TEARDOWN_EXIT_CODE`]: this is the escalation of a stop somebody asked
/// for, and `daemon supervise` must not start the daemon again after it.
///
/// Mirrors the Unix contract exactly, including its rough edge: a target that
/// vanished between the grace window and this call surfaces as an error
/// (`ERROR_INVALID_PARAMETER`, the `ESRCH` analogue) rather than a silent
/// success, because that is what `force_kill_pid` does on Unix and the shared
/// caller maps both onto the same `TerminateFailed`.
pub fn force_kill_pid(pid: u32) -> std::io::Result<()> {
    let Some(handle) = open_process(pid, PROCESS_TERMINATE)? else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("no process with pid {pid}; it exited before the force escalation"),
        ));
    };
    // SAFETY: `handle.0` is a live process handle opened with PROCESS_TERMINATE;
    // the call takes no pointers and cannot affect any other process.
    if unsafe { TerminateProcess(handle.0, super::REQUESTED_STOP_EXIT as u32) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Foreground process-group query (PRD #370 M1).
// ---------------------------------------------------------------------------

/// Always `None` on Windows: `portable_pty::MasterPty::process_group_leader`
/// is `#[cfg(unix)]`-only on the trait itself (there is no Windows console
/// analogue of a pty foreground process group — Windows pipes/conpty have no
/// equivalent of `tcgetpgrp`), so the method does not exist to call here at
/// all. See `unix.rs` for the real implementation. Callers must treat `None`
/// as "no signal available" and fall back to whatever status they already
/// have, never as "not busy".
pub fn foreground_pgid(_master: &dyn portable_pty::MasterPty) -> Option<i32> {
    None
}

// ---------------------------------------------------------------------------
// Process-table sample (PRD #386 M1).
// ---------------------------------------------------------------------------

/// Always `None` on Windows: PRD #386 scopes native Windows process walking
/// out, exactly as [`foreground_pgid`] does today. There is also nothing for
/// the discriminator to compare — the whole signal rests on POSIX sessions
/// (`getsid(2)`), which Windows has no analogue of, so a `Toolhelp32Snapshot`
/// walk would enumerate a tree it could not classify.
///
/// Callers must treat `None` as "no signal available" and leave whatever status
/// they already have alone, never read it as "not busy". The cross-platform
/// half — [`super::ProcessInfo`], [`super::descendants`] and
/// [`super::descendant_shell_activity`] — still compiles and is still tested
/// here, so a future Windows backend only has to supply this one function.
pub fn process_table(_roots: &[i32]) -> Option<Vec<super::ProcessInfo>> {
    None
}

/// The async twin of [`process_table`], so the daemon's poll loop needs no
/// `cfg` branch of its own (issue #429). Unconditionally `None` for the same
/// reason, and it never awaits anything: there is no subprocess to bound, so the
/// caller's timeout simply never fires here.
pub async fn process_table_async(_roots: &[i32]) -> Option<Vec<super::ProcessInfo>> {
    None
}

// ---------------------------------------------------------------------------
// Orphan watchdog (test-gated, OFF in production).
// ---------------------------------------------------------------------------

/// Audit F3: the program file process `pid` runs, as a drive-letter path.
/// `None` when the process is gone or this user may not query it.
pub fn executable_of(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()??;
    // The longest path Windows has, so one call is enough.
    let mut path = vec![0u16; 32 * 1024];
    let mut len = path.len() as u32;
    // SAFETY: `process` is open with the right the call needs, and `len` is
    // the buffer's true length, which the call replaces with the path's.
    let ok = unsafe {
        QueryFullProcessImageNameW(process.0, PROCESS_NAME_WIN32, path.as_mut_ptr(), &mut len)
    };
    (ok != 0).then(|| std::ffi::OsString::from_wide(&path[..len as usize]).into())
}

/// PRD #2828: whether no process has the number `pid`. Anything else reads as
/// running: one this user may not query, and one that ended while somebody
/// still holds it open.
pub fn process_is_gone(pid: u32) -> bool {
    matches!(
        open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION),
        Ok(None)
    )
}

/// PRD #2828: whether process `pid` has ended: no process has the number, or
/// the one that has it exited and somebody still holds it open. One this user
/// may not query reads as running.
pub fn process_has_ended(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Threading::{PROCESS_SYNCHRONIZE, WaitForSingleObject};
    match open_process(pid, PROCESS_SYNCHRONIZE) {
        Ok(None) => return true,
        // A process that ended with the code `STILL_ACTIVE` (259) has ended
        // all the same, which its code alone does not say.
        // SAFETY: `process` is open with the right to wait on it.
        Ok(Some(process)) => {
            return unsafe { WaitForSingleObject(process.0, 0) } == WAIT_OBJECT_0;
        }
        Err(_) => {}
    }
    // One this user may query and not wait for.
    match open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION) {
        Ok(None) => true,
        Ok(Some(process)) => {
            let mut code = 0;
            // SAFETY: `process` is open with query rights, which
            // `GetExitCodeProcess` needs, and `code` outlives the call.
            (unsafe { GetExitCodeProcess(process.0, &mut code) }) != 0 && code != STILL_ACTIVE
        }
        Err(_) => false,
    }
}

/// PRD #2828: the arguments process `pid` was started with, its program first,
/// split as Windows programs split them. `None` when the process is gone, this
/// user may not query it, or it has none.
pub fn command_line_of(pid: u32) -> Option<Vec<String>> {
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()??;
    // The string's header and, behind it, at most the 64 KiB its length can say.
    const HEADER: usize = std::mem::size_of::<UNICODE_STRING>();
    let mut buffer = vec![0u64; (HEADER + 64 * 1024 + 16) / 8];
    let size = u32::try_from(buffer.len() * 8).ok()?;
    let mut written = 0u32;
    // SAFETY: `process` is open with the right the call needs, and `size` is the
    // true size of `buffer`, which is aligned for the header.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            size,
            &mut written,
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so `buffer` begins with the header.
    let header = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let units = usize::from(header.Length) / 2;
    if header.Buffer.is_null() || units == 0 {
        return None;
    }
    // SAFETY: the string is `Length` bytes at `Buffer`, which the call points
    // into `buffer`.
    let line = unsafe { std::slice::from_raw_parts(header.Buffer, units) };
    split_command_line(line)
}

/// What another process was started with and keeps up to date in its own
/// memory: its `RTL_USER_PROCESS_PARAMETERS`, which Windows documents only in
/// part. The offsets are those of a 64-bit process, the only kind the deck is
/// built for.
pub(crate) struct Parameters<'p> {
    process: std::os::windows::io::BorrowedHandle<'p>,
    at: u64,
}

impl<'p> Parameters<'p> {
    /// Those of `process`, open with the rights to query it and to read its
    /// memory.
    pub(crate) fn of(process: std::os::windows::io::BorrowedHandle<'p>) -> Option<Self> {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Wdk::System::Threading::{
            NtQueryInformationProcess, ProcessBasicInformation,
        };
        use windows_sys::Win32::System::Threading::PROCESS_BASIC_INFORMATION;
        /// `PEB::ProcessParameters`.
        const PARAMETERS: u64 = 0x20;

        let mut basic = PROCESS_BASIC_INFORMATION::default();
        let mut length = 0;
        // SAFETY: an open process handle, and an out-buffer of the type and
        // size this class fills.
        let status = unsafe {
            NtQueryInformationProcess(
                process.as_raw_handle() as HANDLE,
                ProcessBasicInformation,
                std::ptr::from_mut(&mut basic).cast(),
                std::mem::size_of::<PROCESS_BASIC_INFORMATION>() as u32,
                &mut length,
            )
        };
        if status != 0 || basic.PebBaseAddress.is_null() {
            return None;
        }
        let block = Self {
            process,
            at: basic.PebBaseAddress as u64,
        };
        let at = block.word(PARAMETERS)?;
        (at != 0).then_some(Self { process, at })
    }

    /// The 64-bit value `offset` bytes into them.
    pub(crate) fn word(&self, offset: u64) -> Option<u64> {
        let mut word = [0; 8];
        self.memory(self.at + offset, &mut word)
            .then(|| u64::from_ne_bytes(word))
    }

    /// Fill `into` from the address `at` of the process, or say that it isn't
    /// all there.
    fn memory(&self, at: u64, into: &mut [u8]) -> bool {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
        // SAFETY: the address is the other process' and is only read through
        // this call, which fails for one that is not there; the buffer is ours
        // and as long as the length says.
        unsafe {
            ReadProcessMemory(
                self.process.as_raw_handle() as HANDLE,
                at as *const _,
                into.as_mut_ptr().cast(),
                into.len(),
                std::ptr::null_mut(),
            ) != 0
        }
    }

    /// The `UNICODE_STRING` `offset` bytes into them.
    fn text(&self, offset: u64) -> Option<std::ffi::OsString> {
        // Its length in bytes is the first two of the first word, its buffer
        // the second word.
        let length = usize::from(self.word(offset)? as u16);
        let mut text = vec![0; length];
        self.memory(self.word(offset + 8)?, &mut text)
            .then(|| wide(&text))
    }

    /// The environment block, up to the empty string that ends it. Read page
    /// by page, since what follows it may not be there.
    fn variables(&self) -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
        const ENVIRONMENT: u64 = 0x80;
        const PAGE: u64 = 4096;
        /// Far more than programs are given, so a block with no end is not
        /// read for ever.
        const MAX: usize = 4 * 1024 * 1024;

        let mut at = self.word(ENVIRONMENT).filter(|at| *at != 0)?;
        let mut block = Vec::new();
        loop {
            let mut page = vec![0; (PAGE - at % PAGE) as usize];
            if block.len() > MAX || !self.memory(at, &mut page) {
                return None;
            }
            at += page.len() as u64;
            block.extend(page);
            if let Some(variables) = variables_in(&block) {
                return Some(variables);
            }
        }
    }
}

/// UTF-16 `bytes` as text.
fn wide(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt as _;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_ne_bytes(*unit))
        .collect();
    std::ffi::OsString::from_wide(&units)
}

/// The variables of the environment block that `bytes` begin with, or `None`
/// when its end is not among them. A name may begin with `=`, as those that
/// keep each drive's folder do.
fn variables_in(bytes: &[u8]) -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    let mut variables = Vec::new();
    let mut rest = bytes;
    loop {
        let end = rest
            .as_chunks::<2>()
            .0
            .iter()
            .position(|unit| *unit == [0, 0])?
            * 2;
        if end == 0 {
            return Some(variables);
        }
        let entry = &rest[..end];
        if let Some(equals) = entry
            .as_chunks::<2>()
            .0
            .iter()
            .skip(1)
            .position(|unit| *unit == [b'=', 0])
        {
            let equals = (equals + 1) * 2;
            variables.push((wide(&entry[..equals]), wide(&entry[equals + 2..])));
        }
        rest = &rest[end + 2..];
    }
}

/// PRD #2828: the folder process `pid`, started at `start`, is in and its
/// environment variables, as it has them now. `PermissionDenied` when this
/// user may not look into it, `NotFound` when it is gone, and `Unsupported`
/// for a 32-bit program, which keeps its own copy elsewhere.
pub(crate) fn folder_and_variables_of(
    pid: u32,
    start: u64,
) -> std::io::Result<(
    std::path::PathBuf,
    Vec<(std::ffi::OsString, std::ffi::OsString)>,
)> {
    use std::io::{Error, ErrorKind};
    use std::os::windows::io::BorrowedHandle;
    use windows_sys::Wdk::System::Threading::{NtQueryInformationProcess, ProcessWow64Information};
    use windows_sys::Win32::System::Threading::PROCESS_VM_READ;
    /// `RTL_USER_PROCESS_PARAMETERS::CurrentDirectory.DosPath`.
    const FOLDER: u64 = 0x38;

    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ)?
        .ok_or(ErrorKind::NotFound)?;
    // Asked while the process is held, so its number is still its own.
    if process_start_of(pid) != Some(start) {
        return Err(ErrorKind::NotFound.into());
    }
    let mut wow64 = 0usize;
    let mut length = 0;
    // SAFETY: `process` is open with the right the call needs, and the buffer
    // is the pointer-sized value this class fills.
    let status = unsafe {
        NtQueryInformationProcess(
            process.0,
            ProcessWow64Information,
            std::ptr::from_mut(&mut wow64).cast(),
            std::mem::size_of::<usize>() as u32,
            &mut length,
        )
    };
    if status != 0 || wow64 != 0 {
        return Err(ErrorKind::Unsupported.into());
    }
    // SAFETY: `process` stays open for as long as this borrow is used.
    let held = unsafe { BorrowedHandle::borrow_raw(process.0 as _) };
    let read = || {
        let parameters = Parameters::of(held)?;
        Some((parameters.text(FOLDER)?, parameters.variables()?))
    };
    let (folder, variables) = read().ok_or_else(|| Error::from(ErrorKind::WouldBlock))?;
    if folder.is_empty() {
        return Err(ErrorKind::WouldBlock.into());
    }
    Ok((folder.into(), variables))
}

/// `line`, a whole command line, as the arguments Windows reads in it.
fn split_command_line(line: &[u16]) -> Option<Vec<String>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::UI::Shell::CommandLineToArgvW;
    let line: Vec<u16> = line.iter().copied().chain([0]).collect();
    let mut count = 0i32;
    // SAFETY: `line` ends in a zero, and `count` is a stack value to write.
    let found = unsafe { CommandLineToArgvW(line.as_ptr(), &mut count) };
    if found.is_null() {
        return None;
    }
    let words = (0..usize::try_from(count).unwrap_or(0))
        .map(|n| {
            // SAFETY: the call answered `count` pointers to strings that end in
            // a zero, all in the one block freed below.
            unsafe {
                let word = *found.add(n);
                let len = (0..).take_while(|&at| *word.add(at) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(word, len))
            }
        })
        .collect();
    // SAFETY: `found` is the block the call allocated, freed once.
    unsafe { LocalFree(found.cast()) };
    Some(words)
}

/// PRD #2828: every process of one snapshot, as the snapshot names it, or
/// `None` when none can be taken.
pub(crate) fn listed_processes() -> Option<Vec<crate::composer_probe::ring_keys::Listed>> {
    let mut listed = Vec::new();
    each_process(|entry| {
        let name = &entry.szExeFile;
        let end = name.iter().position(|&unit| unit == 0);
        listed.push(crate::composer_probe::ring_keys::Listed {
            pid: entry.th32ProcessID,
            parent: entry.th32ParentProcessID,
            program: String::from_utf16_lossy(&name[..end.unwrap_or(name.len())]),
            started: None,
        });
        false
    })?;
    for process in &mut listed {
        process.started = creation_time(process.pid);
    }
    Some(listed)
}

/// PRD #2828: every process of one snapshot with its parent, or `None` when no
/// snapshot can be taken. The parent is 0 for a process whose recorded parent
/// is gone or merely has its number, as in [`parent_pid_of`], or cannot be
/// queried.
pub fn process_parents() -> Option<Vec<(i32, i32)>> {
    let mut recorded = Vec::new();
    each_process(|entry| {
        recorded.push((entry.th32ProcessID, entry.th32ParentProcessID));
        false
    })?;
    let started: std::collections::HashMap<u32, u64> = recorded
        .iter()
        .filter_map(|&(pid, _)| Some((pid, creation_time(pid)?)))
        .collect();
    Some(
        recorded
            .into_iter()
            .filter_map(|(pid, parent)| {
                let is_parent = matches!(
                    (started.get(&parent), started.get(&pid)),
                    (Some(parent), Some(child)) if parent <= child
                );
                let parent = if is_parent { parent } else { 0 };
                Some((i32::try_from(pid).ok()?, i32::try_from(parent).ok()?))
            })
            .collect(),
    )
}

/// PRD #2828: why process `pid`, which a pipe named as the deck's daemon, is
/// not one this user's deck runs, or `None` when it is.
///
/// A pipe proves which user made it and nothing about the program, and an
/// elevated `daemon stop --force` ends with administrator rights whatever it
/// names. A process that cannot be looked at is refused too. The caller holds
/// a [`PinnedProcess`] when it goes on to end the process.
pub fn not_a_deck(pid: u32) -> Option<String> {
    let Some(program) = executable_of(pid) else {
        return Some(format!(
            "Windows does not say which program process {pid} runs"
        ));
    };
    let shown = program.display();
    let own = crate::platform::paths::current_user_sid();
    match (user_of(pid), own) {
        (Ok(user), Ok(own)) if user == own => {}
        (Ok(_), Ok(_)) => {
            return Some(format!("process {pid}, {shown}, belongs to another user"));
        }
        (Err(error), _) | (_, Err(error)) => {
            return Some(format!(
                "Windows does not say who runs process {pid}, {shown} ({error})"
            ));
        }
    }
    let this_program = std::env::current_exe().ok();
    (!is_the_decks_program(&program, this_program.as_deref()))
        .then(|| format!("process {pid} runs {shown}"))
}

/// Whether `program` is a deck's, by its file name: an installed one, a
/// downloaded one (`dot-agent-deck-windows-amd64.exe`), one that an upgrade set
/// aside under its running daemon (`dot-agent-deck.old-<id>.exe`), or whatever
/// `this_program` is called.
fn is_the_decks_program(program: &std::path::Path, this_program: Option<&std::path::Path>) -> bool {
    let name = |path: &std::path::Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
    };
    let Some(called) = name(program) else {
        return false;
    };
    called.starts_with(crate::platform::paths::DEFAULT_BINARY_NAME)
        || this_program.and_then(name) == Some(called)
}

/// The SID of the user process `pid` runs as.
fn user_of(pid: u32) -> std::io::Result<String> {
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let process = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)?
        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))?;
    let mut token = std::ptr::null_mut();
    // SAFETY: `process` is open with the right the call needs, and `token` is a
    // stack value the call writes.
    if unsafe { OpenProcessToken(process.0, TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let token = OwnedHandle(token);
    crate::platform::paths::user_sid_in_token(token.0)
}

/// The running processes `pid` started, each with when it started, or `None`
/// when no snapshot can be taken. One that merely carries the number of an
/// earlier process `pid` as its parent's is left out, as in
/// [`parent_pid_of`].
pub fn children_of(pid: u32) -> Option<Vec<(u32, u64)>> {
    started_by(pid, named_as_children_of(pid)?)
}

/// The processes whose recorded parent is number `pid`.
fn named_as_children_of(pid: u32) -> Option<Vec<u32>> {
    let mut named = Vec::new();
    each_process(|entry| {
        if entry.th32ParentProcessID == pid && entry.th32ProcessID != pid {
            named.push(entry.th32ProcessID);
        }
        false
    })?;
    Some(named)
}

/// Those of `listed` that `pid` started. One can end after it was listed and
/// another program get its number, whose start is then read here, so it is
/// asked again whose children they are.
fn started_by(pid: u32, listed: Vec<u32>) -> Option<Vec<(u32, u64)>> {
    let started = creation_time(pid)?;
    let mut children: Vec<_> = listed
        .into_iter()
        .filter_map(|child| Some((child, creation_time(child)?)))
        .filter(|(_, at)| *at >= started)
        .collect();
    if !children.is_empty() {
        let still = named_as_children_of(pid)?;
        children.retain(|(child, _)| still.contains(child));
    }
    Some(children)
}

/// PRD #1666 hardening M2 (PR #1735 review): the parent of process `pid`,
/// from a Toolhelp process snapshot. `None` when the snapshot cannot be taken
/// or does not list `pid` (it is not running).
///
/// Windows keeps a process's recorded parent pid after that parent exits, and
/// reuses pids, so the recorded pid can name an unrelated process started
/// later. A recorded parent that exited, held open by somebody or not, that
/// cannot be opened (this user may not query it), or that started after `pid` did (its pid was reused), is
/// answered as `Some(0)`: the walk in [`super::descends_from_with`] then ends
/// as "not a descendant", as an orphan reparented to init does on Linux.
/// [`placement_parent_of`] answers `None` there instead.
pub fn parent_pid_of(pid: u32) -> Option<u32> {
    followable_parent(pid).map(|parent| parent.unwrap_or(0))
}

/// R2-fix4 (U2): [`parent_pid_of`] for a walk that must not read "cannot
/// follow" as "outside": `None` where that answers `Some(0)` for a recorded
/// parent that exited, cannot be opened or started after `pid` did, so the walk ends
/// [`super::Ancestry::Unreadable`]. A recorded parent of 0 stays `Some(0)`.
pub fn placement_parent_of(pid: u32) -> Option<u32> {
    followable_parent(pid).flatten()
}

/// [`parent_pid_of`] for a walk that looks for one process above `pid`, such as
/// a pane's: a recorded parent that exited and is still held open is answered
/// too. The deck holds a pane's process that way, so what it left behind is
/// still found below it. The snapshot does not list such a parent, so the walk
/// ends there; whether [`ended_and_held`] says it ended or vanished.
pub fn parent_even_ended_of(pid: u32) -> Option<u32> {
    named_parent(pid).map(|parent| parent.unwrap_or(0))
}

/// Whether process `pid` exited and somebody still holds it open, as
/// PowerShell does for what `Start-Process -PassThru` started. Its number is
/// no other process's until they let go.
pub fn ended_and_held(pid: u32) -> bool {
    process_has_ended(pid) && !process_is_gone(pid)
}

/// `pid`'s recorded parent, `Some(None)` when the walk cannot follow it (it
/// exited, cannot be opened, or started after `pid` did), and `None` when the
/// snapshot does not list `pid`.
fn followable_parent(pid: u32) -> Option<Option<u32>> {
    named_parent(pid).map(|parent| parent.filter(|p| *p == 0 || !process_has_ended(*p)))
}

/// [`followable_parent`], a parent that exited and is still held open
/// included.
fn named_parent(pid: u32) -> Option<Option<u32>> {
    let recorded = recorded_parent(pid)?;
    if recorded == 0 {
        return Some(Some(0));
    }
    match (creation_time(pid), creation_time(recorded)) {
        (_, None) => Some(None),
        (Some(child_started), Some(parent_started)) if parent_started > child_started => Some(None),
        _ => Some(Some(recorded)),
    }
}

/// End this process, quietly, once its parent is gone, or any of the first
/// `generations` processes above it. Windows tells nobody that a parent ended,
/// and may give its number to another process, so each is held open from now
/// and waited on. One that is already gone is not waited for, nor is what was
/// above it.
pub fn exit_with_ancestors(generations: usize) {
    use windows_sys::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        INFINITE, PROCESS_SYNCHRONIZE, WaitForMultipleObjects,
    };
    let mut held = Vec::new();
    let mut pid = std::process::id();
    for _ in 0..generations {
        let Some(parent) = parent_pid_of(pid).filter(|parent| *parent != 0) else {
            break;
        };
        let access = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let Ok(Some(handle)) = open_process(parent, access) else {
            break;
        };
        // Asked again with the handle held, so it is the parent's and not
        // that of a process that got its number meanwhile.
        if parent_pid_of(pid) != Some(parent) {
            break;
        }
        held.push(AncestorHandle(handle));
        pid = parent;
    }
    if held.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let held = held;
        let handles: Vec<HANDLE> = held.iter().map(|ancestor| ancestor.0.0).collect();
        // SAFETY: `handles` are open process handles, each opened with the
        // right to wait on it, and `held` keeps them open meanwhile.
        let ended =
            unsafe { WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, INFINITE) };
        if ended != WAIT_FAILED && ended - WAIT_OBJECT_0 < handles.len() as u32 {
            std::process::exit(0);
        }
    });
}

/// A process handle [`exit_with_ancestors`] waits on in another thread.
struct AncestorHandle(OwnedHandle);

// SAFETY: as for [`PinnedProcess`]: a process handle has no thread of its own,
// and this one is closed exactly once.
unsafe impl Send for AncestorHandle {}

/// `pid`'s parent as a Toolhelp snapshot records it, or `None` when the
/// snapshot cannot be taken or does not list `pid`.
fn recorded_parent(pid: u32) -> Option<u32> {
    let mut found = None;
    each_process(|entry| {
        if entry.th32ProcessID == pid {
            found = Some(entry.th32ParentProcessID);
        }
        found.is_some()
    })?;
    found
}

/// Show `look` every process of a snapshot until it answers `true`, or answer
/// `None` when no snapshot can be taken.
fn each_process(
    mut look: impl FnMut(&windows_sys::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W) -> bool,
) -> Option<()> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: a snapshot of every process; no pointer is passed in, and the
    // handle is closed below on every path.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let snapshot = OwnedHandle(snapshot);
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: `snapshot` is a valid snapshot handle and `entry` a stack value
    // whose `dwSize` is set as both calls require; they write only into it.
    let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
    while more && !look(&entry) {
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
    }
    Some(())
}

/// PR #1735 third review (F2): when process `pid` started, in `FILETIME`
/// units, or `None` when it cannot be opened — see the Unix variant.
pub fn process_start_of(pid: u32) -> Option<u64> {
    creation_time(pid)
}

/// When process `pid` started, in `FILETIME` units, or `None` when it cannot
/// be opened (it is gone, or this user may not query it).
fn creation_time(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    if pid == 0 {
        return None;
    }
    // SAFETY: `OpenProcess` takes no pointer; a null handle is checked below.
    let handle: HANDLE = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut times = [FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    }; 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: `handle` was opened with query rights above and the four
    // pointers name distinct stack values the call writes into.
    let ok = unsafe { GetProcessTimes(handle, created, exited, kernel, user) } != 0;
    // SAFETY: `handle` is a handle this function opened and closes once.
    unsafe { CloseHandle(handle) };
    ok.then(|| (u64::from(times[0].dwHighDateTime) << 32) | u64::from(times[0].dwLowDateTime))
}

/// The Job Object `dot-agent-deck wrap` puts itself in before it starts the
/// agent (PRD #164 item 6), so the agent, and what it starts without asking to
/// break away, does not outlive the wrapper: the job kills what is left in it
/// once its last handle closes, which happens when the wrapper exits by any
/// route, `TerminateProcess` included. Nobody else holds a handle to it.
///
/// The wrapper joins it itself, so the agent is born in it (job membership is
/// inherited at `CreateProcess`), which leaves none of the post-spawn window
/// [`AgentProcessGroup::adopt`] has. Inside a deck pane the job nests in the
/// pane's own (Windows 8 and later), so the pane's teardown still reaches
/// everything in it.
///
/// It sets `JOB_OBJECT_LIMIT_BREAKAWAY_OK` beside the kill-on-close limit, so a
/// daemon the agent starts can leave it the way it leaves a Unix wrapper's
/// process group ([`crate::platform::detach`] asks for the breakaway). That
/// takes it out of this job alone: in a deck pane the pane's own job is around
/// it and lets nothing out ([`AgentProcessGroup`]).
pub struct WrapJob(OwnedHandle);

impl WrapJob {
    /// Let what is left in the job run on when this process ends.
    pub fn let_go(self) {
        use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;

        if let Err(error) = set_limits(&self.0, JOB_OBJECT_LIMIT_BREAKAWAY_OK) {
            tracing::warn!(%error, "what the agent left running ends with it");
        }
    }
}

// SAFETY: as for `AgentProcessGroup`: a job handle has no thread affinity, and
// this one is owned by the struct alone and closed once, on drop.
unsafe impl Send for WrapJob {}
unsafe impl Sync for WrapJob {}

/// Have the processes in `job` end when its last handle closes, with `more`
/// limits (`JOB_OBJECT_LIMIT_*`) beside that one.
fn end_with_last_handle(job: &OwnedHandle, more: u32) -> std::io::Result<()> {
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

    set_limits(job, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | more)
}

/// Give `job` the limits `flags` (`JOB_OBJECT_LIMIT_*`) and no other.
fn set_limits(job: &OwnedHandle, flags: u32) -> std::io::Result<()> {
    use windows_sys::Win32::System::JobObjects::{
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    // SAFETY: a plain-old-data struct of integers and nested structs of
    // integers, for which all zeroes is a valid value.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
    limits.BasicLimitInformation.LimitFlags = flags;
    // SAFETY: `job.0` is a live job handle; the struct and its true size are
    // passed together, and the call copies it.
    let set = unsafe {
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    };
    if set == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Create the [`WrapJob`] and put the calling process in it.
pub fn join_wrap_job() -> std::io::Result<WrapJob> {
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    // SAFETY: NULL attributes and name: an anonymous job with the default
    // security descriptor, reachable only through this handle. A null return is
    // failure, checked below.
    let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
    if job.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let job = OwnedHandle(job);
    end_with_last_handle(&job, JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that needs no
    // closing; `job.0` is live. The call records membership in the kernel and
    // keeps neither handle.
    if unsafe { AssignProcessToJobObject(job.0, GetCurrentProcess()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(WrapJob(job))
}

/// The orphan watchdog has no Windows analogue (`getppid`/pid-1-reparent is
/// POSIX) and is test-only / OFF in production. Returns a sentinel so
/// `should_exit_orphaned` never triggers.
pub fn current_ppid() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    // These run on the `windows-latest` CI job (`cargo nextest run`), which is
    // where they earn their keep: they exercise the real Win32 calls against
    // real processes, which a Linux `cargo check --target` cannot reach. The
    // pure-data pid guard they lean on is tested on every platform in
    // `super::super::tests`.

    /// A long-running helper: `cmd.exe` running `ping`, i.e. a child *and* a
    /// grandchild. Arguments are passed individually rather than as one quoted
    /// string (with `/C`, `cmd` keeps the quotes when the string contains
    /// redirection characters, and would then look for a program with that whole
    /// name), and stdio is discarded so the wait is not output-dependent.
    fn spawn_helper_tree() -> std::process::Child {
        std::process::Command::new("cmd")
            .args(["/C", "ping", "-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the helper process tree")
    }

    /// PRD #2828: a process that ended while somebody holds it open keeps its
    /// number, and has ended all the same.
    #[test]
    fn a_process_held_open_after_it_ended_has_ended() {
        let mut child = spawn_helper_tree();
        assert!(!process_has_ended(child.id()), "it runs");
        let held = open_process(child.id(), PROCESS_QUERY_LIMITED_INFORMATION)
            .expect("open it")
            .expect("it runs");
        let _ = child.kill();
        let _ = child.wait();
        assert!(!process_is_gone(child.id()), "the handle keeps its number");
        assert!(process_has_ended(child.id()));
        drop(held);
    }

    /// PRD #2828: 259 is an exit code like any other, though Windows also
    /// answers it for a process that runs.
    #[test]
    fn a_process_that_ended_with_code_259_has_ended() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit", "259"])
            .spawn()
            .expect("spawn it");
        assert_eq!(child.wait().expect("it ends").code(), Some(259));
        // `child` holds it open.
        assert!(!process_is_gone(child.id()));
        assert!(process_has_ended(child.id()));
        assert!(ended_and_held(child.id()));
    }

    /// PRD #2828: a listed child can end and another program get its number
    /// before the number is looked up. That program is nobody's child here,
    /// though it started after the parent did.
    #[test]
    fn a_program_with_the_number_of_a_child_that_ended_is_not_a_child() {
        let mut parent = spawn_helper_tree();
        let mut other = spawn_helper_tree();
        let started = creation_time(other.id()).expect("it runs");
        let of_parent = started_by(parent.id(), vec![other.id()]);
        let of_this = started_by(std::process::id(), vec![other.id()]);
        for child in [&mut parent, &mut other] {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(of_parent, Some(Vec::new()), "another process started it");
        assert_eq!(of_this, Some(vec![(other.id(), started)]), "this one did");
    }

    /// PRD #2828: `daemon stop --force` ends a deck and nothing else, whatever
    /// process the pipe names.
    #[test]
    fn only_a_deck_of_this_user_is_taken_for_one() {
        assert_eq!(not_a_deck(std::process::id()), None, "this program");
        let mut child = spawn_helper_tree();
        let found = not_a_deck(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let found = found.expect("cmd.exe is no deck");
        assert!(found.to_lowercase().contains("cmd.exe"), "{found}");
        // The kernel's own process, which an ordinary user cannot open.
        assert!(not_a_deck(4).is_some());

        for deck in [
            r"C:\bin\dot-agent-deck.exe",
            r"C:\bin\Dot-Agent-Deck-windows-amd64.exe",
            r"C:\bin\dot-agent-deck.old-12ab.exe",
            r"C:\bin\renamed.exe",
        ] {
            let this_program = std::path::Path::new(r"D:\Renamed.exe");
            assert!(
                is_the_decks_program(deck.as_ref(), Some(this_program)),
                "{deck}"
            );
        }
        assert!(!is_the_decks_program(
            r"C:\dot-agent-deck\other.exe".as_ref(),
            None
        ));
    }

    /// PR #1735 review: the inbox's process-tree check reads real ancestry
    /// here — a child descends from this test process, and this process does
    /// not descend from its child.
    #[test]
    fn parent_lookup_tells_a_child_from_an_unrelated_process() {
        let mut child = spawn_helper_tree();
        let pid = child.id();
        let me = std::process::id();
        let read = (
            parent_pid_of(pid),
            super::super::descends_from(pid, me),
            super::super::descends_from(me, pid),
        );
        let _ = force_kill_pid(pid);
        let _ = child.wait();
        assert_eq!(read, (Some(me), Some(true), Some(false)));
    }

    /// PRD #2828: a program whose launcher exited while somebody still holds
    /// the launcher open is a person's, as it is once the handle is let go. It
    /// is an agent's when that launcher was a pane's process, which the deck
    /// holds open after it ends, or when the launcher runs in a pane. A caller
    /// that has itself exited is nobody's.
    #[test]
    fn what_a_launcher_that_exited_but_is_held_open_left_is_a_persons_unless_it_was_a_pane() {
        use crate::request_origin::{Origin, PLATFORM, PaneProcesses, classify_with};
        // `Child` holds the launcher open until it is dropped.
        let mut launcher = std::process::Command::new("cmd")
            .args(["/C", "start", "/B", "ping", "-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the launcher");
        launcher.wait().expect("the launcher exits");
        let left = named_as_children_of(launcher.id())
            .expect("a process list")
            .into_iter()
            .find(|pid| {
                command_line_of(*pid)
                    .is_some_and(|args| args.iter().any(|arg| arg.contains("127.0.0.1")))
            })
            .expect("what it started runs on");
        let held = !process_is_gone(launcher.id());
        let parent = parent_pid_of(left);
        let placed = placement_parent_of(left);
        let mut running = spawn_helper_tree();
        let elsewhere = PaneProcesses::running([running.id()]);
        let of_a_person = classify_with(Some(left), &elsewhere, &PLATFORM);
        let of_a_pane = classify_with(
            Some(left),
            &PaneProcesses::running([launcher.id()]),
            &PLATFORM,
        );
        let below_it =
            [launcher.id(), running.id()].map(|root| super::super::descends_from(left, root));
        let ended = classify_with(Some(launcher.id()), &elsewhere, &PLATFORM);
        let _ = force_kill_pid(left);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let child = loop {
            let found = named_as_children_of(running.id())
                .unwrap_or_default()
                .into_iter()
                .find(|pid| {
                    command_line_of(*pid)
                        .is_some_and(|args| args.iter().any(|arg| arg.contains("127.0.0.1")))
                });
            if found.is_some() || std::time::Instant::now() > deadline {
                break found;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let below = child.map(|child| {
            classify_with(
                Some(child),
                &PaneProcesses::running([running.id()]),
                &PLATFORM,
            )
        });
        if let Some(child) = child {
            let _ = force_kill_pid(child);
        }
        let _ = running.kill();
        let _ = running.wait();

        assert!(held, "the exited launcher is still held open");
        assert_eq!(parent, Some(0), "an exited parent is not one that runs");
        assert_eq!(placed, None, "nor taken for a place outside");
        assert_eq!(of_a_person, Origin::Person);
        assert_eq!(of_a_pane, Origin::Pane, "the pane's own process ended");
        assert_eq!(below_it, [Some(true), Some(false)]);
        assert_eq!(ended, Origin::Unknown, "a caller that has exited");
        assert_eq!(below, Some(Origin::Pane), "a live agent's child");
    }

    /// PRD #2828: the arguments read from outside are the ones a program was
    /// started with, quotes and blanks included, and a whole process list gives
    /// each process the parent [`parent_pid_of`] gives it. A process that runs
    /// is not gone, and neither is one of the system's that may not be opened.
    #[test]
    fn another_processs_arguments_and_parent_are_read_from_outside() {
        let mut child = spawn_helper_tree();
        let pid = child.id();
        let me = std::process::id();
        let arguments = command_line_of(pid);
        let listed = process_parents().expect("a snapshot");
        let gone = [pid, me, 4].map(process_is_gone);
        let _ = force_kill_pid(pid);
        let _ = child.wait();
        assert_eq!(
            arguments.expect("the child's arguments"),
            ["cmd", "/C", "ping", "-n", "30", "127.0.0.1"]
        );
        assert!(listed.contains(&(pid as i32, me as i32)), "{listed:?}");
        assert_eq!(gone, [false; 3]);
        assert!(process_is_gone(i32::MAX as u32));
        assert_eq!(command_line_of(i32::MAX as u32), None);

        let line: Vec<u16> = r#""C:\Program Files\opencode.exe" serve --stdio "a b" "" "\"q\"""#
            .encode_utf16()
            .collect();
        assert_eq!(
            split_command_line(&line).expect("a command line"),
            [
                r"C:\Program Files\opencode.exe",
                "serve",
                "--stdio",
                "a b",
                "",
                "\"q\""
            ]
        );
    }

    /// The escalation state machine's platform input: a live process reads as
    /// `Delivered` (so the caller polls and escalates) and a process that has
    /// exited reads as `AlreadyGone` (so the caller short-circuits to `Stopped`).
    ///
    /// The second assertion covers the arm a naive "`OpenProcess` succeeded ⇒
    /// alive" implementation gets wrong: `child` is still in scope, so its open
    /// handle keeps the *process object* — and its pid — alive after the process
    /// itself is gone. Only the exit code distinguishes the two, and keeping the
    /// handle is also what makes the assertion deterministic (no pid can be
    /// recycled underneath it).
    #[test]
    fn terminate_pid_reads_live_as_delivered_and_exited_as_already_gone() {
        let mut child = spawn_helper_tree();
        let pid = child.id();

        assert_eq!(terminate_pid(pid).unwrap(), TerminateSignal::Delivered);

        // Take it down through the very call `daemon stop --force` escalates to.
        force_kill_pid(pid).expect("TerminateProcess on a live child");
        let status = child.wait().expect("wait for the terminated helper");
        assert_eq!(
            status.code(),
            Some(super::super::REQUESTED_STOP_EXIT),
            "`daemon supervise` reads this code as a stop somebody asked for"
        );

        assert_eq!(terminate_pid(pid).unwrap(), TerminateSignal::AlreadyGone);
    }

    /// The other `AlreadyGone` arm: `OpenProcess` answering
    /// `ERROR_INVALID_PARAMETER` for a pid nothing holds — the `ESRCH` analogue —
    /// must not surface as an error. `u32::MAX` is a safe stand-in: Windows hands
    /// out PIDs as small multiples of four, so nothing can be holding it.
    #[test]
    fn terminate_pid_reads_a_nonexistent_pid_as_already_gone() {
        assert_eq!(
            terminate_pid(u32::MAX).unwrap(),
            TerminateSignal::AlreadyGone
        );
    }

    /// pid 0 must never reach `OpenProcess` (it names the System Idle Process) —
    /// the guard turns it into `InvalidInput` on every by-PID entry point.
    #[test]
    fn by_pid_helpers_refuse_pid_zero() {
        assert_eq!(
            terminate_pid(0).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            force_kill_pid(0).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
        assert_eq!(
            pin_process(0).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }

    /// PRD #163 review (Greptile P1) — the property that makes `daemon stop`'s
    /// by-pid escalation safe: a held [`PinnedProcess`] keeps the *process object*
    /// (and therefore the pid) reserved after the process itself has exited **and**
    /// after every other handle to it is closed. That is the whole window the old
    /// code left open — it waits for the daemon to die, then names its pid.
    ///
    /// The helper's own `Child` handle is dropped before the assertion on purpose:
    /// with it alive the pid would stay resolvable regardless, and the test would
    /// pass without the pin doing anything.
    #[test]
    fn a_pin_reserves_the_pid_after_the_process_exits() {
        let mut child = spawn_helper_tree();
        let pid = child.id();

        let pin = pin_process(pid)
            .expect("pin a live process")
            .expect("a live process must be pinnable");

        force_kill_pid(pid).expect("TerminateProcess on the live helper");
        child.wait().expect("wait for the terminated helper");
        drop(child);

        assert!(
            open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION)
                .expect("opening a pinned pid must not error")
                .is_some(),
            "the pin must keep the pid resolvable, so nothing else can be handed it"
        );
        assert_eq!(
            terminate_pid(pid).unwrap(),
            TerminateSignal::AlreadyGone,
            "and the pinned object must still report the real exit, not STILL_ACTIVE"
        );

        drop(pin);
    }

    /// A pid nothing holds cannot be pinned, and that is `Ok(None)` — the `ESRCH`
    /// analogue — never an error. `daemon stop` reads it as "already gone" and
    /// declines to escalate, which is the safe answer.
    #[test]
    fn pinning_a_nonexistent_pid_reports_already_gone() {
        assert!(pin_process(u32::MAX).unwrap().is_none());
    }

    /// A pid that cannot be adopted degrades to "no job" instead of panicking or
    /// failing the spawn — the property that keeps a Windows job quirk from
    /// breaking an otherwise-healthy agent spawn.
    #[test]
    fn adopt_degrades_to_no_job_for_an_unusable_pid() {
        assert!(AgentProcessGroup::adopt(None).job.is_none());
        assert!(AgentProcessGroup::adopt(Some(0)).job.is_none());
    }

    /// The real thing, and the reason a Job Object replaced the single-process
    /// kill: adopting the child puts *it and its descendants* (here `cmd.exe` plus
    /// the `ping.exe` it spawns — exactly what `killpg` reaches on Unix and
    /// `TerminateProcess` on the direct child does not) into one job, and one
    /// `TerminateJobObject` tears the whole tree down.
    #[test]
    fn adopted_child_and_its_descendants_are_reaped_by_the_job() {
        let mut child = spawn_helper_tree();
        let pid = child.id();

        let group = AgentProcessGroup::adopt(Some(pid));
        assert!(
            group.job.is_some(),
            "a freshly spawned child must be adoptable into a job object"
        );

        assert!(group.terminate_tree("test"));
        // The child (and with it the grandchild in the same job) is gone; the
        // still-open handle in `child` keeps the assertion pid-stable.
        child.wait().expect("wait for the reaped helper");
        assert_eq!(terminate_pid(pid).unwrap(), TerminateSignal::AlreadyGone);
    }

    /// PRD #2828: the job's only handle is the one the group holds, and no
    /// program the daemon starts inherits it, so closing it, which the daemon's
    /// own end does too, ends every process in the job.
    #[test]
    fn dropping_an_agents_group_ends_its_whole_tree() {
        use windows_sys::Win32::Foundation::{GetHandleInformation, HANDLE_FLAG_INHERIT};

        let mut child = spawn_helper_tree();
        let group = AgentProcessGroup::adopt(Some(child.id()));
        let job = group.job.as_ref().expect("the child joins a job");
        let mut flags = 0;
        // SAFETY: the job handle is live and `flags` is a valid out-pointer.
        assert_ne!(unsafe { GetHandleInformation(job.0, &mut flags) }, 0);
        assert_eq!(flags & HANDLE_FLAG_INHERIT, 0, "the handle is inheritable");

        assert!(child.try_wait().unwrap().is_none(), "precondition: it runs");
        drop(group);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut ended = false;
        while !ended && std::time::Instant::now() < deadline {
            ended = child.try_wait().unwrap().is_some();
            std::thread::sleep(Duration::from_millis(50));
        }
        if !ended {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert!(ended, "the tree outlived the last handle to its job");
    }

    /// Assign an **additional** live process to `group`'s job. Test-only, and the
    /// point of it: it reproduces — deterministically, with a pid we know — the
    /// state a real agent reaches by inheritance, where the job holds the direct
    /// child *and* the tool processes it spawned. Building that with a genuine
    /// grandchild (`cmd /C start /B …`) would leave us without the survivor's pid
    /// to assert on, and job membership, not parentage, is what teardown acts on.
    fn assign_extra_process_to_job(group: &AgentProcessGroup, pid: u32) -> bool {
        let job = group.job.as_ref().expect("the group must own a job");
        // SAFETY: no pointer arguments; `binherithandle: 0`; the pid names a live
        // process the caller still holds a `std::process::Child` handle for, so it
        // cannot have been recycled. A null return is failure, checked below.
        let handle = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid) };
        if handle.is_null() {
            return false;
        }
        let handle = OwnedHandle(handle);
        // SAFETY: both handles are live and owned here (the job by `group`, the
        // process by `handle`); the call only records membership in the kernel and
        // retains neither handle.
        unsafe { AssignProcessToJobObject(job.0, handle.0) != 0 }
    }

    /// PRD #163 review — the descendant leak this fix closes: when the agent's
    /// **direct child exits inside the grace window** but processes it
    /// spawned are still running, teardown must still `TerminateJobObject`. The job
    /// handle, not the direct child's exit, decides when the tree is gone.
    ///
    /// Before the fix, phase 2's `try_wait` returning `Some` short-circuited the
    /// whole backstop, so the survivor below lived on with nothing left to reap it
    /// — the common shape on Windows, where a launcher/`cmd` wrapper exits the
    /// moment it has started the real tool.
    ///
    /// The survivor is a 30-second `ping`, so the 10-second bounded wait is a real
    /// assertion: it can only exit that early because the job terminated it.
    #[test]
    fn teardown_reaps_the_job_when_the_direct_child_exits_during_grace() {
        // Stands in for a tool process the agent spawned and left behind. A bare
        // `ping` rather than [`spawn_helper_tree`]'s `cmd`-wrapped one: only the pid
        // we hand to the job below is guaranteed to be terminated, so a single
        // process leaves nothing running past the test either way.
        let mut survivor = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the stand-in descendant");
        let survivor_pid = survivor.id();

        // The direct child: exits immediately, like a launcher that has handed off.
        let doomed = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn the short-lived direct child");

        let group = AgentProcessGroup::adopt(Some(doomed.id()));
        assert!(
            group.job.is_some(),
            "a freshly spawned child must be adoptable into a job object"
        );
        assert!(
            assign_extra_process_to_job(&group, survivor_pid),
            "the stand-in descendant must join the agent's job"
        );

        let mut child: Box<dyn portable_pty::Child + Send + Sync> =
            Box::new(crate::platform::proc::test_child::StdChild(doomed));
        terminate_child_with_grace_and_wait(
            &mut child,
            Duration::from_secs(3),
            &group,
            Duration::from_secs(1),
        );

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut reaped = false;
        while std::time::Instant::now() < deadline {
            if survivor
                .try_wait()
                .expect("try_wait on the stand-in descendant")
                .is_some()
            {
                reaped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !reaped {
            // Don't leave a 30s `ping` behind when the assertion below fails.
            let _ = survivor.kill();
        }
        // Unconditional: reaps the handle either way (a no-op returning the cached
        // status when the poll above already saw the exit).
        let _ = survivor.wait();
        assert!(
            reaped,
            "TerminateJobObject must still run when the direct child exits during the grace \
             window, otherwise every descendant it spawned leaks"
        );
    }

    /// Ending a child must not end the one who ends it. Each case runs in a
    /// process with a console of its own, which a key sent for "child" ended when
    /// the deck still sent one (see the module docs).
    #[test]
    fn ending_an_agent_never_ends_the_sender() {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        const CASE: &str = "DOT_AGENT_DECK_TEST_END_AN_AGENT";
        const THIS: &str = "platform::proc::windows::tests::ending_an_agent_never_ends_the_sender";
        if let Ok(case) = std::env::var(CASE) {
            return end_an_agent(&case);
        }
        let sender_lives = |case: &str| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", THIS])
                .env(CASE, case)
                .envs(crate::test_isolation::unreachable_endpoints())
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let cases = ["pane", "child", "ending", "ended"];
        let seen = cases.map(|case| (case, sender_lives(case)));
        assert_eq!(seen, cases.map(|case| (case, true)));
    }

    /// One case of the test above.
    fn end_an_agent(case: &str) {
        let pane = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        let mut child: Box<dyn portable_pty::Child + Send + Sync> = if case.ends_with("pane") {
            let mut command = portable_pty::CommandBuilder::new("ping.exe");
            command.args(["-n", "31", "127.0.0.1"]);
            pane.slave.spawn_command(command).unwrap()
        } else {
            let mut child = if case.ends_with("child") {
                spawn_helper_tree()
            } else {
                std::process::Command::new("cmd")
                    .args(["/C", "exit", "0"])
                    .spawn()
                    .unwrap()
            };
            if case.ends_with("ended") {
                child.wait().unwrap();
            }
            Box::new(crate::platform::proc::test_child::StdChild(child))
        };
        let group = AgentProcessGroup::adopt(child.process_id());
        send_sigterm_to_child_group(&mut child, "test");
        terminate_child_with_grace_and_wait(
            &mut child,
            Duration::from_millis(500),
            &group,
            Duration::from_secs(5),
        );
        // The key arrives on a thread of its own.
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// A launcher for the probes' tests that leaves a child holding its output, as
/// an npm `.cmd` whose Node outlives it does (PRD #164).
#[cfg(test)]
pub(crate) mod lingering_launcher {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    /// Longer than the launcher needs to start its child, and far shorter than
    /// that child runs.
    pub(crate) const BOUND: Duration = Duration::from_secs(6);

    pub(crate) struct LingeringLauncher {
        dir: tempfile::TempDir,
        pub(crate) program: PathBuf,
    }

    impl LingeringLauncher {
        /// `<name>.cmd`, which starts a 120-second `ping` on its own stdout and
        /// then exits at once, or keeps running when `stays`. The second it
        /// waits first is for the probe to adopt it: a child started before
        /// that is in no job ([`super::AgentProcessGroup::adopt`]).
        ///
        /// The child's stderr is a file, so whether the file can be opened
        /// with no sharing says whether the child is gone.
        pub(crate) fn new(name: &str, stays: bool) -> Self {
            let dir = crate::test_temp::tempdir().unwrap();
            let program = dir.path().join(format!("{name}.cmd"));
            let ping = r"%SystemRoot%\System32\PING.EXE";
            let last = if stays {
                format!("{ping} -n 120 127.0.0.1 >nul")
            } else {
                "exit /b 0".to_string()
            };
            std::fs::write(
                &program,
                format!(
                    "@echo off\r\n\
                     {ping} -n 2 127.0.0.1 >nul\r\n\
                     start \"\" /B {ping} -n 120 127.0.0.1 2>\"%~dp0held\"\r\n\
                     {last}\r\n"
                ),
            )
            .unwrap();
            Self { dir, program }
        }

        pub(crate) fn dir(&self) -> &Path {
            self.dir.path()
        }

        /// Whether the child is running: its stderr file exists and is open.
        fn child_runs(&self) -> bool {
            let held = self.dir.path().join("held");
            held.exists()
                && std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(held)
                    .is_err()
        }

        /// Assert that the child was started and is gone, or goes shortly.
        pub(crate) fn assert_child_stopped(&self) {
            assert!(
                self.dir.path().join("held").exists(),
                "the launcher never started its child, so this proves nothing"
            );
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.child_runs() {
                assert!(
                    Instant::now() < deadline,
                    "the child the launcher started is still running"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Scenario: the launcher itself, run with no probe around it, exits while
    /// its child runs on, and a released [`super::ProbeJob`] leaves that child
    /// alone while a dropped one stops it. The probes' tests rest on this.
    #[test]
    fn the_launcher_exits_and_only_a_dropped_probe_job_stops_its_child() {
        let launcher = LingeringLauncher::new("tool", false);
        let mut child = std::process::Command::new(&launcher.program)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let released = super::ProbeJob::adopt(&child, "test");
        let dropped = super::ProbeJob::adopt(&child, "test");
        assert!(child.wait().unwrap().success());
        assert!(launcher.child_runs(), "the child outlives the launcher");
        released.release();
        assert!(launcher.child_runs(), "a released job is left running");
        drop(dropped);
        launcher.assert_child_stopped();
    }
}
