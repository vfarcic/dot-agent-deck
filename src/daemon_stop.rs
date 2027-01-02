//! PRD #103 Phase 3 — `dot-agent-deck daemon stop` / `daemon restart`.
//!
//! Documented, non-`kill -9` way to recycle the local daemon. Three
//! load-bearing properties:
//!
//! An unforced stop of a daemon that advertises the guarded wire `StopDaemon`
//! uses that instead (PRD #1790 review F3, [`stop_over_local_wire`]); what
//! follows is the pid path, for `--force` and for an older daemon.
//!
//! 1. **PID discovery via `peer_pid()`** ([`crate::platform::peercred::peer_pid`])
//!    — `SO_PEERCRED` / `LOCAL_PEERPID` on the connected attach socket.
//!    No protocol surface required, so this works against *any* daemon
//!    version including the v0.24.x daemon that motivated this PRD. It is also
//!    why this whole module takes a
//!    [`LocalEndpoint`](crate::daemon_client::LocalEndpoint) and not a path
//!    (PRD #741 M2): a peer credential names a process on *this* machine, so
//!    over a forwarded socket it would name the tunnel rather than the daemon.
//! 2. **Agent-liveness check via existing `ListAgents`** — predates
//!    every change in this PRD, so a stale daemon answers normally.
//!    Refuse without `--force` when an alive agent would not come back
//!    with its conversation (data-loss guard, PRD #1790 decision D5). Issue #770 added a SECOND guard on the same reply: refuse
//!    when the daemon holds live orchestration ROLE registrations, which
//!    are in-memory-only state a stop destroys for good. Both ride
//!    `ListAgents`, so an older daemon that cannot report roles still
//!    answers the agent half exactly as before.
//! 3. **Graceful + poll + optional force escalation** —
//!    [`crate::build_version_handshake::terminate_daemon_graceful`]
//!    handles both stages; this module just decides whether to pass
//!    `force_kill_after = Some(...)` based on the `--force` flag. Which
//!    mechanism each stage uses is the platform's business (PRD #163 M3,
//!    [`crate::platform::proc::GRACEFUL_STOP_DELIVERY`]): `SIGTERM` then
//!    `SIGKILL` on Unix; the shared `KIND_SHUTDOWN`/ACK frame then
//!    `TerminateProcess` on Windows, which has no signals.
//!
//! `restart` is implemented as a thin wrapper: it runs `stop` and
//! returns. The next TUI invocation lazy-spawns a fresh daemon per
//! PRD #93.

use std::io;
use std::time::Duration;

use tracing::{debug, warn};

use crate::agent_pty::{AgentPtyRegistry, AgentRecord};
use crate::build_version_handshake::{
    HandshakeError, TerminateOutcome, poll_daemon_gone, terminate_daemon_graceful,
};
use crate::daemon_client::{LocalEndpoint, issue_command};
use crate::daemon_protocol::{
    AttachRequest, CAP_STOP_DAEMON, StopDaemonRefusal, StopRefusalReason,
};
use crate::platform::ipc::IpcStream;
use crate::platform::peercred::peer_pid;
use crate::state::{OrchestrationRoleRecord, SharedState};

/// SIGTERM grace before reporting "daemon did not exit cleanly". PRD #103
/// M3.2: 5 s.
pub const STOP_GRACE_TIMEOUT: Duration = Duration::from_secs(5);

/// SIGKILL grace after SIGTERM timed out (only used with `--force`).
/// PRD #103 M3.2: ~1 s.
pub const STOP_FORCE_KILL_TIMEOUT: Duration = Duration::from_secs(1);

/// Successful outcomes. `Stopped` is the normal case; `ForceKilled` only
/// reachable with `--force` after SIGTERM timed out;
/// `NoDaemonRunning` is the idempotent missing-socket case (exit 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopOutcome {
    NoDaemonRunning,
    Stopped { pid: u32 },
    ForceKilled { pid: u32 },
}

#[derive(Debug)]
pub enum StopError {
    /// `UnixStream::connect` failed in a non-idempotent way (i.e. not
    /// ECONNREFUSED / ENOENT — those are folded into
    /// [`StopOutcome::NoDaemonRunning`]).
    ConnectFailed(io::Error),
    /// `peer_pid` syscall failed. macOS/Linux both support it, so this
    /// is exceptional.
    PeerPid(io::Error),
    /// `ListAgents` round-trip failed (transport or daemon-level error).
    ListAgents(String),
    /// Daemon is hosting `ids` and `--force` was not passed.
    ///
    /// PR #2646 review (Qodo): `ids` are the daemon's raw agent ids, never
    /// display strings, so a client's forecast still finds each agent by id;
    /// [`named_agents`] names them only where they are shown.
    LiveAgents {
        ids: Vec<String>,
        /// The name of each agent the daemon's listing named, by id.
        names: std::collections::HashMap<String, String>,
        /// The daemon's own restart forecast for each of `ids`, in order,
        /// where its refusal carried one ([`StopDaemonRefusal::forecast`]).
        forecast: Vec<Option<crate::interrupted_work::ComesBack>>,
    },
    /// Issue #770: the daemon holds live orchestration ROLE registrations and
    /// `--force` was not passed. Distinct from [`Self::LiveAgents`] and checked
    /// first, because the consequence is different in kind: the agents guard is
    /// about processes this daemon would take down with it, while this is about
    /// state that exists NOWHERE ELSE — an agent that survives the stop keeps
    /// running and keeps posting hooks, and is simply never able to delegate
    /// again.
    LiveOrchestrations { roles: Vec<OrchestrationRoleRecord> },
    /// SIGTERM (and SIGKILL if `--force`) failed to take the daemon
    /// down within the configured timeouts.
    TimedOut { pid: u32 },
    /// The termination call itself failed — `libc::kill` on Unix (typically
    /// ESRCH if the daemon already exited between probe and signal),
    /// `OpenProcess`/`TerminateProcess` on Windows.
    KillFailed(io::Error),
    /// Issue #1049, wire path only: the daemon refused, and said why in a shape
    /// this side did not have to reconstruct.
    ///
    /// Distinct from [`Self::LiveAgents`] / [`Self::LiveOrchestrations`] rather
    /// than folded into them, because the two say different things about where
    /// the verdict came from. Those two are *this* process deciding, from a
    /// `ListAgents` reply it read itself; this one is the daemon's own verdict,
    /// arriving already rendered. Folding them would mean re-deriving a message
    /// the daemon already sent, and a remote client cannot check the daemon's
    /// reasoning anyway — it has no view of the pane list except this reply.
    /// Boxed: the refusal carries both renderings and every agent's
    /// forecast, which would make every `Result<_, StopError>` that large.
    Refused(Box<StopDaemonRefusal>),
    /// Issue #1049, wire path only: the daemon answered `ok = false` with no
    /// structured refusal. Either a genuine unrelated error, or — the case worth
    /// naming — a daemon predating [`AttachRequest::StopDaemon`], whose serde
    /// decode fails with `unknown variant`.
    ///
    /// There is no fallback to offer a remote caller here: the PID path needs a
    /// [`LocalEndpoint`], which is exactly what a remote caller does not have.
    /// Read [`CAP_STOP_DAEMON`] off a `Hello` first if you want to tell the two
    /// apart before spending a round trip on it.
    WireRejected(String),
    /// PRD #1886: the daemon refused an agent caller's stop with one of its own
    /// sentences for agents (each starts `Refused: `): the one-time
    /// confirmation is pending or kept, or the caller could not be placed.
    /// Printed as the daemon wrote it, on a line of its own, since it already
    /// says what happened and what to do.
    AgentRefused(String),
    /// Issue #1049, wire path only: the daemon accepted the connection but never
    /// answered within [`WIRE_STOP_REQUEST_TIMEOUT`].
    ///
    /// Its own variant because the recovery differs from every other error here:
    /// this side does **not** know whether the daemon saw the request, so the
    /// honest report is "unknown", not "failed". Retrying is safe — if the first
    /// attempt landed and the daemon stopped, the retry answers
    /// [`WireStopOutcome::NoDaemonRunning`]; if it was refused, the retry is
    /// refused the same way.
    ///
    /// Reachable specifically over a forwarded socket, which is the transport
    /// this verb exists for: `ssh -L` accepts locally whether or not anything
    /// upstream is healthy, so a stalled remote produces a connection that is
    /// open and permanently silent. Without this bound the call would block
    /// forever and the confirmation budget below would never be reached
    /// (Greptile P1 on PR #1113).
    WireTimedOut,
    /// PRD #1790 review F3: the daemon did not answer whether it guards its own
    /// stop, so an unforced stop sent it nothing; why. The pid path is not
    /// taken instead: only a daemon that answered and does not advertise
    /// [`CAP_STOP_DAEMON`] is known to be older.
    Unchecked(String),
    /// PRD #1886 audit A2: `--force` was given, but the daemon did not answer
    /// whether this caller may stop it (its `Hello` failed, timed out or could
    /// not be read), so nothing was sent and no signal was delivered: an agent
    /// in a deck pane must not get past the one-time confirmation because the
    /// daemon was busy. `pid` is the process that accepted the connection,
    /// when known, for the person's own signal ([`STOP_FORCE_UNCHECKED`]).
    ForceUnchecked { pid: Option<u32> },
    /// PRD #2828, Windows only: the process that accepted the connection is
    /// not one this user's deck runs ([`crate::platform::proc::not_a_deck`]),
    /// so it was not ended; what it is.
    NotADeck { found: String },
}

/// Does `capabilities`, as advertised on a `Hello` reply, include the wire stop?
///
/// `None` means the daemon withheld the field entirely, which per
/// [`crate::daemon_protocol::AttachResponse::capabilities`] a client reads as
/// "withhold", not as "everything". So a daemon too old to advertise anything
/// answers `false` here, which is the safe direction: the caller reports that
/// the deck cannot be stopped over the wire instead of sending a frame that
/// will come back as `unknown variant`.
pub fn supports_wire_stop(capabilities: Option<&[String]>) -> bool {
    capabilities.is_some_and(|caps| caps.iter().any(|c| c == CAP_STOP_DAEMON))
}

impl std::fmt::Display for StopError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ConnectFailed(e) => write!(f, "failed to connect to daemon: {e}"),
            Self::PeerPid(e) => write!(f, "failed to read daemon's peer PID: {e}"),
            Self::ListAgents(msg) => write!(f, "list-agents failed: {msg}"),
            Self::LiveAgents { ids, .. } => {
                write!(
                    f,
                    "daemon has {n} managed agent(s) running; pass --force to terminate them",
                    n = ids.len()
                )
            }
            Self::LiveOrchestrations { roles } => {
                write!(
                    f,
                    "daemon holds {n} live orchestration role(s); stopping it orphans them \
                     permanently — pass --force to stop anyway",
                    n = roles.len()
                )
            }
            Self::TimedOut { pid } => {
                write!(
                    f,
                    "daemon (pid {pid}) did not exit cleanly within {}s; re-run with --force to SIGKILL",
                    STOP_GRACE_TIMEOUT.as_secs()
                )
            }
            Self::KillFailed(e) => write!(f, "kill syscall failed: {e}"),
            // The daemon already rendered this; re-wording it here would give
            // the operator a second, subtly different account of one refusal.
            Self::Refused(refusal) => write!(f, "{}", refusal.summary),
            Self::WireRejected(msg) => write!(f, "daemon refused stop-daemon: {msg}"),
            Self::AgentRefused(msg) => write!(f, "{msg}"),
            Self::WireTimedOut => write!(
                f,
                "daemon accepted the connection but did not answer stop-daemon within {}s;                  whether it saw the request is unknown — retrying is safe",
                WIRE_STOP_REQUEST_TIMEOUT.as_secs()
            ),
            // The reason is logged where the query failed.
            Self::Unchecked(_) => write!(f, "{STOP_UNCHECKED} {STOP_UNCHECKED_HINT}"),
            Self::ForceUnchecked { pid } => {
                write!(f, "{STOP_FORCE_UNCHECKED} ")?;
                match pid {
                    Some(pid) if cfg!(windows) => write!(
                        f,
                        "To stop a deck that does not answer, end its process yourself: taskkill /PID {pid} /F"
                    ),
                    Some(pid) => write!(
                        f,
                        "To stop a deck that does not answer, signal its process yourself: kill {pid} (kill -9 {pid} if it does not exit)"
                    ),
                    None => write!(f, "Try again once the deck answers."),
                }
            }
            Self::NotADeck { found } => write!(
                f,
                "What answers on the deck's connection is not a deck of yours, so nothing was stopped: {found}. If you do not know that program, end it in Task Manager; then start the deck again"
            ),
        }
    }
}

impl std::error::Error for StopError {}

/// Drive the `daemon stop` flow against `endpoint`. Reusable from
/// `cmd_daemon_stop`, `cmd_daemon_restart`, and the integration test
/// suite (`tests/daemon_stop.rs`).
///
/// **An unforced stop asks the daemon first** (PRD #1790 review F3) whether it
/// advertises [`CAP_STOP_DAEMON`]. One that does is sent the guarded
/// `StopDaemon { force: false }`, so it refuses or stops under its own
/// admission freeze ([`stop_over_local_wire`]). One that answered without it is
/// older and takes the pid path below. One that did not answer is stopped by
/// neither: [`StopError::Unchecked`]. A forced stop asks nothing and takes the
/// pid path, whose escalation the wire has no counterpart for.
///
/// The pid path, step by step:
/// 1. `connect`. `ECONNREFUSED` / `ENOENT` fold into
///    [`StopOutcome::NoDaemonRunning`] — covers both "socket file
///    missing" (ENOENT) and "stale socket inode after a crash"
///    (ECONNREFUSED). No separate `exists()` pre-check: that opens a
///    TOCTOU window where the daemon could exit (or be created)
///    between the file probe and the connect, and `connect` itself is
///    the authoritative liveness signal.
/// 2. `peer_pid(&stream)` — load-bearing: works against any daemon
///    version because no protocol bytes are exchanged. Then
///    [`crate::platform::proc::pin_process`] on that pid, while the
///    authenticated connection is still open, so nothing else can
///    acquire the pid before the escalation in step 4 names it.
/// 3. Unforced, send `ListAgents`. Two refusals come off that one reply, and
///    neither signals anything — the user must resolve it or pass
///    `--force` consciously:
///    - Issue #770: the daemon reports ≥1 live orchestration ROLE →
///      [`StopError::LiveOrchestrations`]. Checked FIRST because it is
///      the more consequential of the two and its message says why: the
///      role maps exist only in this process, so a survivor of the stop
///      is orphaned permanently rather than merely killed. A daemon
///      predating the field reports `None` and this check is skipped.
///    - ≥1 managed agent alive → [`StopError::LiveAgents`], unchanged.
/// 4. `terminate_daemon_graceful(pid, endpoint, 5s, force.then(|| 1s))`:
///    - SIGTERM, poll up to 5 s for the daemon to stop accepting connects.
///    - On timeout with `force`: SIGKILL, poll up to 1 s.
///    - On timeout without `force`: surface as `TimedOut`.
pub async fn run_daemon_stop(
    endpoint: &LocalEndpoint,
    force: bool,
) -> Result<StopOutcome, StopError> {
    let asked = if force {
        // PRD #1886 (design 7.4): `--force` asks too, so an agent in a deck
        // pane is sent the daemon's own guarded stop rather than a signal,
        // until the person let agents stop the deck; then `--force` is what it
        // always was. Audit A2: a `Hello` that fails, times out or cannot be
        // read is a refusal with no signal, since it does not show that this
        // caller is a person; the person's way to stop a deck that answers
        // nothing is its process's own signal, which the refusal names.
        match ask_stop_guard(endpoint).await {
            Ok(StopGuard::Agent {
                pid,
                allowed: false,
            }) => return stop_over_local_wire(endpoint, pid, true).await,
            Ok(StopGuard::Agent { pid, allowed: true })
            | Ok(StopGuard::Guarded { pid })
            | Ok(StopGuard::Older { pid }) => Some(pid),
            Ok(StopGuard::NoDaemon) => return Ok(StopOutcome::NoDaemonRunning),
            // Not even connected: nothing could be signalled anyway.
            Err(GuardFailed { error, pid: None }) => return Err(error),
            Err(failed) => {
                warn!(
                    target: "daemon_stop",
                    reason = %failed.error,
                    "forced stop not sent: the daemon did not classify this caller"
                );
                // The refusal names the process to end, so it must be a deck's.
                if let Some(found) = failed.pid.and_then(crate::platform::proc::not_a_deck) {
                    return Err(StopError::NotADeck { found });
                }
                return Err(StopError::ForceUnchecked { pid: failed.pid });
            }
        }
    } else {
        match ask_stop_guard(endpoint)
            .await
            .map_err(|failed| failed.error)?
        {
            StopGuard::NoDaemon => return Ok(StopOutcome::NoDaemonRunning),
            StopGuard::Guarded { pid } | StopGuard::Agent { pid, .. } => {
                return stop_over_local_wire(endpoint, pid, false).await;
            }
            StopGuard::Older { pid } => Some(pid),
        }
    };
    let attach_path = endpoint.path();
    let Some(stream) = connect_daemon(attach_path).await? else {
        return Ok(StopOutcome::NoDaemonRunning);
    };

    let pid = peer_pid(&stream).map_err(StopError::PeerPid)?;
    // What was learned about an older daemon says nothing about the one that
    // answers now.
    if asked.is_some_and(|asked| asked != pid) {
        return Err(unchecked(
            "another daemon took over while the stop was being decided".into(),
        ));
    }

    // PRD #163 review (Greptile P1): from here on the daemon is identified only by
    // this number, and the pipe/socket that authenticated it is about to be
    // dropped. That is fine on Unix (nothing can be pinned there anyway — see
    // `platform::proc::pin_process`) but not on Windows, where the escalation ends
    // in `TerminateProcess(OpenProcess(pid))` *after* deliberately waiting for the
    // daemon to exit — precisely when the pid becomes available for reuse. So pin
    // the identity now, while the connection still proves whose pid this is, and
    // hold it past the last termination call below. The agent teardown path gets
    // this for free from the `Child` handle its caller keeps; `daemon stop` had no
    // such anchor.
    let pinned = match crate::platform::proc::pin_process(pid) {
        Ok(Some(pinned)) => pinned,
        // Gone between the connect and the pin. Nothing to terminate, and
        // terminating an unpinned pid is the bug this guards, so report the stop
        // as done rather than escalating blind. Same answer the escalation state
        // machine gives for its own `AlreadyGone` arm.
        Ok(None) => {
            debug!(
                target: "daemon_stop",
                pid,
                "daemon exited between connect and pid pin; reporting stopped"
            );
            return Ok(StopOutcome::Stopped { pid });
        }
        Err(e) => return Err(StopError::KillFailed(e)),
    };

    if force {
        // PRD #2828: the escalation ends whatever process the connection
        // names, with this caller's rights, so it has to be a deck.
        if let Some(found) = crate::platform::proc::not_a_deck(pid) {
            return Err(StopError::NotADeck { found });
        }
        // Nothing to decide: reached only after a successful `Hello` (audit
        // A2), which `STOP_UNCHECKED`'s hint leads to.
        drop(stream);
    } else {
        let (mut rd, mut wr) = stream.into_split();
        let listed = issue_command(&mut rd, &mut wr, &AttachRequest::ListAgents)
            .await
            .map_err(|e| StopError::ListAgents(e.to_string()))?;
        drop(rd);
        drop(wr);
        let mut listing = Listing::of(listed)?;
        debug!(
            target: "daemon_stop",
            pid,
            agent_count = listing.agent_ids.len(),
            orchestration_role_count = listing.roles.len(),
            "daemon_stop: probed daemon, deciding policy"
        );
        decide_stop(endpoint, &mut listing).await?;
    }

    let force_window = if force {
        Some(STOP_FORCE_KILL_TIMEOUT)
    } else {
        None
    };
    let outcome = terminate_daemon_graceful(pid, endpoint, STOP_GRACE_TIMEOUT, force_window).await;
    // Explicit, and load-bearing: the pin must outlive the *last* by-pid call
    // inside `terminate_daemon_graceful`, so it is released here and not a line
    // earlier. (Dropping it at end of scope would be correct too; naming the drop
    // stops a future refactor from shortening its life by accident.)
    drop(pinned);
    match outcome {
        Ok(TerminateOutcome::Stopped) => Ok(StopOutcome::Stopped { pid }),
        Ok(TerminateOutcome::Killed) => Ok(StopOutcome::ForceKilled { pid }),
        Err(HandshakeError::TerminateTimedOut) => Err(StopError::TimedOut { pid }),
        Err(HandshakeError::TerminateFailed(e)) => Err(StopError::KillFailed(e)),
        // The remaining HandshakeError variants are produced only by
        // the Phase 2 probe/prompt paths in build_version_handshake.rs.
        // terminate_daemon_graceful itself cannot surface them; fold
        // them into KillFailed for forward-compat if that ever changes.
        Err(other) => Err(StopError::KillFailed(io::Error::other(other.to_string()))),
    }
}

/// Connect to the daemon at `path`, `None` when none is there.
async fn connect_daemon(path: &std::path::Path) -> Result<Option<IpcStream>, StopError> {
    match IpcStream::connect(path).await {
        Ok(stream) => Ok(Some(stream)),
        // ENOENT — socket file is gone; the daemon never started
        // or its cleanup unlinked the inode.
        // ECONNREFUSED — stale socket inode after a crash / kill
        // -9 / host reboot.
        // Both are "no daemon" per the PRD's recovery contract;
        // idempotent exit 0. A subsequent `daemon serve`
        // (lazy-spawn or explicit) will unlink and rebind via the
        // existing probe-remove-bind path under flock.
        Err(e)
            if e.kind() == io::ErrorKind::ConnectionRefused
                || e.kind() == io::ErrorKind::NotFound =>
        {
            debug!(
                target: "daemon_stop",
                path = %path.display(),
                err = %e,
                "no daemon running (connect failed)"
            );
            Ok(None)
        }
        // PRD #2828: on Windows the pipe of a deck that runs as administrator
        // refuses an ordinary program, with "Access is denied" and no more.
        Err(e) => Err(StopError::ConnectFailed(
            crate::platform::ipc::explain_refusal(e, path),
        )),
    }
}

/// The pid of the daemon serving `endpoint`, or `None` when none answers.
pub(crate) async fn serving_pid(endpoint: &LocalEndpoint) -> Option<u32> {
    let stream = connect_daemon(endpoint.path()).await.ok()??;
    peer_pid(&stream).ok()
}

/// What an unforced stop learned from the daemon before it decides how to stop
/// it ([`run_daemon_stop`]).
enum StopGuard {
    /// It advertises [`CAP_STOP_DAEMON`], this process.
    Guarded { pid: u32 },
    /// It answered and does not: an older daemon, this process.
    Older { pid: u32 },
    /// PRD #1886: it classed this caller as an agent in one of its panes, so
    /// the stop is the daemon's to decide and is never a signal, unless the
    /// person let agents stop the deck (`allowed`, design 7.4).
    Agent { pid: u32, allowed: bool },
    /// None is running.
    NoDaemon,
}

/// [`StopError::Unchecked`], with `reason` in the log.
fn unchecked(reason: String) -> StopError {
    warn!(target: "daemon_stop", %reason, "stop not sent: whether it is safe is not known");
    StopError::Unchecked(reason)
}

/// Why [`ask_stop_guard`] got no answer, and the process that accepted the
/// connection when it got that far.
struct GuardFailed {
    error: StopError,
    pid: Option<u32>,
}

impl From<StopError> for GuardFailed {
    fn from(error: StopError) -> Self {
        Self { error, pid: None }
    }
}

/// Ask the daemon at `endpoint` whether it guards its own stop. A reply that
/// does not come within [`WIRE_STOP_REQUEST_TIMEOUT`], or is not a good one, is
/// [`StopError::Unchecked`]: the daemon's `Hello` handler does not refuse one,
/// so a failed one does not show an older daemon.
async fn ask_stop_guard(endpoint: &LocalEndpoint) -> Result<StopGuard, GuardFailed> {
    let Some(stream) = connect_daemon(endpoint.path()).await? else {
        return Ok(StopGuard::NoDaemon);
    };
    let pid = peer_pid(&stream).map_err(StopError::PeerPid)?;
    let failed = |error: StopError| GuardFailed {
        error,
        pid: Some(pid),
    };
    #[cfg(feature = "e2e")]
    if let Some(reason) = e2e_stop_hello_fails() {
        return Err(failed(unchecked(reason)));
    }
    let (mut rd, mut wr) = stream.into_split();
    let hello = AttachRequest::Hello {
        client_version: crate::daemon_protocol::PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: false,
    };
    let resp = tokio::time::timeout(WIRE_STOP_REQUEST_TIMEOUT, async {
        #[cfg(feature = "e2e")]
        e2e_stop_hello_delay().await;
        issue_command(&mut rd, &mut wr, &hello).await
    })
    .await
    .map_err(|_| {
        failed(unchecked(
            "the daemon did not answer the capability query".into(),
        ))
    })?
    .map_err(|e| failed(unchecked(e.to_string())))?;
    if !resp.ok {
        return Err(failed(unchecked(resp.error.unwrap_or_default())));
    }
    Ok(if resp.caller_class.as_deref() == Some("agent") {
        let allowed = resp
            .agent_permissions
            .iter()
            .flatten()
            .any(|p| p.key == crate::control_plane::PermissionKey::StopDeck && p.allowed);
        StopGuard::Agent { pid, allowed }
    } else if supports_wire_stop(resp.capabilities.as_deref()) {
        StopGuard::Guarded { pid }
    } else {
        StopGuard::Older { pid }
    })
}

/// PRD #1886 audit A2 e2e seam: `DOT_AGENT_DECK_E2E_STOP_HELLO=fail` makes
/// `daemon stop`'s classification `Hello` fail before it is sent, as a broken
/// connection would; `DOT_AGENT_DECK_E2E_STOP_HELLO=delay:<ms>` holds it that
/// long inside [`WIRE_STOP_REQUEST_TIMEOUT`], so a delay past it times out as
/// a busy daemon does. Read by the CLI process, so a test sets it on the
/// `daemon stop` it runs (in an agent's pane or outside the deck). Compiled
/// only into the `e2e` build, so a shipped binary has no such switch.
#[cfg(feature = "e2e")]
fn e2e_stop_hello_fails() -> Option<String> {
    (std::env::var("DOT_AGENT_DECK_E2E_STOP_HELLO").as_deref() == Ok("fail"))
        .then(|| "e2e seam: the capability query failed".to_string())
}

/// [`e2e_stop_hello_fails`]'s `delay:<ms>`.
#[cfg(feature = "e2e")]
async fn e2e_stop_hello_delay() {
    let ms = std::env::var("DOT_AGENT_DECK_E2E_STOP_HELLO")
        .ok()
        .and_then(|v| v.strip_prefix("delay:")?.parse::<u64>().ok());
    if let Some(ms) = ms {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

/// PRD #1790 review F3: an unforced stop of a local daemon that guards its own
/// stop: `StopDaemon { force: false }`, then the pid path's own poll for the
/// daemon to go. The daemon decides and stops in one step; one of this build
/// holds new agents off meanwhile (review N6). A refusal is answered as
/// the pid path's, its agents named where the daemon knows their names.
/// `probed` is the process that said it guards its stop; another one that
/// answers now is sent nothing.
async fn stop_over_local_wire(
    endpoint: &LocalEndpoint,
    probed: u32,
    force: bool,
) -> Result<StopOutcome, StopError> {
    let Some(stream) = connect_daemon(endpoint.path()).await? else {
        return Ok(StopOutcome::NoDaemonRunning);
    };
    let pid = peer_pid(&stream).map_err(StopError::PeerPid)?;
    if pid != probed {
        return Err(unchecked(
            "another daemon took over while the stop was being decided".into(),
        ));
    }
    match request_wire_stop(stream, force, WIRE_STOP_REQUEST_TIMEOUT).await {
        Ok(()) => {}
        Err(StopError::Refused(refusal)) => return Err(local_refusal(endpoint, *refusal).await),
        Err(e) => return Err(e),
    }
    if poll_daemon_gone(endpoint.path(), STOP_GRACE_TIMEOUT).await {
        Ok(StopOutcome::Stopped { pid })
    } else {
        Err(StopError::TimedOut { pid })
    }
}

/// A local daemon's own refusal as the CLI shows it. A reason this build does
/// not know stays the daemon's.
async fn local_refusal(endpoint: &LocalEndpoint, refusal: StopDaemonRefusal) -> StopError {
    match refusal.reason {
        StopRefusalReason::LiveOrchestrations => StopError::LiveOrchestrations {
            roles: refusal.roles,
        },
        StopRefusalReason::LiveAgents => StopError::LiveAgents {
            names: list_agents(endpoint)
                .await
                .map(|listing| listing.names)
                .unwrap_or_default(),
            ids: refusal.agent_ids,
            forecast: refusal.forecast,
        },
        StopRefusalReason::Unknown => StopError::Refused(Box::new(refusal)),
    }
}

/// One `ListAgents`, for the names in a refusal; `None` when it does not
/// answer in time.
async fn list_agents(endpoint: &LocalEndpoint) -> Option<Listing> {
    let stream = connect_daemon(endpoint.path()).await.ok()??;
    let (mut rd, mut wr) = stream.into_split();
    let listed = tokio::time::timeout(
        WIRE_STOP_PROBE_TIMEOUT,
        issue_command(&mut rd, &mut wr, &AttachRequest::ListAgents),
    )
    .await
    .ok()?
    .ok()?;
    Listing::of(listed).ok()
}

/// What a daemon's `ListAgents` reply says a stop would take down.
struct Listing {
    agent_ids: Vec<String>,
    /// The name of each agent that has one, by id.
    names: std::collections::HashMap<String, String>,
    roles: Vec<OrchestrationRoleRecord>,
}

impl Listing {
    fn of(resp: crate::daemon_protocol::AttachResponse) -> Result<Self, StopError> {
        if !resp.ok {
            return Err(StopError::ListAgents(resp.error.unwrap_or_default()));
        }
        let names = resp
            .agent_records
            .iter()
            .flatten()
            .filter_map(|r| Some((r.id.clone(), r.display_name.clone()?)))
            .collect();
        // Prefer the typed agent_records (carries pane_id_env, display_name,
        // etc.) but fall back to the legacy `agents` array of ids for
        // forward-compat with daemons that don't emit agent_records.
        let agent_ids = resp
            .agent_records
            .map(|rs| rs.into_iter().map(|r| r.id).collect::<Vec<_>>())
            .or(resp.agents)
            .unwrap_or_default();
        // Issue #770. Absent (`None`) is a daemon that predates the field, NOT a
        // daemon with no roles — `unwrap_or_default()` collapses the two on purpose,
        // because the only safe reading of "cannot answer" here is the pre-#770
        // behaviour: skip this guard and let the agent guard below decide.
        let roles = resp.orchestration_roles.unwrap_or_default();
        Ok(Self {
            agent_ids,
            names,
            roles,
        })
    }
}

/// `ids` as a refusal names them: each id, with the agent's name after it when
/// `names` holds one. For display only: a refusal keeps the raw ids
/// ([`StopError::LiveAgents`]).
pub fn named_agents(
    ids: &[String],
    names: &std::collections::HashMap<String, String>,
) -> Vec<String> {
    ids.iter()
        .map(|id| match names.get(id) {
            Some(name) => format!(
                "{id} ({})",
                crate::untrusted_text::escape_control_and_bidi(name)
            ),
            None => id.clone(),
        })
        .collect()
}

/// How often [`decide_stop`] lists the agents again before it gives up on an
/// unforced stop of a daemon whose agents keep changing.
const STOP_RELISTS: usize = 3;

/// Refuse an unforced stop that would lose something, or answer once the
/// agents listed after the decision are the ones it was made for.
///
/// PRD #1790 reviews N6 and F3: for a daemon older than the guarded stop only.
/// It has no admission freeze this process could take, and the stop is a
/// signal, so an agent that starts while the forecast reads the journal is
/// caught by listing again instead. One that starts between the last listing
/// and the signal is not.
async fn decide_stop(endpoint: &LocalEndpoint, listing: &mut Listing) -> Result<(), StopError> {
    for _ in 0..STOP_RELISTS {
        // PRD #1790 decision D5: an agent that comes back with its
        // conversation after the restart is not lost by the stop, so only the
        // others hold it up. Judged by this build, which is what starts next,
        // over the local state directory.
        // PR #2646 review (Qodo): the forecast that decided it travels with
        // the refusal, by raw agent id, so a client shows each agent's reason.
        let (holding, forecast) = if listing.agent_ids.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            let state_dir = crate::config::state_dir();
            let ids = listing.agent_ids.clone();
            tokio::task::spawn_blocking(move || {
                holding_with_forecast(
                    crate::auto_restore::local_forecast(&state_dir)
                        .ok()
                        .as_ref(),
                    &ids,
                )
            })
            .await
            .unwrap_or_else(|_| (listing.agent_ids.clone(), Vec::new()))
        };
        if let Some(mut refusal) = stop_refusal(&listing.roles, &holding, false) {
            if let StopError::LiveAgents {
                names,
                forecast: said,
                ..
            } = &mut refusal
            {
                *names = listing.names.clone();
                *said = forecast;
            }
            return Err(refusal);
        }
        // Gone meanwhile: nothing left to lose, and the stop says so.
        let Ok(stream) = IpcStream::connect(endpoint.path()).await else {
            return Ok(());
        };
        let (mut rd, mut wr) = stream.into_split();
        let resp = issue_command(&mut rd, &mut wr, &AttachRequest::ListAgents)
            .await
            .map_err(|e| StopError::ListAgents(e.to_string()))?;
        let again = Listing::of(resp)?;
        let same = {
            let ids = |l: &Listing| -> std::collections::BTreeSet<String> {
                l.agent_ids.iter().cloned().collect()
            };
            // Fewer agents, or the same ones, were decided about already.
            ids(&again).is_subset(&ids(listing)) && again.roles.len() <= listing.roles.len()
        };
        *listing = again;
        if same {
            return Ok(());
        }
    }
    Err(StopError::ListAgents(
        "its agents kept changing while the stop was being decided; try again".into(),
    ))
}

/// The agents of `ids` that hold an unforced stop up, by the local forecast
/// (`None`: it could not be read, and every agent holds it up), each with what
/// that forecast says would become of it, in the same order.
fn holding_with_forecast(
    local: Option<&crate::auto_restore::LocalForecast>,
    ids: &[String],
) -> (Vec<String>, Vec<Option<crate::interrupted_work::ComesBack>>) {
    let holding = crate::auto_restore::not_coming_back_in(local, ids);
    let forecast = holding
        .iter()
        .map(|id| {
            local
                .and_then(|f| f.agents.iter().find(|a| a.id == *id))
                .map(|a| a.comes_back)
        })
        .collect();
    (holding, forecast)
}

/// The data-loss policy, as a pure decision over what the daemon just reported.
///
/// Extracted from [`run_daemon_stop`] so the force matrix can be tested without
/// a socket: every path through that function ends in `terminate_daemon_graceful`,
/// which SIGTERMs the pid on the other end of the attach socket — and for an
/// in-process test harness that pid is the test runner itself.
///
/// Order matters. Issue #770's orchestration guard is checked FIRST because,
/// when both apply, its message is the one that tells the operator something
/// they do not already know: `--force` on the agents guard means "these
/// processes die", which an operator recycling a daemon has usually accepted,
/// while `--force` here also means "any agent that SURVIVES is stranded". Two
/// refusals cannot both be printed, so the more consequential one wins.
///
/// `None` means nothing stands in the way of the stop.
pub fn stop_refusal(
    orchestration_roles: &[OrchestrationRoleRecord],
    agent_ids: &[String],
    force: bool,
) -> Option<StopError> {
    if force {
        return None;
    }
    if !orchestration_roles.is_empty() {
        return Some(StopError::LiveOrchestrations {
            roles: orchestration_roles.to_vec(),
        });
    }
    if !agent_ids.is_empty() {
        return Some(StopError::LiveAgents {
            ids: agent_ids.to_vec(),
            names: std::collections::HashMap::new(),
            forecast: Vec::new(),
        });
    }
    None
}

/// Render the multi-line `LiveAgents` refusal message used by both
/// `daemon stop` and `daemon restart` CLI handlers (PRD #103 M3.2/M3.3).
/// Centralised so the two CLI sites can't drift — the user-visible
/// header (`daemon has N managed agent(s) running`), the indented agent
/// list, and the recovery hint (`pass --force to terminate them`) are
/// all pinned by the M4.x integration tests via `live_agents_refusal()`.
///
/// Trailing newline included so callers can `eprint!` the result
/// directly without an extra `println!`.
pub fn format_live_agents_refusal(ids: &[String]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "daemon has {n} managed agent(s) running:",
        n = ids.len()
    );
    for id in ids {
        let _ = writeln!(out, "  {id}");
    }
    let _ = writeln!(out, "pass --force to terminate them");
    out
}

/// Issue #770: render the multi-line `LiveOrchestrations` refusal used by both
/// `daemon stop` and `daemon restart`.
///
/// Shaped like [`format_live_agents_refusal`] — header, indented list, recovery
/// hint — but the header says what is actually at stake, because the agent
/// refusal's phrasing taught the wrong lesson here. "Pass --force to terminate
/// them" reads as "these processes will be killed", which for an orchestration
/// role is the *optimistic* outcome: an agent that has detached from the PTY it
/// was born under survives the stop, keeps posting hook events, keeps looking
/// healthy on its card — and can never delegate again, because the role map it
/// was registered in lived only in the daemon that just exited.
///
/// Trailing newline included so callers can `eprint!` the result directly.
pub fn format_live_orchestrations_refusal(roles: &[OrchestrationRoleRecord]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "daemon holds {n} live orchestration role(s):",
        n = roles.len()
    );
    for role in roles {
        let _ = writeln!(out, "  {}", orchestration_role_line(role));
    }
    let _ = writeln!(
        out,
        "stopping the daemon deletes these registrations for good — they are held in \
         memory only, so any agent that survives the restart keeps running but can never \
         delegate again"
    );
    let _ = writeln!(out, "pass --force to stop anyway");
    out
}

/// Render ONE orchestration-role registration as a human-readable line, shared
/// by [`format_live_orchestrations_refusal`] and
/// [`format_teardown_inventory`] (issue #1109).
///
/// Shared rather than spelled twice because the two describe the SAME
/// registration from opposite sides of one decision — the refusal says what a
/// guarded stop would destroy, the inventory says what an unguarded one just
/// did — and an operator correlating a refusal they read on Monday with a log
/// line they grep on Friday should not have to notice that the two renderings
/// drifted. The same reasoning already shapes `wire_stop_refusal`, which
/// delegates to the formatters rather than re-deriving a second wording.
///
/// No leading indent: the refusal adds its own two spaces, the inventory packs
/// these into a bracketed list on one line.
fn orchestration_role_line(role: &OrchestrationRoleRecord) -> String {
    let marker = if role.is_orchestrator {
        " (orchestrator)"
    } else {
        ""
    };
    let orchestration = if role.orchestration.is_empty() {
        String::new()
    } else {
        format!(" [{}]", role.orchestration)
    };
    format!("{} {}{marker}{orchestration}", role.pane_id, role.role)
}

/// Render ONE live agent as a human-readable entry for
/// [`format_teardown_inventory`].
///
/// `id` is the registry's own agent id — the handle every other daemon log line
/// about this agent carries — and `pane` is the key the role maps are indexed
/// by, so the two together let a reader join this line to both. `label` and
/// `cwd` are what say *whose work* was running; `cwd` in particular is the only
/// field here that distinguishes two panes of different dispatched units when
/// neither holds an orchestration role.
///
/// PRD #1589 (auditor S5): every value but the registry-minted `id` is escaped
/// and bounded on its own — a directory name may legally carry a newline, an
/// ESC or a bidi control, and this line lands in the daemon's log and in
/// `close`'s disclosure. Per value rather than over the whole line, so a long
/// path cannot push another pane out of the inventory. A pane id the registry
/// retains is at most [`crate::agent_pty::PANE_ID_ENV_MAX_LEN`] plain
/// characters, so escaping leaves it exactly as it was.
pub(crate) fn teardown_agent_line(agent: &AgentRecord) -> String {
    let shown = |v: Option<&str>, max: usize| match v.filter(|s| !s.is_empty()) {
        Some(v) => crate::config_validation::escape_field_for_log(v, max),
        None => "-".to_string(),
    };
    format!(
        "{} pane={} label={} cwd={}",
        agent.id,
        shown(
            agent.pane_id_env.as_deref(),
            crate::config_validation::MAX_QUOTED_VALUE_CHARS
        ),
        shown(
            agent.display_name.as_deref(),
            crate::config_validation::MAX_QUOTED_VALUE_CHARS
        ),
        shown(agent.cwd.as_deref(), MAX_LOGGED_PATH_CHARS),
    )
}

/// The most characters of a path [`teardown_agent_line`] and the worktree
/// cleanup log keep. Longer than an identifier's bound because a real worktree
/// path is.
pub(crate) const MAX_LOGGED_PATH_CHARS: usize = 512;

/// Issue #1109: render what an UNGUARDED teardown is destroying, for the
/// daemon's own log. `None` when there is nothing to name.
///
/// # Why this exists beside a refusal rather than as one
///
/// Three paths tear this daemon down. `dot-agent-deck daemon stop` and the
/// [`crate::daemon_protocol::AttachRequest::StopDaemon`] wire verb are guarded
/// — they run [`stop_refusal`] and refuse without `--force`. The other two are
/// not: a termination SIGNAL (issue #1109) and the header-only
/// [`crate::daemon_protocol::KIND_SHUTDOWN`] frame both drain the registry
/// unconditionally.
///
/// Issue #1109 asked whether those two should refuse as well, and the answer
/// recorded in `docs/develop/daemon-teardown-paths.md` is no: a SIGTERM is how
/// a service manager, a container runtime or a session logout asks a daemon to
/// stop, and a daemon that argues back is escalated to SIGKILL on the
/// supervisor's clock — which loses the graceful drain AND the disclosure, so it
/// is strictly worse than obeying. What those paths can do instead is SAY what
/// they are taking down, which is the half the guarded path was really
/// providing: #428's occurrence #5 needed log archaeology to establish that a
/// stray `pkill -f "daemon serve"` had stopped nine panes across three
/// dispatched units, because the shutdown line named none of them.
///
/// # Shape
///
/// One line, because it is read by `grep` after the fact rather than by a human
/// watching a terminal — the guarded path's refusal is the multi-line one, and
/// it is read live. The list is bounded by the number of live panes one deck
/// holds, and is deliberately uncapped for the same reason
/// [`format_live_orchestrations_refusal`] is: a truncated forensic list is the
/// one thing worse than no list.
///
/// `roles` is an `Option` rather than a slice so that "could not find out" and
/// "there were none" stay distinguishable. They read identically as an empty
/// slice, and the difference is the whole point of the line.
pub fn format_teardown_inventory(
    roles: Option<&[OrchestrationRoleRecord]>,
    agents: &[AgentRecord],
) -> Option<String> {
    if agents.is_empty() && roles.is_some_and(<[OrchestrationRoleRecord]>::is_empty) {
        return None;
    }
    use std::fmt::Write;
    let mut out = String::new();
    let _ = write!(out, "terminating {} managed agent(s) and ", agents.len());
    match roles {
        Some(roles) => {
            let _ = write!(
                out,
                "destroying {} orchestration role registration(s)",
                roles.len()
            );
        }
        // Greptile P1 on the first draft, and it was right. There was no `None`
        // arm: [`log_teardown_inventory`] handed this an empty slice when the
        // state lock missed its budget, so a teardown that could not find out
        // printed "destroying 0 orchestration role registration(s)" and dropped
        // the permanence sentence below. The `warn!` beside it did say
        // "UNLISTED" — one incident report contradicting another, with the wrong
        // one louder, in the contended moment the record exists for. An unknown
        // says it is unknown.
        None => {
            let _ = write!(
                out,
                "destroying an UNKNOWN number of orchestration role registration(s) \
                 (the daemon's state could not be read in time — see the line above)"
            );
        }
    }
    if !agents.is_empty() {
        let list: Vec<String> = agents.iter().map(teardown_agent_line).collect();
        let _ = write!(out, "; agents: [{}]", list.join(", "));
    }
    if let Some(roles) = roles
        && !roles.is_empty()
    {
        let list: Vec<String> = roles.iter().map(orchestration_role_line).collect();
        let _ = write!(out, "; roles: [{}]", list.join(", "));
    }
    // The same permanence sentence `format_live_orchestrations_refusal` ends on.
    // It is the part that is NOT obvious from the agent list: the processes are
    // merely stopped, while these registrations have no persistence path of any
    // kind and are gone with this process. Carried whenever roles were held OR
    // could not be read — withheld only on a confirmed empty set, where it would
    // be a false claim about what this teardown cost.
    if roles.is_none_or(|roles| !roles.is_empty()) {
        let _ = write!(
            out,
            "; role registrations are held in memory only, so any agent that survives this \
             teardown keeps running but can never delegate again"
        );
    }
    Some(out)
}

/// The budget [`log_teardown_inventory`] gives the state lock before giving up
/// on naming the orchestration roles.
///
/// The disclosure is diagnostic, so it must not be able to delay the teardown it
/// describes. Two clocks bound it, and the tighter one is ours rather than the
/// operating system's:
///
/// - **An external sender's.** On the signal path the sender is frequently a
///   service manager running its own `TimeoutStopSec`, and spending that budget
///   waiting for a lock trades a graceful drain for a `SIGKILL`. Those windows
///   are measured in tens of seconds, so they are not what sets this number.
/// - **Our own stop clients'**, which is what does. `daemon stop` sends the very
///   SIGTERM this fires on and then polls
///   [`crate::agent_pty::DAEMON_STOP_POLL_BUDGET`] for the daemon to go away,
///   and the teardown that follows this call can already spend
///   [`crate::agent_pty::AGENT_TERMINATE_GRACE`] plus
///   [`crate::agent_pty::FORCE_REAP_DEADLINE`] of it. This is charged to the
///   same window, ahead of both, so it comes out of the headroom that pays for
///   unwinding, dropping the registry, exiting, and a client that samples only
///   every 100 ms.
///
/// 200 ms is twice that sampling interval and far above any contention this
/// lock sees in practice — every other holder takes it for one snapshot — while
/// leaving the great majority of the headroom alone. The assertion below pins
/// the relationship rather than leaving it to this comment, exactly as
/// `FORCE_REAP_DEADLINE`'s own assertions do.
const TEARDOWN_INVENTORY_LOCK_BUDGET: Duration = Duration::from_millis(200);

// The arithmetic above is load-bearing, not stylistic: a disclosure that pushes
// the teardown past what `daemon stop` waits for turns a clean stop into a
// `TimedOut` (or, with `--force`, a SIGKILL mid-teardown) — and it would do it
// on the exact path the disclosure exists to serve.
const _: () = assert!(
    TEARDOWN_INVENTORY_LOCK_BUDGET.as_millis()
        + crate::agent_pty::AGENT_TERMINATE_GRACE.as_millis()
        + crate::agent_pty::FORCE_REAP_DEADLINE.as_millis()
        < crate::agent_pty::DAEMON_STOP_POLL_BUDGET.as_millis(),
    "the teardown disclosure plus the SIGTERM grace plus the reap must finish strictly inside \
     the window a stop client polls for, or naming what was destroyed is what destroyed the \
     clean stop"
);

/// Issue #1109: log what this teardown is destroying, on the paths that do not
/// refuse.
///
/// Call this BEFORE draining the registry. `AgentPtyRegistry::agent_records`
/// filters to live agents and `shutdown_all_graceful` drains the map, so after
/// the drain both halves of this inventory read empty and the disclosure is a
/// line saying nothing was lost.
///
/// `path` names which teardown produced the line (`"signal"`,
/// `"shutdown-frame"`) so a reader does not have to correlate it against the
/// line above by timestamp.
///
/// Best-effort by construction, in two ways that are named here rather than
/// left for a reader to discover in an incident.
///
/// **A state lock it cannot take inside [`TEARDOWN_INVENTORY_LOCK_BUDGET`] costs
/// the ROLE half**, and that is reported as UNKNOWN in both the `warn!` below
/// and the inventory itself — never as a zero. The agent half comes off the
/// registry's own mutex and does not depend on that read.
///
/// **The two halves are two snapshots, not one** (Greptile P1). They come from
/// different locks, and the daemon is still serving when this runs: spawn
/// admission closes only when the drain that follows latches
/// `AgentPtyRegistry::shutting_down`, so a `StartAgent` accepted in between can
/// land in one list and not the other. It is not closed, for two reasons. An
/// atomic snapshot would mean holding the state lock and the registry mutex
/// together on the teardown path, introducing a lock ordering where there is
/// none today, for a log line. And pre-latching `shutting_down` to close
/// admission first — the obvious alternative — would make the drain that
/// follows return *immediately without draining anything*, because
/// [`AgentPtyRegistry::shutdown_all_graceful`] early-returns on exactly that
/// latch: it would trade a cosmetic inconsistency in a record for every managed
/// agent losing its SIGTERM grace.
///
/// What is done instead is to order the reads so the window is as small as it
/// can be: the SLOW read (the state lock, up to the budget) goes first and the
/// fast registry read immediately after, so the gap between the two snapshots is
/// one mutex acquisition rather than the whole lock wait.
pub async fn log_teardown_inventory(
    state: &SharedState,
    registry: &AgentPtyRegistry,
    path: &'static str,
) {
    // PRD #1741: every path that drains passes here first, so this is when the
    // teardown began, which sizes telemetry's final flush.
    crate::telemetry::teardown_began(registry.telemetry(), path);
    let roles = match tokio::time::timeout(TEARDOWN_INVENTORY_LOCK_BUDGET, state.read()).await {
        Ok(guard) => Some(guard.live_orchestration_roles(registry)),
        Err(_) => {
            warn!(
                path,
                budget_ms = TEARDOWN_INVENTORY_LOCK_BUDGET.as_millis() as u64,
                "could not read daemon state within the budget; this teardown's orchestration \
                 roles are UNLISTED, which is not the same as none being at stake"
            );
            None
        }
    };
    let agents = registry.agent_records();
    if let Some(inventory) = format_teardown_inventory(roles.as_deref(), &agents) {
        warn!(
            path,
            agent_count = agents.len(),
            // `None` rather than `0` when the read timed out: a structured
            // consumer must be able to tell the two apart for the same reason
            // the message must.
            role_count = roles.as_ref().map(Vec::len),
            "{inventory}"
        );
    }
}

/// Issue #1049: the wire form of [`stop_refusal`], for
/// [`crate::daemon_protocol::AttachRequest::StopDaemon`].
///
/// A thin adapter on purpose. The *policy* is `stop_refusal` and the *wording*
/// is [`format_live_orchestrations_refusal`] / [`format_live_agents_refusal`],
/// both unchanged and both still what the CLI uses — so the wire stop and the
/// CLI stop cannot reach different verdicts or describe the same verdict
/// differently. That mattered enough to shape the function: the obvious
/// alternative, deciding the refusal again from the two slices, is how the two
/// paths would have drifted the first time either policy was touched.
///
/// `None` means nothing stands in the way of the stop.
pub fn wire_stop_refusal(
    orchestration_roles: &[OrchestrationRoleRecord],
    agent_ids: &[String],
    force: bool,
) -> Option<StopDaemonRefusal> {
    let err = stop_refusal(orchestration_roles, agent_ids, force)?;
    let summary = err.to_string();
    let (reason, message) = match &err {
        StopError::LiveOrchestrations { roles } => (
            StopRefusalReason::LiveOrchestrations,
            format_live_orchestrations_refusal(roles),
        ),
        StopError::LiveAgents { ids, .. } => (
            StopRefusalReason::LiveAgents,
            format_live_agents_refusal(ids),
        ),
        // `stop_refusal` returns only those two, and its signature is the whole
        // reason this is unreachable rather than defensive. If a third guard is
        // ever added there, this arm is what stops it reaching the wire as a
        // silent "nothing in the way" — the daemon refuses, generically, rather
        // than stopping a deck whose new guard this function did not understand.
        other => (StopRefusalReason::Unknown, format!("{other}\n")),
    };
    Some(StopDaemonRefusal {
        reason,
        roles: orchestration_roles.to_vec(),
        agent_ids: agent_ids.to_vec(),
        message,
        summary,
        forecast: Vec::new(),
    })
}

/// PRD #1790 review R10: the title both clients give a refused Stop — the
/// TUI's Stop dialog and the desktop's Stop daemon dialog (CLAUDE.md rule 22).
/// `desktop/src/lib/stopDaemon.ts` copies it, pinned by `stopDaemon.test.ts`.
pub const STOP_REFUSED_TITLE: &str = "Stop refused";

/// PRD #1790 review R10: how both clients say to stop anyway. Neither offers an
/// in-app force: the way past the refusal is the CLI's `--force`, which is the
/// same command whichever client refused. `desktop/src/lib/stopDaemon.ts`
/// copies it, pinned by `stopDaemon.test.ts`.
pub const STOP_ANYWAY_HINT: &str = "To stop anyway, run: dot-agent-deck daemon stop --force";

/// PRD #1790 reviews N5 and F3: what a stop says when the daemon did not answer
/// whether stopping is safe; [`STOP_UNCHECKED_HINT`] follows it.
pub const STOP_UNCHECKED: &str =
    "The deck could not check whether a stop is safe, so it stopped nothing.";

/// What to do about [`STOP_UNCHECKED`]. A deck that does not answer is not
/// stopped by `--force` either ([`StopError::ForceUnchecked`]), which prints the
/// command that ends its process, which only works on the computer that process
/// runs on: a remote daemon's, from the desktop (review E, PRD #2828).
pub const STOP_UNCHECKED_HINT: &str = "Try again. If the deck still does not answer, dot-agent-deck daemon stop --force prints the command that ends it; run that command on the daemon's computer.";

/// PRD #1886 audit A2: what `daemon stop --force` says when the daemon did not
/// answer whether this caller may stop it. Followed by the process's own
/// signal, which is the person's way to stop a deck that answers nothing.
pub const STOP_FORCE_UNCHECKED: &str =
    "The deck did not answer whether this caller may stop it, so --force stopped nothing.";

/// PRD #1790 review R10: a refused stop as a client shows it — the TUI's Stop
/// dialog and the desktop's Stop daemon dialog build it here, so the two show
/// the same lines for the same refusal (CLAUDE.md rule 22).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRefusalView {
    /// The daemon's one-line refusal, word for word what `dot-agent-deck
    /// daemon stop` is told.
    pub summary: String,
    /// One forecast line per agent that holds the stop up, by its name where
    /// the client knows it.
    pub agents: Vec<String>,
    /// What to do about it: [`STOP_ANYWAY_HINT`], or [`STOP_UNCHECKED_HINT`]
    /// in [`Self::unchecked`].
    pub hint: &'static str,
}

impl StopRefusalView {
    /// The view of a stop that was not sent, because the daemon did not say
    /// whether it is safe ([`StopError::Unchecked`]).
    pub fn unchecked() -> Self {
        Self {
            summary: STOP_UNCHECKED.to_string(),
            agents: Vec::new(),
            hint: STOP_UNCHECKED_HINT,
        }
    }

    /// The view of `refusal`, naming each agent from the client's `forecast`
    /// (this build's words for whether it comes back, with the reason where it
    /// has one), else from the daemon's `names` by agent id, else by its id.
    /// What would become of an agent is the client's forecast where it names
    /// the agent, else the daemon's own ([`StopDaemonRefusal::forecast`]), else
    /// "will not come back".
    pub fn from_parts(
        refusal: &StopDaemonRefusal,
        forecast: Option<&crate::auto_restore::LocalForecast>,
        names: &std::collections::HashMap<String, String>,
    ) -> Self {
        let none = crate::interrupted_work::ComesBack {
            kind: crate::interrupted_work::ComesBackKind::None,
            reason: None,
        };
        let agents = refusal
            .agent_ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let known = forecast.and_then(|f| f.agents.iter().find(|a| a.id == *id));
                let label = known
                    .and_then(|a| a.label.clone())
                    .or_else(|| names.get(id).cloned())
                    .unwrap_or_else(|| id.clone());
                let comes_back = known
                    .map(|a| a.comes_back)
                    .or_else(|| refusal.forecast.get(index).copied().flatten())
                    .filter(|c| c.kind != crate::interrupted_work::ComesBackKind::Conversation)
                    .unwrap_or(none);
                crate::interrupted_work::forecast_line(
                    &crate::untrusted_text::escape_control_and_bidi(&label),
                    Some(&comes_back),
                )
            })
            .collect();
        Self {
            summary: crate::untrusted_text::escape_control_and_bidi(&refusal.summary),
            agents,
            hint: STOP_ANYWAY_HINT,
        }
    }

    /// The view of a stop's error when it is a refusal — the daemon's own
    /// ([`StopError::Refused`]) or the one `daemon stop`'s pid path reaches for
    /// an older daemon ([`StopError::LiveAgents`],
    /// [`StopError::LiveOrchestrations`]) — and `None` for every other error,
    /// which is a failure to say as it is rather than a refusal.
    pub fn from_error(
        error: &StopError,
        forecast: Option<&crate::auto_restore::LocalForecast>,
        names: &std::collections::HashMap<String, String>,
    ) -> Option<Self> {
        let mut names = names.clone();
        let refusal = match error {
            StopError::Refused(refusal) => (**refusal).clone(),
            StopError::LiveAgents {
                ids,
                names: listed,
                forecast,
            } => {
                for (id, name) in listed {
                    names.entry(id.clone()).or_insert_with(|| name.clone());
                }
                StopDaemonRefusal {
                    reason: StopRefusalReason::LiveAgents,
                    roles: Vec::new(),
                    agent_ids: ids.clone(),
                    message: format_live_agents_refusal(&named_agents(ids, &names)),
                    summary: error.to_string(),
                    forecast: forecast.clone(),
                }
            }
            StopError::LiveOrchestrations { roles } => StopDaemonRefusal {
                reason: StopRefusalReason::LiveOrchestrations,
                roles: roles.clone(),
                agent_ids: Vec::new(),
                message: format_live_orchestrations_refusal(roles),
                summary: error.to_string(),
                forecast: Vec::new(),
            },
            _ => return None,
        };
        Some(Self::from_parts(&refusal, forecast, &names))
    }

    /// Every line the refusal is shown with, in order: the summary, each
    /// agent's line, and [`STOP_ANYWAY_HINT`].
    pub fn lines(&self) -> Vec<String> {
        std::iter::once(self.summary.clone())
            .chain(self.agents.iter().cloned())
            .chain(std::iter::once(STOP_ANYWAY_HINT.to_string()))
            .collect()
    }
}

/// How long to wait for a wire-stopped daemon to actually stop answering.
///
/// The same 5 s the PID path gives SIGTERM ([`STOP_GRACE_TIMEOUT`]), for the
/// same reason: the daemon's own drain gives each agent
/// `AGENT_TERMINATE_GRACE` before escalating, and the teardown follows.
const WIRE_STOP_CONFIRM_TIMEOUT: Duration = STOP_GRACE_TIMEOUT;

/// Gap between confirmation probes. Matches the PID path's poll cadence.
const WIRE_STOP_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Bound on the `StopDaemon` round trip itself.
///
/// The daemon answers this verb *before* it drains anything — a refusal is
/// immediate and an accept is written ahead of the teardown — so a healthy peer
/// replies in well under a second plus the transport's round trip. Ten seconds
/// is slack for a loaded host or a slow tunnel, not a budget anything is
/// expected to use. Exceeding it yields [`StopError::WireTimedOut`].
const WIRE_STOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Bound on one confirmation probe.
///
/// Tighter than the request bound because a probe is only ever a `Hello`, and
/// because several of them have to fit inside
/// [`WIRE_STOP_CONFIRM_TIMEOUT`].
const WIRE_STOP_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// How many CONSECUTIVE unreachable probes confirm the daemon is gone.
///
/// Not one. A single failed probe used to be treated as proof the daemon had
/// exited, which over a forwarded socket meant a momentary tunnel hiccup could
/// return [`WireStopOutcome::Stopped`] for a daemon that was still running
/// (Greptile P1 on PR #1113) — a **false success**, and false successes on the
/// stop path are the specific defect issue #1049 was filed about: over `ssh -L`
/// the old PID path reported "Daemon stopped gracefully (pid N)" having killed
/// the tunnel. Requiring the absence to persist across three probes costs
/// ~200 ms on the ordinary path and removes that class of report.
const WIRE_STOP_GONE_CONFIRMATIONS: u32 = 3;

/// Issue #1049: what a wire stop can end as.
///
/// Deliberately NOT [`StopOutcome`], whose two success variants both carry a
/// pid. A wire caller has no pid — that is the entire point of the verb — and
/// inventing one to reuse the type would put a number in front of an operator
/// that names nothing they can act on. `ForceKilled` has no meaning here
/// either: escalating past a graceful stop needs a signal, and a caller on
/// another machine has nothing to signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireStopOutcome {
    /// Nothing was listening. Idempotent, exactly like
    /// [`StopOutcome::NoDaemonRunning`].
    NoDaemonRunning,
    /// The daemon accepted the stop AND stopped answering within
    /// [`WIRE_STOP_CONFIRM_TIMEOUT`].
    Stopped,
    /// The daemon accepted the stop and had not demonstrably gone when the
    /// confirmation budget ran out.
    ///
    /// Not an error, and reported separately rather than as one: the daemon
    /// said yes and began its drain, which can legitimately outlast the budget
    /// with slow-exiting agents, and over a tunnel every probe carries the
    /// round trip too. What the caller must not do is *report* it as stopped —
    /// PRD #741's own cautionary case is a stop path that printed success for a
    /// daemon it had not touched.
    AcceptedNotConfirmed,
}

/// Issue #1049: stop a deck over the wire, from a client that need not be on
/// its machine.
///
/// `address` is what the caller already holds for every other request —
/// [`crate::remote_tunnel::EndpointConnection::connect_address`] — so this is
/// the same address a remote `ListAgents` goes to, and for a remote deck that is
/// the local end of an `ssh -L` tunnel.
///
/// **The whole difference from [`run_daemon_stop`] is who does the terminating.**
/// That function reads the daemon's pid off the socket with `SO_PEERCRED` and
/// signals it, which needs a kernel-level view of a peer on this machine; over a
/// tunnel the credential names the local `ssh` client, so it would signal the
/// tunnel and report the daemon stopped. Here the daemon stops itself, and
/// nothing in the path consults a pid, a credential, or a signal. That is why it
/// works remotely — and also why it is strictly weaker: there is no `--force`
/// escalation, because a caller on another machine has nothing to escalate with.
/// A wedged daemon is reported as [`WireStopOutcome::AcceptedNotConfirmed`] and
/// has to be dealt with where it runs.
///
/// **The refusal is carried, not re-derived.** The daemon runs
/// [`stop_refusal`] itself and answers with
/// [`crate::daemon_protocol::StopDaemonRefusal`], which arrives here as
/// [`StopError::Refused`] with the panes, the roles and both renderings. A
/// remote caller has no other view of that pane list, so a refusal that crossed
/// as a bare string would leave it unable to present the choice #770 exists to
/// present.
pub async fn run_daemon_stop_over_wire(
    address: &std::path::Path,
    force: bool,
) -> Result<WireStopOutcome, StopError> {
    run_daemon_stop_over_wire_with(
        address,
        force,
        WIRE_STOP_REQUEST_TIMEOUT,
        WIRE_STOP_CONFIRM_TIMEOUT,
    )
    .await
}

/// [`run_daemon_stop_over_wire`] with its two budgets spelled out.
///
/// Public because a caller with its own latency expectations has a legitimate
/// reason to choose them — a GUI that wants to surface "still stopping" sooner
/// than [`WIRE_STOP_CONFIRM_TIMEOUT`] would, say — and because the timeout and
/// confirmation behaviour has to be testable in the fast tier, where spending
/// the production 10 s and 5 s would not be acceptable. Every decision other
/// than the two budgets is shared with the wrapper, so a test through this
/// exercises the real path.
pub async fn run_daemon_stop_over_wire_with(
    address: &std::path::Path,
    force: bool,
    request_timeout: Duration,
    confirm_timeout: Duration,
) -> Result<WireStopOutcome, StopError> {
    let Some(stream) = connect_daemon(address).await? else {
        return Ok(WireStopOutcome::NoDaemonRunning);
    };

    request_wire_stop(stream, force, request_timeout).await?;

    debug!(
        target: "daemon_stop",
        path = %address.display(),
        force,
        "daemon acknowledged stop-daemon; confirming it stops answering"
    );
    if poll_daemon_gone_over_wire(address, confirm_timeout).await {
        Ok(WireStopOutcome::Stopped)
    } else {
        Ok(WireStopOutcome::AcceptedNotConfirmed)
    }
}

/// PR #2646 audit A7: what [`stop_daemon_checked`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckedStop {
    /// The daemon guards its own stop and was asked to stop with
    /// `StopDaemon` ([`WireStopOutcome`]), or no daemon was there.
    Wire(WireStopOutcome),
    /// The daemon does not guard its stop, and was sent the unguarded
    /// shutdown frame, as `legacy` asked.
    Shutdown,
    /// The daemon does not guard its stop, and nothing was sent.
    Unguarded,
}

/// PR #2646 audit A7: stop the daemon at `address` after asking it whether
/// it guards its own stop, with the question and the stop sent to that one
/// daemon: on the connection its `Hello` was answered on, when it serves a
/// follow-on request ([`crate::daemon_protocol::CAP_HELLO_FOLLOW_ON`]).
/// A daemon that serves none takes one request per connection, so nothing
/// but the kernel's peer pid ties a new connection to the process that
/// answered (PR #2646 audit N4): only at a local address (`presence`), where
/// a second connection's own `Hello` must name the process the first did
/// and the connection that carries the stop must have the same peer as both.
/// A remote one is sent nothing ([`StopError::Unchecked`]): over a forwarded
/// socket the peer is the local `ssh` process, which says nothing of the
/// daemon behind it ([`crate::platform::peercred`]).
/// A daemon that guards its stop gets `StopDaemon { force }`; one that does
/// not gets the unguarded shutdown frame when `legacy` asks for it, and
/// nothing otherwise ([`CheckedStop::Unguarded`]). A daemon that does not
/// answer the question is sent nothing ([`StopError::Unchecked`]).
///
/// `expected`, when given, is the daemon process the caller means
/// ([`crate::daemon_client::Incarnation`]): a daemon whose `Hello` names
/// another one, or none, is sent nothing, whichever connection asked it.
pub async fn stop_daemon_checked(
    address: &std::path::Path,
    presence: crate::platform::ipc::EndpointPresence,
    force: bool,
    legacy: bool,
    expected: Option<&crate::daemon_client::Incarnation>,
) -> Result<CheckedStop, StopError> {
    stop_daemon_checked_with(
        address,
        presence,
        force,
        legacy,
        expected,
        WIRE_STOP_REQUEST_TIMEOUT,
        WIRE_STOP_CONFIRM_TIMEOUT,
    )
    .await
}

/// [`stop_daemon_checked`] with its two budgets spelled out.
pub async fn stop_daemon_checked_with(
    address: &std::path::Path,
    presence: crate::platform::ipc::EndpointPresence,
    force: bool,
    legacy: bool,
    expected: Option<&crate::daemon_client::Incarnation>,
    request_timeout: Duration,
    confirm_timeout: Duration,
) -> Result<CheckedStop, StopError> {
    let Some(stream) = connect_daemon(address).await? else {
        return Ok(CheckedStop::Wire(WireStopOutcome::NoDaemonRunning));
    };
    let probed = peer_pid(&stream).ok();
    let (mut rd, mut wr) = stream.into_split();
    let resp = ask_hello(&mut rd, &mut wr, request_timeout).await?;
    let named = crate::daemon_client::Incarnation::of_hello(&resp);
    if let Some(expected) = expected
        && !expected.same_process(&named)
    {
        return Err(unchecked(TOOK_OVER.into()));
    }
    let capabilities = resp.capabilities.as_deref();
    let guarded = supports_wire_stop(capabilities);
    if !guarded && !legacy {
        return Ok(CheckedStop::Unguarded);
    }
    let follow_on = capabilities.is_some_and(|caps| {
        caps.iter()
            .any(|c| c == crate::daemon_protocol::CAP_HELLO_FOLLOW_ON)
    });
    if !follow_on {
        // An older daemon closed this connection after its reply: the next
        // one must reach the process that answered, which only a local peer
        // pid can say (audit N4).
        drop((rd, wr));
        if presence == crate::platform::ipc::EndpointPresence::Elsewhere {
            return Err(unchecked(ONE_REQUEST_REMOTE.into()));
        }
        let Some(probed) = probed else {
            return Err(unchecked(TOOK_OVER.into()));
        };
        // Its own `Hello` first: it must name the process the first did.
        let Some(stream) = connect_to(address, probed).await? else {
            return Ok(CheckedStop::Wire(WireStopOutcome::NoDaemonRunning));
        };
        let (mut again_rd, mut again_wr) = stream.into_split();
        let again = crate::daemon_client::Incarnation::of_hello(
            &ask_hello(&mut again_rd, &mut again_wr, request_timeout).await?,
        );
        if again.as_deref() != named.as_deref()
            || expected.is_some_and(|expected| !expected.same_process(&again))
        {
            return Err(unchecked(TOOK_OVER.into()));
        }
        drop((again_rd, again_wr));
        let Some(stream) = connect_to(address, probed).await? else {
            return Ok(CheckedStop::Wire(WireStopOutcome::NoDaemonRunning));
        };
        (rd, wr) = stream.into_split();
    }
    if !guarded {
        return crate::daemon_client::shutdown_over(&mut rd, &mut wr)
            .await
            .map(|()| CheckedStop::Shutdown)
            .map_err(|e| StopError::WireRejected(e.to_string()));
    }
    request_wire_stop_on(&mut rd, &mut wr, force, request_timeout).await?;
    drop((rd, wr));
    Ok(CheckedStop::Wire(
        if poll_daemon_gone_over_wire(address, confirm_timeout).await {
            WireStopOutcome::Stopped
        } else {
            WireStopOutcome::AcceptedNotConfirmed
        },
    ))
}

/// How long each question of [`stop_daemon_through`] may take. Every one of
/// them starts its own ssh, so a login is part of it.
const PROXY_STOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// How long [`stop_daemon_through`] waits to see the daemon gone. Longer than
/// [`WIRE_STOP_CONFIRM_TIMEOUT`] by the logins its checks make.
const PROXY_STOP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(20);

/// [`stop_daemon_checked`] for a daemon reached through `daemon proxy-stdio`
/// (PRD #2829), with the same rules: the question and the stop go to one
/// daemon on one connection, one that serves no follow-on is sent nothing, and
/// so is one that is not the process `expected` names.
///
/// Each connection starts its own relay on the host, which says whether
/// anything listens there. So "gone" needs no guess from a dropped
/// connection: a lost network is an ssh failure and never reads as a stop.
pub async fn stop_daemon_through(
    proxy: &crate::proxy_transport::ProxyConnector,
    force: bool,
    legacy: bool,
    expected: Option<&crate::daemon_client::Incarnation>,
) -> Result<CheckedStop, StopError> {
    let (mut rd, mut wr) = proxy
        .connect()
        .await
        .map_err(|e| unchecked(e.to_string()))?;
    let resp = ask_hello(&mut rd, &mut wr, PROXY_STOP_REQUEST_TIMEOUT).await?;
    let named = crate::daemon_client::Incarnation::of_hello(&resp);
    if expected.is_some_and(|expected| !expected.same_process(&named)) {
        return Err(unchecked(TOOK_OVER.into()));
    }
    let capabilities = resp.capabilities.as_deref();
    let guarded = supports_wire_stop(capabilities);
    if !guarded && !legacy {
        return Ok(CheckedStop::Unguarded);
    }
    let follow_on = capabilities.is_some_and(|caps| {
        caps.iter()
            .any(|c| c == crate::daemon_protocol::CAP_HELLO_FOLLOW_ON)
    });
    if !follow_on {
        return Err(unchecked(ONE_REQUEST_REMOTE.into()));
    }
    if !guarded {
        return crate::daemon_client::shutdown_over(&mut rd, &mut wr)
            .await
            .map(|()| CheckedStop::Shutdown)
            .map_err(|e| StopError::WireRejected(e.to_string()));
    }
    request_wire_stop_on(&mut rd, &mut wr, force, PROXY_STOP_REQUEST_TIMEOUT).await?;
    drop((rd, wr));
    let gone = tokio::time::timeout(PROXY_STOP_CONFIRM_TIMEOUT, async {
        let mut nothing_there = 0u32;
        while nothing_there < WIRE_STOP_GONE_CONFIRMATIONS {
            tokio::time::sleep(WIRE_STOP_POLL_INTERVAL).await;
            nothing_there = match nothing_listens(proxy).await {
                true => nothing_there + 1,
                false => 0,
            };
        }
    })
    .await
    .is_ok();
    Ok(CheckedStop::Wire(if gone {
        WireStopOutcome::Stopped
    } else {
        WireStopOutcome::AcceptedNotConfirmed
    }))
}

/// Whether the host itself said that no daemon answers at its endpoint.
async fn nothing_listens(proxy: &crate::proxy_transport::ProxyConnector) -> bool {
    let Ok((mut rd, mut wr)) = proxy.connect().await else {
        return false;
    };
    let hello = AttachRequest::Hello {
        client_version: crate::daemon_protocol::PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: false,
    };
    matches!(
        issue_command(&mut rd, &mut wr, &hello).await,
        Err(crate::daemon_client::ClientError::Io(error))
            if error.kind() == io::ErrorKind::ConnectionRefused
    )
}

/// Why a remote daemon that serves one request per connection is not stopped.
const ONE_REQUEST_REMOTE: &str = "the remote daemon serves one request per connection, so the one that answered could not be told from one that replaced it";

/// Why a stop was not sent to a daemon that may not be the one asked.
const TOOK_OVER: &str = "another daemon took over while the stop was being decided";

/// Ask `Hello` (with `follow_on`) on a connection already split; a reply
/// that does not come, or is not a good one, is [`StopError::Unchecked`].
async fn ask_hello<R: tokio::io::AsyncRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
    rd: &mut R,
    wr: &mut W,
    request_timeout: Duration,
) -> Result<crate::daemon_protocol::AttachResponse, StopError> {
    let hello = AttachRequest::Hello {
        client_version: crate::daemon_protocol::PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: true,
    };
    let resp = tokio::time::timeout(request_timeout, issue_command(rd, wr, &hello))
        .await
        .map_err(|_| unchecked("the daemon did not answer the capability query".into()))?
        .map_err(|e| unchecked(e.to_string()))?;
    if !resp.ok {
        return Err(unchecked(resp.error.unwrap_or_default()));
    }
    Ok(resp)
}

/// A new connection to `address` whose peer is process `pid`: `None` when
/// no daemon is there, [`StopError::Unchecked`] when another process is.
async fn connect_to(address: &std::path::Path, pid: u32) -> Result<Option<IpcStream>, StopError> {
    let Some(stream) = connect_daemon(address).await? else {
        return Ok(None);
    };
    match peer_pid(&stream).ok() {
        Some(now) if now == pid => Ok(Some(stream)),
        _ => Err(unchecked(TOOK_OVER.into())),
    }
}

/// Send `StopDaemon` on `stream`; `Ok` once the daemon accepted it.
async fn request_wire_stop(
    stream: IpcStream,
    force: bool,
    request_timeout: Duration,
) -> Result<(), StopError> {
    let (mut rd, mut wr) = stream.into_split();
    request_wire_stop_on(&mut rd, &mut wr, force, request_timeout).await
}

/// [`request_wire_stop`] on a connection already split.
async fn request_wire_stop_on<R: tokio::io::AsyncRead + Unpin, W: tokio::io::AsyncWrite + Unpin>(
    rd: &mut R,
    wr: &mut W,
    force: bool,
    request_timeout: Duration,
) -> Result<(), StopError> {
    // Bounded: `issue_command` has no timeout of its own, and over a forwarded
    // socket a stalled upstream yields a connection that is open and silent
    // forever. See `StopError::WireTimedOut`.
    let resp = match tokio::time::timeout(
        request_timeout,
        issue_command(rd, wr, &AttachRequest::StopDaemon { force }),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => return Err(StopError::WireRejected(e.to_string())),
        Err(_) => return Err(StopError::WireTimedOut),
    };

    if !resp.ok {
        // The structured refusal when the daemon sent one; otherwise whatever it
        // said, which for a daemon predating the verb is serde's `unknown
        // variant` — see `StopError::WireRejected`.
        return Err(match resp.stop_refusal {
            Some(refusal) => StopError::Refused(Box::new(refusal)),
            None if resp
                .error
                .as_deref()
                .is_some_and(|e| e.starts_with(AGENT_REFUSAL_PREFIX)) =>
            {
                StopError::AgentRefused(resp.error.unwrap_or_default())
            }
            None => StopError::WireRejected(
                resp.error
                    .unwrap_or_else(|| "stop-daemon failed with no reason given".into()),
            ),
        });
    }
    Ok(())
}

/// How every sentence the daemon refuses an agent caller with starts (design
/// 3.2, 7.3).
const AGENT_REFUSAL_PREFIX: &str = "Refused: ";

/// What one confirmation probe established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    /// The daemon answered. It is still up.
    Answered,
    /// Nothing is there: the connect was refused, or the connection produced an
    /// EOF or transport error instead of a reply. Over `ssh -L` a dead remote
    /// daemon looks exactly like this — the tunnel accepts, then the forward
    /// collapses — which is why this and not `Stalled` is the evidence of death.
    Unreachable,
    /// The connection is open and silent: no reply, and no EOF either, within
    /// [`WIRE_STOP_PROBE_TIMEOUT`].
    ///
    /// **Deliberately not evidence of death.** A daemon that exits closes its
    /// socket, so its peer sees EOF rather than silence; silence is a peer that
    /// is stalled or a forward that is wedged. Counting it as gone is how a hung
    /// tunnel would be reported as a successful stop.
    Stalled,
}

/// Poll until `address` has demonstrably stopped answering, or `budget` elapses.
///
/// **Not** `build_version_handshake`'s `poll_daemon_gone`, and the difference is
/// the point. That one short-circuits on the endpoint's filesystem presence,
/// which its own comment scopes to a local endpoint — for a remote deck the
/// socket being polled belongs to the *tunnel*, so presence says nothing about
/// the daemon. A connect is no better for the same reason: `ssh -L` keeps
/// accepting locally after the remote daemon has gone, and only the forward
/// behind it fails.
///
/// So this spends a real round trip, and requires
/// [`WIRE_STOP_GONE_CONFIRMATIONS`] CONSECUTIVE unreachable probes before it
/// says gone. Anything else — an answer, or a stall — resets the count, so a
/// momentary hiccup cannot be reported as a completed stop.
async fn poll_daemon_gone_over_wire(address: &std::path::Path, budget: Duration) -> bool {
    let start = std::time::Instant::now();
    let mut consecutive_unreachable = 0u32;
    loop {
        match probe_daemon(address).await {
            Probe::Unreachable => {
                consecutive_unreachable += 1;
                if consecutive_unreachable >= WIRE_STOP_GONE_CONFIRMATIONS {
                    return true;
                }
            }
            // Both reset. `Answered` is proof it is up; `Stalled` proves nothing
            // either way, and treating "proves nothing" as progress toward "gone"
            // is exactly the false success this counter exists to stop.
            Probe::Answered | Probe::Stalled => consecutive_unreachable = 0,
        }
        if start.elapsed() >= budget {
            return false;
        }
        tokio::time::sleep(WIRE_STOP_POLL_INTERVAL).await;
    }
}

/// One `Hello` round trip, classified. `Hello` is the cheapest request every
/// daemon answers and it mutates nothing.
async fn probe_daemon(address: &std::path::Path) -> Probe {
    let Ok(stream) = IpcStream::connect(address).await else {
        return Probe::Unreachable;
    };
    let (mut rd, mut wr) = stream.into_split();
    let req = AttachRequest::Hello {
        client_version: crate::daemon_protocol::PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: false,
    };
    match tokio::time::timeout(
        WIRE_STOP_PROBE_TIMEOUT,
        issue_command(&mut rd, &mut wr, &req),
    )
    .await
    {
        Ok(Ok(_)) => Probe::Answered,
        // An EOF or transport error on an established connection is what a dead
        // daemon behind a live tunnel looks like.
        Ok(Err(_)) => Probe::Unreachable,
        Err(_) => Probe::Stalled,
    }
}

/// Why this process must not stop the daemon `pid` in order to start the next
/// one itself, or `None` where it may (PRD #2828).
///
/// On Windows every process in a pane ends with the daemon
/// ([`crate::platform::proc::AgentProcessGroup`]), so a TUI or a desktop app
/// started in one would be gone before it started a daemon, and the deck left
/// without one. A restart the daemon carries out itself is not affected: there
/// the old daemon starts the new one. `None` on Unix, and where the process
/// tree cannot be read.
pub(crate) fn would_end_with_daemon(pid: u32) -> Option<&'static str> {
    let inside = cfg!(windows)
        && crate::platform::proc::descends_from(std::process::id(), pid) == Some(true);
    inside.then_some(
        "Nothing was stopped: this program runs in a pane of the deck it would restart, and \
         would end with it before it could start the new daemon. Run it from a terminal outside \
         the deck instead.",
    )
}

/// `daemon restart`: PRD #103 M3.3 — same logic as `daemon stop`. The
/// next TUI invocation lazy-spawns a fresh daemon (PRD #93). This is
/// intentionally a thin wrapper rather than a stop-then-spawn flow,
/// because spawning a daemon out of `daemon restart` would either
/// race the next TUI's `ensure_external_daemon_or_die` (two daemons
/// trying to bind under flock) or require duplicating the lazy-spawn
/// machinery here.
pub async fn run_daemon_restart(
    endpoint: &LocalEndpoint,
    force: bool,
) -> Result<StopOutcome, StopError> {
    run_daemon_stop(endpoint, force).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PRD #2828: `daemon stop` against a pipe Windows does not let it open,
    /// as an administrator's deck's is to an ordinary program, says who can
    /// stop it rather than the bare error code. Forced or not.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_deck_that_refuses_this_user_is_explained() {
        let pipe = std::path::PathBuf::from(format!(
            r"\\.\pipe\dot-agent-deck-stop-refused-{}",
            std::process::id()
        ));
        let _server = crate::platform::ipc::pipe_nobody_may_open(&pipe).expect("the pipe");
        let endpoint = LocalEndpoint::at(pipe);
        for force in [false, true] {
            let refused = run_daemon_stop(&endpoint, force).await.unwrap_err();
            let message = refused.to_string();
            assert!(
                message.contains("Windows refused access to the deck")
                    && message.contains("another user"),
                "{message}"
            );
            assert!(!message.contains("os error"), "{message}");
        }
    }

    #[test]
    fn live_agents_error_message_mentions_force_flag() {
        // Pin the user-visible refusal message so the M4.x tests
        // and docs can rely on it. The exact phrasing surfaces in
        // run_daemon_stop_cli's eprintln; keep this in sync.
        let err = StopError::LiveAgents {
            ids: vec!["a".into(), "b".into()],
            names: Default::default(),
            forecast: Vec::new(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains("--force"),
            "live-agents refusal must mention --force, got: {msg:?}"
        );
        assert!(
            msg.contains("2 managed agent(s) running"),
            "live-agents refusal must include the count, got: {msg:?}"
        );
    }

    fn role(pane_id: &str, name: &str, is_orchestrator: bool) -> OrchestrationRoleRecord {
        OrchestrationRoleRecord {
            pane_id: pane_id.to_string(),
            role: name.to_string(),
            orchestration: "issue-work".to_string(),
            is_orchestrator,
        }
    }

    /// A live `AgentRecord` as [`AgentPtyRegistry::agent_records`] yields one,
    /// with only the four fields [`teardown_agent_line`] reads carrying values.
    /// Built exhaustively rather than through serde so a new field forces a
    /// deliberate look at whether the teardown inventory should name it.
    fn agent(id: &str, pane: Option<&str>, label: Option<&str>, cwd: Option<&str>) -> AgentRecord {
        AgentRecord {
            input_held: None,
            input_discarded: None,
            project_config_exists: None,
            restore_warning: None,
            id: id.to_string(),
            pane_id_env: pane.map(str::to_string),
            display_name: label.map(str::to_string),
            cwd: cwd.map(str::to_string),
            tab_membership: None,
            agent_type: None,
            rows: 24,
            cols: 80,
            live: None,
            spawned_at_ms: None,
            cli_name: None,
            crashed: None,
            orchestrator_context_path: None,
            authoring_kind: None,
            inbox: None,
        }
    }

    /// Issue #1109: the disclosure the UNGUARDED teardown paths emit. It is the
    /// whole deliverable of that issue — the signal path and `KIND_SHUTDOWN`
    /// keep destroying what they destroy, and what changed is that they now say
    /// what it was — so it must name every pane, every role, and the permanence.
    #[test]
    fn teardown_inventory_names_every_agent_every_role_and_the_permanence() {
        let roles = vec![
            role("sched-issue-work-1-r0", "orchestrator", true),
            role("sched-issue-work-1-r1", "coder", false),
        ];
        let agents = vec![
            agent(
                "12",
                Some("sched-issue-work-1-r0"),
                Some("orchestrator"),
                Some("/home/u/code/repo"),
            ),
            agent(
                "13",
                Some("sched-issue-work-1-r1"),
                Some("coder"),
                Some("/home/u/code/repo-worker"),
            ),
        ];
        let msg = format_teardown_inventory(Some(&roles), &agents)
            .expect("a daemon with live agents and roles has something to disclose");
        for expected in [
            "terminating 2 managed agent(s)",
            "destroying 2 orchestration role registration(s)",
            "12",
            "13",
            "sched-issue-work-1-r0",
            "sched-issue-work-1-r1",
            "label=orchestrator",
            "label=coder",
            "/home/u/code/repo-worker",
            "(orchestrator)",
            "[issue-work]",
        ] {
            assert!(
                msg.contains(expected),
                "inventory must name {expected:?}, got: {msg:?}"
            );
        }
        assert!(
            msg.contains("can never delegate again"),
            "the inventory must carry the same permanence sentence the #770 \
             refusal carries — the processes are merely stopped, the role \
             registrations are gone for good; got: {msg:?}"
        );
        assert!(
            !msg.contains('\n'),
            "the inventory is grepped out of a log after the fact, so it must be \
             ONE line; got: {msg:?}"
        );
    }

    /// The inventory and the #770 refusal describe the same registration, and a
    /// reader correlating a refusal with a log line should not have to notice a
    /// drift. Pinned by rendering both from one role set and requiring the
    /// refusal's own per-role rendering to appear verbatim inside the inventory.
    #[test]
    fn teardown_inventory_renders_roles_exactly_as_the_refusal_does() {
        let roles = vec![role("sched-issue-work-1-r0", "orchestrator", true)];
        let line = orchestration_role_line(&roles[0]);
        assert!(
            format_live_orchestrations_refusal(&roles).contains(&line),
            "the refusal must render the role through the shared helper"
        );
        assert!(
            format_teardown_inventory(Some(&roles), &[])
                .expect("roles alone are worth disclosing")
                .contains(&line),
            "the inventory must render the role through the same helper"
        );
    }

    /// An idle daemon discloses nothing: a teardown that destroys no agent and
    /// no registration has nothing to say, and a line saying so on every clean
    /// `daemon stop` is noise that trains readers to skip the one that matters.
    #[test]
    fn teardown_inventory_is_absent_when_nothing_is_at_stake() {
        assert!(format_teardown_inventory(Some(&[]), &[]).is_none());
    }

    /// Greptile P1 on PR #1161: a state read that misses its budget must report
    /// the role inventory as UNKNOWN, never as zero. The first draft handed this
    /// an empty slice, so a contended lock printed "destroying 0 orchestration
    /// role registration(s)" and dropped the permanence sentence — a confident
    /// zero over an unknown, in the one record an incident has to rely on.
    #[test]
    fn teardown_inventory_reports_an_unreadable_role_map_as_unknown_not_zero() {
        let agents = vec![agent("12", Some("sched-issue-work-1-r0"), None, None)];
        let msg = format_teardown_inventory(None, &agents)
            .expect("an unreadable role map is precisely when the record matters");
        assert!(
            msg.contains("UNKNOWN number of orchestration role registration(s)"),
            "an unread role map must say so, got: {msg:?}"
        );
        assert!(
            !msg.contains("destroying 0 "),
            "reporting an unknown as a zero is the defect this test exists for, got: {msg:?}"
        );
        assert!(
            msg.contains("can never delegate again"),
            "the permanence sentence is carried when roles MIGHT have been held — \
             withholding it here would understate an unknown, got: {msg:?}"
        );
    }

    /// The other side of the same rule: a role map that WAS read and was empty
    /// must not carry the permanence sentence, or every clean single-agent stop
    /// claims a loss it did not cause.
    /// Scenario: an agent whose working directory carries a newline, a CR, an
    /// ESC and a bidi override, and runs far past any real path, is named in
    /// the teardown line on one line with each of those escaped and the path
    /// bounded — and its agent and pane ids exactly as they were.
    #[test]
    fn teardown_line_escapes_and_bounds_each_producer_value() {
        let hostile =
            String::from("/home/u/repo\nINFO forged line\r\u{1b}[2J\u{202e}") + &"x".repeat(2000);
        let line = teardown_agent_line(&agent("42", Some("pane-7"), None, Some(&hostile)));
        assert!(line.starts_with("42 pane=pane-7 label=- cwd="), "{line}");
        for raw in ['\n', '\r', '\u{1b}', '\u{202e}'] {
            assert!(!line.contains(raw), "{raw:?} must be escaped: {line:?}");
        }
        assert!(line.contains("repo\\nINFO"), "{line}");
        assert!(
            line.chars().count() < MAX_LOGGED_PATH_CHARS + 200,
            "the path is bounded: {} chars",
            line.chars().count()
        );
    }

    #[test]
    fn teardown_inventory_distinguishes_an_unknown_role_map_from_an_empty_one() {
        let agents = vec![agent("12", Some("pane-12"), None, None)];
        let unknown = format_teardown_inventory(None, &agents).expect("unknown discloses");
        let empty = format_teardown_inventory(Some(&[]), &agents).expect("empty discloses");
        assert_ne!(
            unknown, empty,
            "\"could not find out\" and \"there were none\" must not render the same"
        );
        assert!(empty.contains("destroying 0 orchestration role registration(s)"));
        assert!(!empty.contains("can never delegate again"));
    }

    /// The half that is reachable on its own: `live_orchestration_roles`
    /// filters to panes with a live agent, so roles imply agents — but agents
    /// do NOT imply roles. An ordinary single-agent deck must still be named,
    /// and must NOT be told its registrations are gone for good when it held
    /// none.
    #[test]
    fn teardown_inventory_without_roles_names_the_agents_and_claims_no_role_loss() {
        let agents = vec![agent("7", Some("pane-7"), None, None)];
        let msg =
            format_teardown_inventory(Some(&[]), &agents).expect("a live agent is worth naming");
        assert!(
            msg.contains("terminating 1 managed agent(s)")
                && msg.contains("destroying 0 orchestration role registration(s)")
                && msg.contains("pane=pane-7"),
            "got: {msg:?}"
        );
        assert!(
            !msg.contains("can never delegate again"),
            "the permanence sentence is about role registrations; with none held \
             it would be a false claim about what this teardown cost, got: {msg:?}"
        );
        assert!(
            msg.contains("label=-") && msg.contains("cwd=-"),
            "an unlabelled agent must still render a total entry rather than a \
             ragged one, got: {msg:?}"
        );
    }

    /// Issue #770: the force matrix, over the pure policy so no socket (and no
    /// SIGTERM at our own pid) is involved. Orchestration roles refuse ahead of
    /// managed agents when both are present, and `--force` clears both.
    #[test]
    fn stop_refusal_covers_the_force_matrix() {
        let roles = vec![role("sched-issue-work-1-r0", "orchestrator", true)];
        let agents = vec!["7".to_string()];

        assert!(
            matches!(
                stop_refusal(&roles, &[], false),
                Some(StopError::LiveOrchestrations { .. })
            ),
            "live roles alone must refuse"
        );
        assert!(
            matches!(
                stop_refusal(&[], &agents, false),
                Some(StopError::LiveAgents { .. })
            ),
            "the pre-existing agent guard is unchanged"
        );
        assert!(
            matches!(
                stop_refusal(&roles, &agents, false),
                Some(StopError::LiveOrchestrations { .. })
            ),
            "with both present the orchestration refusal wins — it is the one \
             that says the survivors are stranded, not merely killed"
        );
        assert!(
            stop_refusal(&roles, &agents, true).is_none(),
            "--force must clear both guards"
        );
        assert!(
            stop_refusal(&[], &[], false).is_none(),
            "an idle daemon stops with no refusal"
        );
    }

    /// Issue #770: the refusal a human actually reads. It must name every role
    /// (so the operator can see WHAT is at stake, not just how many), mark the
    /// orchestrator, say that the loss is permanent rather than a kill, and
    /// point at `--force`.
    #[test]
    fn live_orchestrations_refusal_names_the_roles_and_the_permanence() {
        let roles = vec![
            role("sched-issue-work-1-r0", "orchestrator", true),
            role("sched-issue-work-1-r1", "coder", false),
        ];
        let msg = format_live_orchestrations_refusal(&roles);
        assert!(
            msg.contains("2 live orchestration role(s)"),
            "must include the count, got: {msg:?}"
        );
        for expected in [
            "sched-issue-work-1-r0",
            "orchestrator",
            "(orchestrator)",
            "sched-issue-work-1-r1",
            "coder",
            "[issue-work]",
        ] {
            assert!(
                msg.contains(expected),
                "refusal must name {expected:?}, got: {msg:?}"
            );
        }
        assert!(
            msg.contains("can never delegate again"),
            "the refusal must say the consequence is permanent loss of \
             delegation, not just termination, got: {msg:?}"
        );
        assert!(
            msg.contains("--force"),
            "must point at the override, got: {msg:?}"
        );
        assert!(
            msg.ends_with('\n'),
            "callers eprint! this directly, so it must end in a newline"
        );
        // And the single-line `Display` form used by the generic error arm.
        assert!(
            StopError::LiveOrchestrations { roles }
                .to_string()
                .contains("--force")
        );
    }

    /// Issue #1049: the wire refusal is the CLI refusal, not a second opinion.
    /// If these ever diverge, a deck is safe to stop from one path and not the
    /// other — the single worst outcome for a guard that exists to be trusted.
    /// Scenario (PRD #1790 review R10): a refusal whose agents the client has
    /// no forecast for says what would become of each from the daemon's own
    /// forecast, reason included; an agent the daemon could not tell about
    /// reads "will not come back"; and the lines end with the CLI's way to
    /// stop anyway, which is how both clients show it.
    #[test]
    fn a_refusal_view_names_each_agent_with_the_daemons_forecast() {
        use crate::interrupted_work::{
            ComesBack, FORECAST_NONE, FORECAST_START_OVER, RestoreReason, restore_reason_sentence,
        };
        let refusal = StopDaemonRefusal {
            reason: StopRefusalReason::LiveAgents,
            roles: Vec::new(),
            agent_ids: vec!["3".into(), "4".into(), "5".into()],
            message: "daemon has 3 managed agent(s) running:\n".into(),
            summary: "daemon has 3 managed agent(s) running; pass --force to terminate them".into(),
            forecast: vec![
                Some(ComesBack::start_over(RestoreReason::AgentCannotResume)),
                None,
                Some(ComesBack::conversation()),
            ],
        };
        let names = std::collections::HashMap::from([("3".to_string(), "coder".to_string())]);
        let view = StopRefusalView::from_parts(&refusal, None, &names);
        assert_eq!(
            view.lines(),
            vec![
                refusal.summary.clone(),
                format!(
                    "coder — {FORECAST_START_OVER}. {}",
                    restore_reason_sentence(RestoreReason::AgentCannotResume)
                ),
                format!("4 — {FORECAST_NONE}"),
                format!("5 — {FORECAST_NONE}"),
                STOP_ANYWAY_HINT.to_string(),
            ]
        );
    }

    /// Scenario (PRD #1790 review R10): an older daemon's refusal, reached by
    /// the pid path, is shown the same way — its sentence, its agents, the
    /// CLI's way to stop anyway — and an error that is not a refusal is not
    /// turned into one.
    #[test]
    fn a_pid_path_refusal_is_shown_as_a_refusal_and_nothing_else_is() {
        let names = std::collections::HashMap::new();
        let error = StopError::LiveAgents {
            ids: vec!["9".into()],
            names: Default::default(),
            forecast: Vec::new(),
        };
        let view = StopRefusalView::from_error(&error, None, &names).expect("a refusal");
        assert_eq!(view.summary, error.to_string());
        assert_eq!(
            view.agents,
            vec![format!("9 — {}", crate::interrupted_work::FORECAST_NONE)]
        );
        assert_eq!(
            view.lines().last().map(String::as_str),
            Some(STOP_ANYWAY_HINT)
        );
        let roles = StopError::LiveOrchestrations {
            roles: vec![role("sched-1", "orchestrator", true)],
        };
        let view = StopRefusalView::from_error(&roles, None, &names).expect("a refusal");
        assert!(view.agents.is_empty());
        assert!(
            StopRefusalView::from_error(&StopError::TimedOut { pid: 1 }, None, &names).is_none()
        );
    }

    #[test]
    fn wire_stop_refusal_agrees_with_the_cli_refusal() {
        let roles = vec![role("sched-issue-work-1-r0", "orchestrator", true)];
        let agents = vec!["7".to_string()];

        for (rs, ids) in [
            (roles.clone(), vec![]),
            (vec![], agents.clone()),
            (roles.clone(), agents.clone()),
            (vec![], vec![]),
        ] {
            for force in [false, true] {
                assert_eq!(
                    stop_refusal(&rs, &ids, force).is_some(),
                    wire_stop_refusal(&rs, &ids, force).is_some(),
                    "the wire and CLI paths must agree on WHETHER to refuse                      (roles={}, agents={}, force={force})",
                    rs.len(),
                    ids.len()
                );
            }
        }

        // …and on WHICH guard, including the ordering when both apply.
        let both = wire_stop_refusal(&roles, &agents, false).expect("both guards apply");
        assert_eq!(
            both.reason,
            StopRefusalReason::LiveOrchestrations,
            "with both present the orchestration refusal wins on the wire too — it is the one              that says the survivors are STRANDED, not merely killed"
        );
        assert_eq!(
            both.message,
            format_live_orchestrations_refusal(&roles),
            "one rendering, shared with the CLI"
        );
        assert_eq!(
            both.summary,
            StopError::LiveOrchestrations {
                roles: roles.clone()
            }
            .to_string(),
            "the one-line form is StopError's Display, so the wire and the terminal say the              same sentence"
        );
        // Both lists cross regardless of which guard tripped: a caller
        // presenting the orchestration refusal still wants to know how many
        // agents go down with it.
        assert_eq!(both.roles, roles);
        assert_eq!(both.agent_ids, agents);

        let agents_only = wire_stop_refusal(&[], &agents, false).expect("agents guard applies");
        assert_eq!(agents_only.reason, StopRefusalReason::LiveAgents);
        assert_eq!(
            agents_only.message,
            format_live_agents_refusal(&agents),
            "the agents refusal keeps its own wording"
        );
        assert!(
            agents_only.roles.is_empty(),
            "no roles registered, so none may be claimed"
        );
    }

    /// Issue #1049: a withheld capability set means "withhold", never
    /// "everything". Getting this backwards would have a remote client send a
    /// verb an old daemon answers with `unknown variant`, and report the
    /// resulting error as though the deck had refused.
    #[test]
    fn wire_stop_capability_is_read_conservatively() {
        assert!(
            !supports_wire_stop(None),
            "a daemon that advertises nothing cannot be assumed to speak this verb"
        );
        assert!(
            !supports_wire_stop(Some(&[])),
            "an empty set is an explicit no"
        );
        assert!(!supports_wire_stop(Some(&["list-projects".to_string()])));
        assert!(supports_wire_stop(Some(&[
            "list-projects".to_string(),
            CAP_STOP_DAEMON.to_string(),
        ])));
        // The advertised set must actually contain it, or the check above is
        // pinning a string no daemon sends.
        assert!(
            crate::daemon_protocol::DAEMON_CAPABILITIES.contains(&CAP_STOP_DAEMON),
            "this build must advertise the verb it answers"
        );
    }

    /// Issue #1049: the refusal survives a serde round trip with its structure
    /// intact. It crosses a socket in production, and a remote caller has no
    /// other view of the panes it names.
    #[test]
    fn wire_stop_refusal_round_trips_over_serde() {
        let roles = vec![
            role("sched-issue-work-1-r0", "orchestrator", true),
            role("sched-issue-work-1-r1", "coder", false),
        ];
        let refusal = wire_stop_refusal(&roles, &["7".to_string()], false).expect("refusal");
        let wire = serde_json::to_string(&refusal).expect("serialize");
        let back: StopDaemonRefusal = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(back, refusal);

        // A newer daemon's unknown reason must not fail an older client's whole
        // decode — it still gets the message and the lists, which is enough to
        // present the choice, and loses only the ability to branch on the kind.
        let forward = wire.replace(
            "\"reason\":\"live-orchestrations\"",
            "\"reason\":\"some-future-guard\"",
        );
        assert_ne!(forward, wire, "the rename_all spelling must be what ships");
        let tolerated: StopDaemonRefusal =
            serde_json::from_str(&forward).expect("an unknown reason must not fail the decode");
        assert_eq!(tolerated.reason, StopRefusalReason::Unknown);
        assert_eq!(tolerated.roles, refusal.roles);
        assert_eq!(tolerated.message, refusal.message);
    }

    #[test]
    fn timed_out_error_message_mentions_force_recovery() {
        let err = StopError::TimedOut { pid: 12345 };
        let msg = err.to_string();
        assert!(
            msg.contains("--force"),
            "TimedOut message must point at --force, got: {msg:?}"
        );
        assert!(
            msg.contains("12345"),
            "TimedOut message must include the daemon PID, got: {msg:?}"
        );
    }
}

/// PRD #1790 review F3: which way an unforced local stop goes. The daemon is
/// scripted in this process, and the pid path would signal it, so every case
/// ends in a refusal or a wire stop: a regression to the pid path takes the
/// test process down.
#[cfg(all(test, unix))]
mod local_stop_tests {
    use super::*;
    use crate::daemon_protocol::{
        AttachResponse, KIND_REQ, PROTOCOL_VERSION, read_frame, write_resp,
    };
    use std::sync::{Arc, Mutex};

    struct Daemon {
        _dir: tempfile::TempDir,
        endpoint: LocalEndpoint,
        asked: Arc<Mutex<Vec<String>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// Serve `reply(op)` per request, hanging up where it is `None`, until a
    /// `stop-daemon` is accepted, when the daemon goes away.
    fn daemon(reply: impl Fn(&str) -> Option<AttachResponse> + Send + 'static) -> Daemon {
        let dir = crate::test_temp::tempdir().expect("scratch dir for the socket");
        let path = dir.path().join("stop.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind the scripted daemon");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&asked);
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let Ok(Some((KIND_REQ, payload))) = read_frame(&mut stream).await else {
                    continue;
                };
                let request: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                let op = request["op"].as_str().unwrap_or_default().to_string();
                log.lock().unwrap().push(op.clone());
                let Some(answer) = reply(&op) else { continue };
                let stops = op == "stop-daemon" && answer.ok;
                let _ = write_resp(&mut stream, &answer).await;
                if stops {
                    return;
                }
            }
        });
        Daemon {
            endpoint: LocalEndpoint::at(path),
            _dir: dir,
            asked,
            server,
        }
    }

    fn hello(guarded: bool) -> AttachResponse {
        let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
        hello.capabilities = guarded.then(|| vec![CAP_STOP_DAEMON.to_string()]);
        hello
    }

    fn roles() -> Vec<OrchestrationRoleRecord> {
        vec![OrchestrationRoleRecord {
            pane_id: "p".into(),
            role: "coder".into(),
            orchestration: "work".into(),
            is_orchestrator: false,
        }]
    }

    fn refusing(refusal: Option<StopDaemonRefusal>) -> AttachResponse {
        let mut resp = AttachResponse::err("refused");
        resp.stop_refusal = refusal;
        resp
    }

    #[tokio::test]
    async fn a_daemon_that_guards_its_stop_is_stopped_over_the_wire() {
        let daemon = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(AttachResponse::ok()),
            _ => None,
        });
        let stopped = run_daemon_restart(&daemon.endpoint, false).await;
        assert!(
            matches!(stopped, Ok(StopOutcome::Stopped { pid }) if pid == std::process::id()),
            "{stopped:?}"
        );
        assert_eq!(*daemon.asked.lock().unwrap(), ["hello", "stop-daemon"]);
    }

    /// PR #2646 review Q6: the daemon that answers after the capability query
    /// is not the one that was asked, so it is sent nothing.
    #[tokio::test]
    async fn a_daemon_that_took_over_after_the_probe_is_not_stopped() {
        let daemon = daemon(|op| match op {
            "stop-daemon" => Some(AttachResponse::ok()),
            _ => None,
        });
        let probed = std::process::id() + 1;
        let stopped = stop_over_local_wire(&daemon.endpoint, probed, false).await;
        assert!(
            matches!(stopped, Err(StopError::Unchecked(_))),
            "{stopped:?}"
        );
        assert!(daemon.asked.lock().unwrap().is_empty(), "nothing was sent");
    }

    /// Scenario (PR #2646 review, Qodo): a guarded daemon refuses a stop
    /// with its own forecast for an agent it names; the refusal the CLI path
    /// returns keeps the agent's raw id, so the Stop refusal both clients
    /// show gives that agent's name and the reason it would not come back.
    #[tokio::test]
    async fn a_guarded_daemons_refusal_keeps_each_agents_forecast() {
        use crate::interrupted_work::{
            ComesBack, FORECAST_START_OVER, RestoreReason, restore_reason_sentence,
        };
        let held = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(refusing(wire_stop_refusal(&[], &["7".into()], false).map(
                |mut refusal| {
                    refusal.forecast = vec![Some(ComesBack::start_over(
                        RestoreReason::AgentCannotResume,
                    ))];
                    refusal
                },
            ))),
            "list-agents" => {
                let record = serde_json::from_value(serde_json::json!({
                    "id": "7", "display_name": "coder",
                }))
                .unwrap();
                Some(AttachResponse::agent_records(vec![record]))
            }
            _ => None,
        });
        let error = run_daemon_stop(&held.endpoint, false)
            .await
            .expect_err("refused");
        let view =
            StopRefusalView::from_error(&error, None, &Default::default()).expect("a refusal");
        assert_eq!(
            view.agents,
            vec![format!(
                "coder — {FORECAST_START_OVER}. {}",
                restore_reason_sentence(RestoreReason::AgentCannotResume)
            )]
        );
    }

    /// Scenario (PR #2646 review, Qodo): an older daemon's pid path refuses
    /// because the local forecast says an agent would start over; the
    /// refusal keeps that agent's raw id and the forecast that decided it,
    /// so the Stop refusal shows its name and its reason, and a client's own
    /// forecast still finds it by id.
    #[test]
    fn a_pid_path_refusal_keeps_each_agents_forecast() {
        use crate::auto_restore::{LocalForecast, LocalForecastAgent};
        use crate::interrupted_work::{
            ComesBack, FORECAST_START_OVER, RestoreReason, restore_reason_sentence,
        };
        let local = LocalForecast {
            enabled: true,
            agents: vec![
                LocalForecastAgent {
                    id: "7".into(),
                    label: None,
                    comes_back: ComesBack::start_over(RestoreReason::AgentCannotResume),
                },
                LocalForecastAgent {
                    id: "8".into(),
                    label: None,
                    comes_back: ComesBack::conversation(),
                },
            ],
        };
        let (holding, forecast) =
            holding_with_forecast(Some(&local), &["7".to_string(), "8".to_string()]);
        assert_eq!(holding, ["7"]);
        let mut error = stop_refusal(&[], &holding, false).expect("refused");
        if let StopError::LiveAgents {
            names,
            forecast: said,
            ..
        } = &mut error
        {
            *names = std::collections::HashMap::from([("7".to_string(), "coder".to_string())]);
            *said = forecast;
        }
        let expected = vec![format!(
            "coder — {FORECAST_START_OVER}. {}",
            restore_reason_sentence(RestoreReason::AgentCannotResume)
        )];
        // The desktop's view: no forecast of its own, the refusal's.
        let view =
            StopRefusalView::from_error(&error, None, &Default::default()).expect("a refusal");
        assert_eq!(view.agents, expected);
        // A client with its own forecast finds the agent by its raw id.
        let view = StopRefusalView::from_error(&error, Some(&local), &Default::default())
            .expect("a refusal");
        assert_eq!(view.agents, expected);
        // The CLI still names the agent.
        if let StopError::LiveAgents { ids, names, .. } = &error {
            assert_eq!(named_agents(ids, names), ["7 (coder)"]);
        }
        // An unreadable forecast holds every agent, with nothing to say.
        let (holding, forecast) = holding_with_forecast(None, &["7".to_string()]);
        assert_eq!((holding, forecast), (vec!["7".to_string()], vec![None]));
    }

    #[tokio::test]
    async fn a_guarded_daemons_refusal_reads_as_the_clis_own() {
        let held = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(refusing(wire_stop_refusal(&[], &["7".into()], false))),
            "list-agents" => {
                let record = serde_json::from_value(serde_json::json!({
                    "id": "7", "display_name": "coder",
                }))
                .unwrap();
                Some(AttachResponse::agent_records(vec![record]))
            }
            _ => None,
        });
        match run_daemon_stop(&held.endpoint, false).await {
            Err(StopError::LiveAgents { ids, names, .. }) => {
                assert_eq!(ids, ["7"]);
                assert_eq!(named_agents(&ids, &names), ["7 (coder)"]);
            }
            other => panic!("{other:?}"),
        }
        let unnamed = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(refusing(wire_stop_refusal(&[], &["7".into()], false))),
            _ => None,
        });
        match run_daemon_stop(&unnamed.endpoint, false).await {
            Err(StopError::LiveAgents { ids, names, .. }) => {
                assert_eq!(named_agents(&ids, &names), ["7"]);
            }
            other => panic!("{other:?}"),
        }
        let orchestrating = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(refusing(wire_stop_refusal(&roles(), &[], false))),
            _ => None,
        });
        match run_daemon_stop(&orchestrating.endpoint, false).await {
            Err(StopError::LiveOrchestrations { roles: held }) => assert_eq!(held, roles()),
            other => panic!("{other:?}"),
        }
        let restarting = daemon(|op| match op {
            "hello" => Some(hello(true)),
            "stop-daemon" => Some(refusing(None)),
            _ => None,
        });
        let refused = run_daemon_stop(&restarting.endpoint, false).await;
        assert!(
            matches!(refused, Err(StopError::WireRejected(_))),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn only_a_daemon_that_answered_without_the_guard_takes_the_pid_path() {
        let older = daemon(|op| match op {
            "hello" => Some(hello(false)),
            "list-agents" => {
                let mut listed = AttachResponse::agent_records(Vec::new());
                listed.orchestration_roles = Some(roles());
                Some(listed)
            }
            _ => None,
        });
        let refused = run_daemon_stop(&older.endpoint, false).await;
        assert!(
            matches!(refused, Err(StopError::LiveOrchestrations { .. })),
            "{refused:?}"
        );
        assert_eq!(*older.asked.lock().unwrap(), ["hello", "list-agents"]);
        for answers in [false, true] {
            let silent = daemon(move |op| match op {
                "hello" if answers => Some(AttachResponse::err("not now")),
                _ => None,
            });
            let refused = run_daemon_restart(&silent.endpoint, false).await;
            let Err(error @ StopError::Unchecked(_)) = &refused else {
                panic!("{refused:?}");
            };
            assert_eq!(
                error.to_string(),
                format!("{STOP_UNCHECKED} {STOP_UNCHECKED_HINT}")
            );
            assert_eq!(*silent.asked.lock().unwrap(), ["hello"], "nothing was sent");
        }
    }

    /// PRD #1886 audit A2: `--force` against a daemon whose classification
    /// `Hello` fails (hangs up) or comes back as an error sends nothing and
    /// signals nothing: a regression to the pid path would signal this test
    /// process. The refusal names the process for the person's own signal.
    #[tokio::test]
    async fn a_forced_stop_whose_classification_fails_signals_nothing() {
        for answers in [false, true] {
            let silent = daemon(move |op| match op {
                "hello" if answers => Some(AttachResponse::err("not now")),
                _ => None,
            });
            let refused = run_daemon_stop(&silent.endpoint, true).await;
            let Err(error @ StopError::ForceUnchecked { pid: Some(pid) }) = &refused else {
                panic!("{refused:?}");
            };
            assert_eq!(*pid, std::process::id());
            let said = error.to_string();
            assert!(said.starts_with(STOP_FORCE_UNCHECKED), "{said}");
            assert!(said.contains(&format!("kill {pid}")), "{said}");
            assert_eq!(*silent.asked.lock().unwrap(), ["hello"], "nothing was sent");
        }
    }
}

/// PR #2646 audit A7: the checked stop asks a daemon whether it guards its
/// stop and stops it over one connection. The daemon is scripted in this
/// process and records each frame with the connection it arrived on.
#[cfg(all(test, unix))]
mod checked_stop_tests {
    use super::*;
    use crate::daemon_client::Incarnation;
    use crate::daemon_protocol::{
        AttachResponse, CAP_HELLO_FOLLOW_ON, KIND_REQ, KIND_SHUTDOWN, KIND_SHUTDOWN_ACK,
        PROTOCOL_VERSION, read_frame, write_frame, write_resp,
    };
    use crate::platform::ipc::EndpointPresence;
    use std::sync::{Arc, Mutex};

    struct Daemon {
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
        /// `(connection, what arrived)`: a request's op, or `shutdown`.
        frames: Arc<Mutex<Vec<(usize, String)>>>,
        server: tokio::task::JoinHandle<()>,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.server.abort();
        }
    }

    /// A daemon whose `Hello` advertises `capabilities` and names `instance`,
    /// serving one more frame on the connection when it advertises the
    /// follow-on, and going away once it accepted a stop.
    fn daemon(capabilities: Vec<&'static str>, instance: Option<&'static str>) -> Daemon {
        daemon_naming(capabilities, vec![instance])
    }

    /// [`daemon`], whose `Hello` on its `n`th connection names
    /// `instances[n - 1]`, or the last of them past their end: one that
    /// another daemon replaced at the same address, in the same process.
    fn daemon_naming(
        capabilities: Vec<&'static str>,
        instances: Vec<Option<&'static str>>,
    ) -> Daemon {
        let dir = crate::test_temp::tempdir().expect("scratch dir for the socket");
        let path = dir.path().join("checked.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind the scripted daemon");
        let frames = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&frames);
        let follow_on = capabilities.contains(&CAP_HELLO_FOLLOW_ON);
        let server = tokio::spawn(async move {
            let mut connection = 0;
            while let Ok((mut stream, _)) = listener.accept().await {
                connection += 1;
                let mut served = 0;
                while let Ok(Some((kind, payload))) = read_frame(&mut stream).await {
                    served += 1;
                    if kind == KIND_SHUTDOWN {
                        log.lock().unwrap().push((connection, "shutdown".into()));
                        let _ = write_frame(&mut stream, KIND_SHUTDOWN_ACK, &[]).await;
                        return;
                    }
                    assert_eq!(kind, KIND_REQ);
                    let request: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                    let op = request["op"].as_str().unwrap_or_default().to_string();
                    log.lock().unwrap().push((connection, op.clone()));
                    let answer = match op.as_str() {
                        "hello" => {
                            let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
                            hello.capabilities =
                                Some(capabilities.iter().map(|c| c.to_string()).collect());
                            hello.instance_id = instances
                                [(connection - 1).min(instances.len() - 1)]
                            .map(str::to_string);
                            hello
                        }
                        _ => AttachResponse::ok(),
                    };
                    let _ = write_resp(&mut stream, &answer).await;
                    if op == "stop-daemon" {
                        return;
                    }
                    if !(op == "hello" && follow_on && served == 1) {
                        break;
                    }
                }
            }
        });
        Daemon {
            _dir: dir,
            path,
            frames,
            server,
        }
    }

    async fn stop(
        daemon: &Daemon,
        legacy: bool,
        expected: Option<&Incarnation>,
    ) -> Result<CheckedStop, StopError> {
        stop_at(daemon, EndpointPresence::LocalInode, legacy, expected).await
    }

    async fn stop_at(
        daemon: &Daemon,
        presence: EndpointPresence,
        legacy: bool,
        expected: Option<&Incarnation>,
    ) -> Result<CheckedStop, StopError> {
        stop_daemon_checked_with(
            &daemon.path,
            presence,
            false,
            legacy,
            expected,
            Duration::from_secs(5),
            Duration::from_millis(300),
        )
        .await
    }

    fn frames(daemon: &Daemon) -> Vec<(usize, String)> {
        daemon.frames.lock().unwrap().clone()
    }

    /// Scenario: the daemon answering now guards its stop (whatever an
    /// earlier answer said): it is asked to stop with the guarded verb on the
    /// connection it answered on, and is never sent the unguarded frame.
    #[tokio::test]
    async fn a_daemon_that_guards_its_stop_gets_the_verb_on_the_same_connection() {
        let guarded = daemon(vec![CAP_STOP_DAEMON, CAP_HELLO_FOLLOW_ON], Some("new"));
        let stopped = stop(&guarded, true, None).await;
        assert!(matches!(stopped, Ok(CheckedStop::Wire(_))), "{stopped:?}");
        assert_eq!(
            frames(&guarded),
            [(1, "hello".to_string()), (1, "stop-daemon".to_string())]
        );
    }

    /// Scenario: the daemon answering now does not guard its stop (whatever
    /// an earlier answer said): the desktop's stop sends it nothing, and the
    /// TUI's sends the unguarded frame on the connection it answered on.
    #[tokio::test]
    async fn a_daemon_without_the_guard_gets_nothing_or_the_frame_on_the_same_connection() {
        let older = daemon(vec![CAP_HELLO_FOLLOW_ON], Some("old"));
        assert!(matches!(
            stop(&older, false, None).await,
            Ok(CheckedStop::Unguarded)
        ));
        assert_eq!(frames(&older), [(1, "hello".to_string())]);
        let older = daemon(vec![CAP_HELLO_FOLLOW_ON], Some("old"));
        let stopped = stop(&older, true, None).await;
        assert!(matches!(stopped, Ok(CheckedStop::Shutdown)), "{stopped:?}");
        assert_eq!(
            frames(&older),
            [(1, "hello".to_string()), (1, "shutdown".to_string())]
        );
    }

    /// Scenario: a local daemon that serves no follow-on, naming its process
    /// or not, is asked again on a second connection and stopped on a third,
    /// each with the peer that answered first.
    #[tokio::test]
    async fn a_daemon_without_the_follow_on_is_stopped_from_the_same_process() {
        for instance in [None, Some("same")] {
            let guarded = daemon(vec![CAP_STOP_DAEMON], instance);
            let stopped = stop(&guarded, true, None).await;
            assert!(
                matches!(stopped, Ok(CheckedStop::Wire(_))),
                "{instance:?}: {stopped:?}"
            );
            assert_eq!(
                frames(&guarded),
                [
                    (1, "hello".to_string()),
                    (2, "hello".to_string()),
                    (3, "stop-daemon".to_string())
                ],
                "{instance:?}"
            );
        }
        let expected = Incarnation::from(Some("same".to_string()));
        let guarded = daemon(vec![CAP_STOP_DAEMON], Some("same"));
        let stopped = stop(&guarded, true, Some(&expected)).await;
        assert!(matches!(stopped, Ok(CheckedStop::Wire(_))), "{stopped:?}");
    }

    /// Scenario: PR #2646 audit N4. A daemon that serves no follow-on is
    /// replaced, at the same address and behind the same peer, by one whose
    /// `Hello` names another process: it is sent nothing, whether the first
    /// named a process or none, and whether or not the caller named one.
    #[tokio::test]
    async fn a_replaced_daemon_naming_another_process_is_sent_nothing() {
        let expected = Incarnation::from(Some("first".to_string()));
        for (instances, expected) in [
            (vec![Some("first"), Some("second")], None),
            (vec![Some("first"), Some("second")], Some(&expected)),
            (vec![None, Some("second")], None),
            (vec![Some("first"), None], None),
        ] {
            for legacy in [false, true] {
                let replaced = daemon_naming(vec![CAP_STOP_DAEMON], instances.clone());
                let stopped = stop(&replaced, legacy, expected).await;
                assert!(
                    matches!(stopped, Err(StopError::Unchecked(_))),
                    "{instances:?} {expected:?}: {stopped:?}"
                );
                assert_eq!(
                    frames(&replaced),
                    [(1, "hello".to_string()), (2, "hello".to_string())],
                    "{instances:?} {expected:?}"
                );
            }
        }
    }

    /// Scenario: PR #2646 audit N4. Over a forwarded socket the peer is the
    /// local `ssh`, so a remote daemon that serves no follow-on, naming its
    /// process or not, is sent nothing, guarded or not; one that serves the
    /// follow-on is still stopped on the connection that answered.
    #[tokio::test]
    async fn a_remote_daemon_without_the_follow_on_is_sent_nothing() {
        for capabilities in [vec![CAP_STOP_DAEMON], Vec::new()] {
            for instance in [None, Some("remote")] {
                let remote = daemon(capabilities.clone(), instance);
                let stopped = stop_at(&remote, EndpointPresence::Elsewhere, true, None).await;
                assert!(
                    matches!(stopped, Err(StopError::Unchecked(_))),
                    "{capabilities:?} {instance:?}: {stopped:?}"
                );
                assert_eq!(frames(&remote), [(1, "hello".to_string())]);
            }
        }
        let remote = daemon(vec![CAP_STOP_DAEMON, CAP_HELLO_FOLLOW_ON], None);
        let stopped = stop_at(&remote, EndpointPresence::Elsewhere, true, None).await;
        assert!(matches!(stopped, Ok(CheckedStop::Wire(_))), "{stopped:?}");
        assert_eq!(
            frames(&remote),
            [(1, "hello".to_string()), (1, "stop-daemon".to_string())]
        );
    }

    /// Scenario: a daemon that names another process than the one the caller
    /// means, or none, is sent nothing, in both capability directions.
    #[tokio::test]
    async fn a_daemon_that_replaced_the_expected_one_is_sent_nothing() {
        let expected = Incarnation::from(Some("probed".to_string()));
        for capabilities in [
            vec![CAP_STOP_DAEMON, CAP_HELLO_FOLLOW_ON],
            vec![CAP_HELLO_FOLLOW_ON],
        ] {
            for instance in [Some("replacement"), None] {
                let other = daemon(capabilities.clone(), instance);
                let stopped = stop(&other, true, Some(&expected)).await;
                assert!(
                    matches!(stopped, Err(StopError::Unchecked(_))),
                    "{capabilities:?} {instance:?}: {stopped:?}"
                );
                assert_eq!(frames(&other), [(1, "hello".to_string())]);
            }
        }
        let same = daemon(vec![CAP_STOP_DAEMON, CAP_HELLO_FOLLOW_ON], Some("probed"));
        assert!(matches!(
            stop(&same, true, Some(&expected)).await,
            Ok(CheckedStop::Wire(_))
        ));
    }
}
