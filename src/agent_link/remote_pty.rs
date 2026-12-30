//! PRD #2662 M2: the daemon's side of the link — a PTY whose far end is an
//! agent host.
//!
//! The registry spawns a remote pane through the same seam as a local one:
//! [`RemoteLaunch::start`] returns an [`AgentPty`] whose pieces implement
//! portable-pty's traits over a [`LinkSession`], so `RunningAgent`, the
//! bus, attach, replay, resize and both clients run their current code:
//!
//! - the reader yields the generation's `OUT` bytes and returns `Ok(0)` only
//!   after its `exited` event, so a cut link never reads as an exit;
//! - the writer appends `IN` frames to the link's log, keeping at most
//!   [`IN_WINDOW`] bytes past what the host reports it is done with, and
//!   waits for room past that, as a write to a local terminal waits on an
//!   agent that is not reading; it fails once the generation or the session
//!   ended;
//! - the master's `resize` sends `RESIZE` (re-sent after every attach);
//! - the child answers the teardown's signal request
//!   ([`crate::platform::proc::answer_signal_request`]) with a `SIGNAL`, and
//!   reports no pid; `try_wait`/`wait` read the generation's exit. A
//!   `SIGKILL` the host never confirms ends the generation anyway after
//!   [`KILL_CONFIRM_LIMIT`], so a link that stays down cannot hold a
//!   teardown forever.
//!
//! [`LinkSession`] runs one thread with its own runtime per remote pane: it
//! dials, attaches with the session key it minted, replays, pumps, and on
//! any end of the connection reconnects with backoff (100 ms doubling to
//! 5 s, with jitter), one connection attempt per wait.
//!
//! The connections the agent makes inside the host to its hook socket and
//! its agent attach socket reach this daemon two ways. While the link is up, each is
//! a logical connection ([`conns`]) handed to this daemon's own hook socket
//! or AGENT attach endpoint, bound to the pane the daemon started the agent
//! in: the deck's commands work from the actor, through the same request
//! gate and handlers as a local agent's, and nothing in them may speak for
//! another pane or name a folder on this machine. A hook
//! the host took while no daemon was attached
//! arrives whole as an `EVENT{hook}`, and carries the agent's **status**
//! only: the relay hands this daemon's own hook socket the bare status
//! events it holds ([`relayable`]) and refuses every other message with a
//! warning. The socket's reply goes back as `HOOK_REPLY`.
//!
//! What a remote pane may hold of the daemon's memory is bounded: the pump
//! hands its consumer at most [`session::DELIVER_QUEUE`] frames, the reader
//! queue holds at most [`OUT_QUEUE`] output chunks, a pane relays at most
//! [`RELAYS_PER_PANE`] hook connections and [`conns::CONNS_PER_PANE`]
//! logical connections at once, and every pane together at most
//! [`crate::daemon::MAX_CONCURRENT_HOOK_CONNECTIONS`] of either. A full queue
//! stops the pump reading the connection, which holds the host back instead.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::Duration;

use portable_pty::{ExitStatus, PtySize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};

use super::frame::{Attach, Event, Frame, LINK_VERSION, LinkError, Sequenced, StartSpec};
use super::log::Bound;
use super::session::{self, Inbound, LinkEnd, PING_EVERY, PumpOptions};
use super::transport::{AfterFailedSuspend, HostEnd, LinkTransport, Sleeper, open_link};
use crate::agent_pty::{AgentPty, AgentPtyError};

mod conns;
mod mode;
mod net;
mod procs;
mod ring_keys;

pub use conns::AgentAttachService;
#[cfg(test)]
pub(crate) use net::test_policy;
pub use net::{NetState, NetworkPolicy, Pending, PolicyChange, RestartChange, WriteError};

/// How long a `SIGKILL` waits for the host's `exited` before the
/// generation is ended without it.
#[cfg(not(test))]
pub const KILL_CONFIRM_LIMIT: Duration = Duration::from_secs(10);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const KILL_CONFIRM_LIMIT: Duration = Duration::from_secs(1);

/// The first reconnect waits this long; each failure doubles it.
const BACKOFF_FIRST: Duration = Duration::from_millis(100);
/// PRD #2662 M9i: how long a host that cannot be reached, and has not ended,
/// is left before it is asked again whether it has.
#[cfg(not(test))]
const ASK_AGAIN_AFTER: Duration = Duration::from_secs(30);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
const ASK_AGAIN_AFTER: Duration = Duration::from_millis(200);
/// The longest a reconnect waits.
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// How long a dial, the upgrade and the greeting may take together.
#[cfg(not(test))]
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// Shortened for the unit tests, which outlast it.
#[cfg(test)]
const CONNECT_LIMIT: Duration = Duration::from_secs(1);
/// PRD #2662 M4: the first wait before work for an agent (mail, a delegate)
/// retries a failed wake; each failure doubles it, up to
/// [`WAKE_RETRY_MAX`]. A person (typing, showing the pane) retries at once.
#[cfg(not(test))]
pub const WAKE_RETRY_FIRST: Duration = Duration::from_secs(30);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const WAKE_RETRY_FIRST: Duration = Duration::from_secs(3);
/// The longest an automatic retry of a failed wake waits.
#[cfg(not(test))]
pub const WAKE_RETRY_MAX: Duration = Duration::from_secs(300);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const WAKE_RETRY_MAX: Duration = Duration::from_secs(6);
/// Audit A7-1: the first wait before a host whose state could not be read
/// after a failed suspend is asked again; each unreadable answer doubles it,
/// up to [`RECONCILE_RETRY_MAX`].
#[cfg(not(test))]
const RECONCILE_RETRY_FIRST: Duration = Duration::from_secs(5);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
const RECONCILE_RETRY_FIRST: Duration = Duration::from_millis(500);
/// The longest wait before an unreadable host's state is asked again.
#[cfg(not(test))]
const RECONCILE_RETRY_MAX: Duration = Duration::from_secs(60);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
const RECONCILE_RETRY_MAX: Duration = Duration::from_secs(2);
/// Qodo finding 4884343857: once a wake is asked while the question after
/// a failed suspend ([`Sleeper::asleep_after_failed_suspend`]) is still
/// unanswered, how much longer its answer is waited for before the wake goes
/// ahead without it. Shorter than a Substrate control call's own limit
/// (`substrate::control::CALL_TIMEOUT`, 15 s).
#[cfg(not(test))]
const WAKE_QUESTION_LIMIT: Duration = Duration::from_secs(5);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
const WAKE_QUESTION_LIMIT: Duration = Duration::from_millis(500);
/// How long a transport's [`LinkTransport::before_dial`] may take. Reading
/// mounted files is quick; this bounds one that hangs.
const BEFORE_DIAL_LIMIT: Duration = Duration::from_secs(60);

/// How long a session that started its agent keeps trying to reach its host
/// before the first attach. A host never reached in that time ends the
/// session, with the last reason it was not, so its actor is deleted; once
/// attached, a session reconnects for as long as it lives. A session that
/// adopts an agent has no such limit: the agent runs, with work in its
/// sandbox that ending the session would delete, so it reconnects from the
/// start, as one that lost its connection does.
#[cfg(not(test))]
pub const FIRST_ATTACH_LIMIT: Duration = Duration::from_secs(120);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const FIRST_ATTACH_LIMIT: Duration = Duration::from_secs(4);

/// How many keystroke bytes the daemon keeps outstanding at most: past it the pane's
/// writer waits, as it waits on a local terminal whose agent is not reading.
/// Smaller than the host's own room for them
/// ([`crate::agent_host::agent::INPUT_BYTES`]), so the host never waits for
/// them and a signal behind them is applied at once. Room for starts and
/// signals in the daemon's log is kept by the log itself, which gives
/// keystroke frames at most half of it by its own weights
/// ([`super::log::DAEMON_LOG_BYTES`]); a writer that meets that half full
/// waits too.
pub const IN_WINDOW: u64 = 128 << 10;

/// The most of one write sent as one `IN` frame.
pub const IN_CHUNK: usize = 16 << 10;

/// How often a writer waiting for room looks again at whether its
/// generation or the session ended.
const IN_WAIT_TICK: Duration = Duration::from_millis(250);

/// Why the first attach failed when its last attempt was cut off at
/// [`FIRST_ATTACH_LIMIT`] and no earlier attempt said more.
const UNFINISHED_ATTEMPT: &str = "the last attempt to connect had not finished";

/// How many output chunks wait for the pane's reader at most. One chunk is
/// one `OUT` frame, at most the host's 32 KiB read.
pub const OUT_QUEUE: usize = 64;

/// How many of one pane's hook connections are relayed into the daemon at
/// once; the next waits its turn, and the pane's link waits with it.
pub const RELAYS_PER_PANE: usize = 4;

/// Hook connections relayed at once across every remote pane: the daemon's
/// own budget for hook connections. A relay that finds none free is refused
/// rather than queued, so one pane's flood cannot hold another pane's link.
static RELAYS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
    Arc::new(Semaphore::new(
        crate::daemon::MAX_CONCURRENT_HOOK_CONNECTIONS,
    ))
});

/// What the visible line says when the host's log overflowed while the
/// link was down.
pub const GAP_NOTICE: &str =
    "\r\n[dot-agent-deck] output from while the agent link was down was cut\r\n";

/// Where a pane's link stands, for the clients (M2's record view).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LinkState {
    /// Never connected yet.
    Starting = 0,
    Connected = 1,
    Reconnecting = 2,
    /// The host refused the session for good (a key or version mismatch).
    Failed = 3,
    /// PRD #2662 M4: the host sleeps; the session does not dial it.
    Asleep = 4,
    /// PRD #2662 M4: the session is waking the host.
    Waking = 5,
    /// PRD #2662 M4: the host could not be woken; a trigger tries again.
    WakeFailed = 6,
    /// PRD #2662 M9a: the agent never started: its host could not be made,
    /// reached or greeted before its first attach (the cluster had no room
    /// for it, say), or the host could not run it. Not kept as the link's
    /// own state: it is what [`RemoteLaunch::link_state`] says while
    /// [`RemoteLaunch::start_error`] is set.
    StartFailed = 7,
}

impl LinkState {
    /// What both clients are told ([`crate::agent_pty::LinkView`]).
    pub fn view(self) -> crate::agent_pty::LinkView {
        match self {
            LinkState::Starting => crate::agent_pty::LinkView::Starting,
            LinkState::Connected => crate::agent_pty::LinkView::Connected,
            LinkState::Reconnecting => crate::agent_pty::LinkView::Reconnecting,
            LinkState::Failed => crate::agent_pty::LinkView::Failed,
            LinkState::Asleep => crate::agent_pty::LinkView::Asleep,
            LinkState::Waking => crate::agent_pty::LinkView::Waking,
            LinkState::WakeFailed => crate::agent_pty::LinkView::WakeFailed,
            LinkState::StartFailed => crate::agent_pty::LinkView::StartFailed,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => LinkState::Connected,
            2 => LinkState::Reconnecting,
            3 => LinkState::Failed,
            4 => LinkState::Asleep,
            5 => LinkState::Waking,
            6 => LinkState::WakeFailed,
            _ => LinkState::Starting,
        }
    }
}

/// A provisioned agent host, ready to start a generation on.
pub struct RemoteLaunch {
    transport: Arc<dyn LinkTransport>,
    /// Send the pane's requested cwd to the host (the direct provisioner,
    /// whose host shares the daemon's filesystem); otherwise the host's
    /// work directory is used.
    pass_cwd: bool,
    /// The daemon's own hook socket, hooks are relayed into.
    hook_socket: Option<PathBuf>,
    /// Run when the session ends: stops the host (or deletes its actor).
    cleanup: Mutex<Option<Cleanup>>,
    /// The session [`Self::start`] opened, for [`Self::view`].
    session: Mutex<std::sync::Weak<LinkSession>>,
    /// Told each change of the link's state, once the registry has
    /// published the pane ([`Self::watch_link`]).
    watcher: Arc<Mutex<Option<LinkWatcher>>>,
    /// The session key the host was told to expect ([`Self::with_session_key`]);
    /// a fresh one otherwise.
    session_key: Option<String>,
    /// The daemon's AGENT attach endpoint, for the agent's attach
    /// connections ([`Self::serve_attach_with`]).
    attach_service: Mutex<Option<AgentAttachService>>,
    /// The terminal of the generation [`Self::start`] started last, for its
    /// doorbell ([`Self::terminal`]).
    terminal: Mutex<Option<Arc<dyn crate::doorbell_generation::RemoteTerminal>>>,
    /// PRD #2662 M4: how this host is put to sleep and woken
    /// ([`Self::with_sleeper`]); `None` for a host that never sleeps.
    sleeper: Option<Arc<dyn Sleeper>>,
    /// PRD #2662 M5a: what the agent may reach, and what its host reported
    /// its network refused ([`Self::with_network`]).
    net: Arc<NetState>,
    /// PRD #2662 M5b: the repository the agent works on
    /// ([`Self::with_checkout`]).
    checkout: Option<super::frame::Checkout>,
    /// PRD #2662 M9f: what the agent was approved as ([`Self::with_approved`]).
    approved: Option<crate::substrate::repository::ApprovedStart>,
    /// PRD #2662 M9g: its sandbox's size ([`Self::with_size`]).
    size: crate::substrate::sizes::AgentSize,
    /// PRD #2662 M9a: told the host's boot id at the session's first attach
    /// ([`Self::on_first_attach`]).
    on_attached: Mutex<Option<OnAttached>>,
    /// PRD #2662 M9a: where the host is, as the deck's actor map keeps it
    /// ([`Self::with_saved_host`]).
    saved_host: Option<crate::substrate::cluster_state::SavedHost>,
    /// PRD #2662 M9a: told how the agent's card stands ([`Self::on_status`]).
    statuses: Mutex<Option<StatusSaver>>,
    /// PRD #2662 M9a (final review, finding 3): the revision of the last
    /// status saved ([`Self::save_status`]); held while one is saved.
    status_revision: Mutex<u64>,
    /// PRD #2662 M9a: the messages an agent this launch adopts had not
    /// confirmed ([`Self::with_unconfirmed`]).
    unconfirmed: Vec<String>,
    /// PRD #2662 M9a: set once the agent this launch adopts was taken back
    /// ([`Self::restarted`]); shared with its session.
    restarted: Restarted,
    /// PRD #2662 M9a: why the agent never started, while it is true
    /// ([`LinkState::StartFailed`]): a new run of it clears it. Kept here,
    /// past the session, so an ended pane still says it.
    start_failure: StartFailure,
    /// PRD #2662 M9a: asked before the agent is closed ([`Self::may_close`]).
    close_gate: Mutex<Option<CloseGate>>,
    /// Test seam ([`Self::hold_registration`]).
    #[cfg(test)]
    before_registration: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test seam ([`StartStep`]).
    #[cfg(test)]
    start_steps: Option<StartSteps>,
    /// PRD #2662 M9a (final audit, F1): the cleanup a session that ended on
    /// its own did not run, because what [`Self::before_cleanup`] added
    /// refused it or [`Self::keep_unless_closed`] kept the host;
    /// [`Self::end_withheld`] runs it once the agent is closed.
    withheld: Arc<Mutex<Option<Cleanup>>>,
    /// PRD #2662 M9b: what decides whether the host is kept when the session
    /// ends ([`Fate`]); shared with the session.
    fate: Arc<Fate>,
    /// PRD #2662 M9h: the prepared start it was made for ([`Self::with_run`]).
    run: Option<String>,
    /// PRD #2662 M9h: why its agent did not start under an earlier daemon
    /// process ([`Self::never_started`]).
    never_started: Option<Reason>,
    /// PRD #2662 M9h: whether a person may start again what did not start
    /// ([`Self::on_start_failed`]).
    start_again: Arc<AtomicBool>,
}

/// PRD #2662 M9b: what decides whether an agent's host, which holds its work,
/// is kept when its session ends. Only a close deletes work: the host goes
/// when the agent was closed, or when it never ran. Whatever else ended the
/// session keeps it, until the agent is closed
/// ([`RemoteLaunch::keep_unless_closed`]).
#[derive(Debug, Default)]
struct Fate {
    /// The launch keeps its host ([`RemoteLaunch::keep_unless_closed`]): a
    /// host outside a cluster deck's actor map goes with its session.
    keeps: AtomicBool,
    /// A close of the agent was recorded ([`RemoteLaunch::may_close`]).
    closed: AtomicBool,
    /// The agent may have run: it was adopted, or its host greeted the deck,
    /// after which the host is sent its start.
    may_have_run: AtomicBool,
    /// Whether an automatic rollback cancelled the start
    /// ([`Self::cancel_start`]). Its lock orders that decision against the
    /// first start ([`Self::admit_start`]).
    start_cancelled: Mutex<bool>,
    /// Why the session ended for good, once it did.
    why: Mutex<Option<String>>,
    /// Told why the agent never started ([`RemoteLaunch::on_start_failed`]).
    start_failed: Mutex<Option<StartFailedSaver>>,
    /// What a person can do about a start that failed, for its pane
    /// ([`RemoteLaunch::advise`]).
    advice: Mutex<Option<&'static str>>,
    /// PRD #2662 M9i: how the host ended, when that is what ended the session:
    /// nothing in it can be read any more.
    lost: Mutex<Option<HostEnd>>,
    /// Words it ([`RemoteLaunch::on_lost`]).
    on_lost: Mutex<Option<LostTeller>>,
}

/// PRD #2662 M9i: told how an agent's host ended, answers with what a person
/// is told of it.
struct LostTeller(Box<dyn Fn(&HostEnd) -> String + Send + Sync>);

impl std::fmt::Debug for LostTeller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LostTeller")
    }
}

/// Keeps why an agent did not start, and whether the cluster had no room, and
/// answers with what a person can do about it ([`RemoteLaunch::advise`]).
type SaveStartFailed = Box<dyn Fn(&str, bool) -> Option<&'static str> + Send + Sync>;

/// PRD #2662 M9h: keeps why an agent never started.
struct StartFailedSaver(SaveStartFailed);

impl std::fmt::Debug for StartFailedSaver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StartFailedSaver")
    }
}

impl Fate {
    /// Why the host is kept, when it is.
    fn kept(&self) -> Option<String> {
        if !self.would_keep() || self.closed.load(Ordering::SeqCst) {
            return None;
        }
        Some(
            self.lock_why()
                .clone()
                .unwrap_or_else(|| "its connection to the deck ended".to_string()),
        )
    }

    /// The agent never started, for `why`, `no_room` when the cluster had none
    /// for it: kept before its pane ends and
    /// before its host is.
    fn start_failed(&self, why: &Reason, no_room: bool) {
        let saver = self.start_failed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(StartFailedSaver(save)) = &*saver {
            self.advise(save(&why.0, no_room));
        }
    }

    fn advise(&self, advice: Option<&'static str>) {
        *self.advice.lock().unwrap_or_else(|e| e.into_inner()) = advice;
    }

    /// The pane's last lines for `why`: it, then the advice there is.
    fn last_lines(&self, why: &Reason) -> PaneText {
        let mut lines = pane_line(&why.0);
        if let Some(advice) = *self.advice.lock().unwrap_or_else(|e| e.into_inner()) {
            lines.push_str(&pane_line(advice));
        }
        PaneText::LastLine(lines.into_bytes())
    }

    fn lost(&self) -> Option<HostEnd> {
        self.lost.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock_why(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        self.why.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the host may be sent the agent's start, and record that it is:
    /// from here the agent may run. `false` once a rollback cancelled it.
    fn admit_start(&self) -> bool {
        let cancelled = self
            .start_cancelled
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !*cancelled {
            self.may_have_run.store(true, Ordering::SeqCst);
        }
        !*cancelled
    }

    /// Cancel the start of an agent that has not run, so that it never does:
    /// `false`, with nothing changed, when its host may hold work. Decided
    /// under the lock [`Self::admit_start`] takes, so a host greeting the
    /// deck at the same time either started its agent before this answers
    /// `false`, or does not start it.
    fn cancel_start(&self) -> bool {
        let mut cancelled = self
            .start_cancelled
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.would_keep() && !self.closed.load(Ordering::SeqCst) {
            return false;
        }
        *cancelled = true;
        true
    }

    /// Whether the host outlives a session that ends with no close.
    fn would_keep(&self) -> bool {
        self.keeps.load(Ordering::SeqCst) && self.may_have_run.load(Ordering::SeqCst)
    }
}

/// PRD #2662 M9b (recheck 7): why an agent a rollback closes was not started
/// ([`Fate::cancel_start`]).
const START_CANCELLED: &str = "DOT Deck cancelled the start before the agent ran";

/// PRD #2662 M9b: why an agent ended whose newest generation exited with no
/// close and no restart ([`RemoteLaunch::kept`]).
const ENDED_BY_ITSELF: &str = "the agent exited by itself";

/// PRD #2662 M9b: what a pane whose host is kept says after why its agent
/// ended ([`Fate`]).
const HOST_KEPT: &str = ". Its sandbox was kept, with its clone and files. Close the agent to \
     delete it.";

/// PRD #2662 M9a: where a session records why its agent never started
/// ([`RemoteLaunch::start_error`]).
type StartFailure = Arc<Mutex<Option<Reason>>>;

/// Test seam: the points at which a generation's registration and the end of
/// its session can overlap, told as each is reached.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartStep {
    /// The generation is about to be registered.
    Registering,
    /// It is registered, and the session's failure not yet looked at.
    Registered,
    /// The session's link ended, and its open generations not yet ended.
    LinkEnded,
    /// They are ended.
    Swept,
}

#[cfg(test)]
type StartSteps = Arc<dyn Fn(StartStep) + Send + Sync>;

/// PRD #2662 M4 (audit A7-3): whether any work for the agent (queued mail,
/// a batch handed to its inbox waiter, an open typed delivery) still needs
/// its host ([`RemoteLaunch::wake_for_delivery`]). Asked with no lock of the
/// link held.
pub type DeliveryNeed = Arc<dyn Fn() -> bool + Send + Sync>;

/// PRD #2662 M4: what asks a sleeping agent to wake ([`RemoteLaunch::wake`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeTrigger {
    /// A person: typing in the pane, or a client showing it. Retries a
    /// failed wake at once.
    Person,
    /// Work for the agent: mail, a delegate, a typed press, the doorbell.
    /// Retries a failed wake no sooner than its backoff allows.
    Delivery,
    /// A restart of the pane, which starts its next generation on the host.
    Restart,
}

/// Told each change of a pane's link state.
pub type LinkWatcher = Box<dyn Fn(LinkState) + Send + Sync>;

#[cfg(test)]
impl RemoteLaunch {
    pub(crate) fn transport_for_test(&self) -> &Arc<dyn LinkTransport> {
        &self.transport
    }
}

impl std::fmt::Debug for RemoteLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteLaunch")
            .field("transport", &self.transport.describe())
            .field("pass_cwd", &self.pass_cwd)
            .finish_non_exhaustive()
    }
}

/// What a remote generation starts as: the parts of a spawn the host needs.
#[derive(Debug, Clone)]
pub struct RemoteStart {
    pub agent_type: Option<String>,
    pub command: Option<String>,
    pub shell: Option<String>,
    pub cwd: Option<String>,
    /// What of the pane's environment its sandbox is given
    /// ([`crate::agent_pty::remote_pane_env`]).
    pub env: Vec<(String, String)>,
    pub rows: u16,
    pub cols: u16,
    pub role: Option<serde_json::Value>,
    /// PRD #2662 M3: the daemon's receipt spool instance
    /// ([`crate::inbox_receipt::ENV_INBOX_SPOOL`]'s value), where the records
    /// the agent publishes on its host are kept. Never sent to the host.
    pub receipt_spool: Option<PathBuf>,
}

impl RemoteLaunch {
    /// A launch over `transport`. `cleanup` runs once the pane's session
    /// ends (its last handle dropped).
    pub fn new(
        transport: Arc<dyn LinkTransport>,
        pass_cwd: bool,
        hook_socket: Option<PathBuf>,
        cleanup: Box<dyn FnOnce() + Send>,
    ) -> Self {
        Self::new_checked(
            transport,
            pass_cwd,
            hook_socket,
            Box::new(move || {
                cleanup();
                Ok(())
            }),
        )
    }

    /// PRD #2662 M9a: [`Self::new`] with a cleanup that says whether it
    /// ended the host: an actor's deletion can fail.
    pub fn new_checked(
        transport: Arc<dyn LinkTransport>,
        pass_cwd: bool,
        hook_socket: Option<PathBuf>,
        cleanup: Cleanup,
    ) -> Self {
        Self {
            transport,
            pass_cwd,
            hook_socket,
            cleanup: Mutex::new(Some(cleanup)),
            session: Mutex::new(std::sync::Weak::new()),
            watcher: Arc::new(Mutex::new(None)),
            session_key: None,
            attach_service: Mutex::new(None),
            terminal: Mutex::new(None),
            sleeper: None,
            net: Arc::new(NetState::default()),
            checkout: None,
            approved: None,
            size: Default::default(),
            on_attached: Mutex::new(None),
            saved_host: None,
            statuses: Mutex::default(),
            status_revision: Mutex::new(0),
            unconfirmed: Vec::new(),
            restarted: Restarted::default(),
            start_failure: StartFailure::default(),
            close_gate: Mutex::new(None),
            #[cfg(test)]
            before_registration: Mutex::new(None),
            #[cfg(test)]
            start_steps: None,
            withheld: Arc::default(),
            fate: Arc::default(),
            run: None,
            never_started: None,
            start_again: Arc::default(),
        }
    }

    /// PRD #2662 M9h: a launch that starts nothing, for an agent that did not
    /// start under an earlier daemon process, for `why`: adopted
    /// ([`Self::adopt`]), its pane says so and ends, and `cleanup` ends what
    /// may be left of its host. `no_room` when the cluster had none for it.
    pub fn never_started(why: &str, no_room: bool, cleanup: Cleanup) -> Self {
        let why = Reason::of(why);
        let transport = Arc::new(NeverStarted {
            why: why.0.clone(),
            no_room,
        });
        Self {
            never_started: Some(why),
            ..Self::new_checked(transport, false, None, cleanup)
        }
    }

    /// PRD #2662 M9h: what says that a person may start it again, should its
    /// start fail.
    pub fn start_again(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.start_again)
    }

    /// PRD #2662 M9h: whether it only lists an agent that did not start under
    /// an earlier daemon process.
    pub fn never_started_before(&self) -> bool {
        self.never_started.is_some()
    }

    /// PRD #2662 M9h: told why the agent never started, and whether that was
    /// for want of room in the cluster, once that is known.
    pub fn on_start_failed(&self, save: SaveStartFailed) {
        let mut saver = self
            .fate
            .start_failed
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *saver = Some(StartFailedSaver(save));
    }

    /// What a person can do about the start that failed, which the agent's
    /// pane says after why it did. In the pane alone: a message to an agent
    /// about it says what that agent can do.
    pub fn advise(&self, advice: Option<&'static str>) {
        self.fate.advise(advice);
    }

    /// PRD #2662 M9i: told how the host ended, once that is known, before
    /// anyone else is; its answer is what the pane and the clients say.
    pub fn on_lost(&self, tell: Box<dyn Fn(&HostEnd) -> String + Send + Sync>) {
        *self.fate.on_lost.lock().unwrap_or_else(|e| e.into_inner()) = Some(LostTeller(tell));
    }

    /// PRD #2662 M9i: how the host ended, when that is what ended the agent.
    pub fn lost(&self) -> Option<HostEnd> {
        self.fate.lost()
    }

    /// PRD #2662 M9h: whether the session ended for good, so that no next
    /// generation can start on it.
    pub fn is_over_for_good(&self) -> bool {
        self.live_session()
            .is_some_and(|session| session.core.failure().is_some())
    }

    /// PRD #2662 M9h: the prepared start it was made for, when it was from a
    /// repository.
    pub fn with_run(mut self, run: Option<String>) -> Self {
        self.run = run;
        self
    }

    /// [`Self::with_run`]'s.
    pub fn run(&self) -> Option<&str> {
        self.run.as_deref()
    }

    /// PRD #2662 M9a: the host is `host`, which the deck's actor map keeps so
    /// that a new daemon process can adopt the agent.
    pub fn with_saved_host(mut self, host: crate::substrate::cluster_state::SavedHost) -> Self {
        self.saved_host = Some(host);
        self
    }

    /// PRD #2662 M9a: the sites allowed for this agent alone, as the daemon
    /// process before this one left them in force. Set before the session
    /// starts.
    pub fn with_own_hosts(self, hosts: Vec<String>) -> Self {
        self.net.restore_own(hosts);
        self
    }

    /// PRD #2662 M9a: told the sites allowed for this agent alone each time
    /// they change in force, for the actor map.
    pub fn on_own_hosts(&self, saver: net::OwnSaver) {
        self.net.set_own_saver(saver);
    }

    /// PRD #2662 M9a: the ids of the messages the agent this launch adopts
    /// had not confirmed when the daemon before this one went: the clients
    /// name them once it is taken back ([`Self::restarted`]), since they are
    /// not sent again.
    pub fn with_unconfirmed(mut self, ids: Vec<String>) -> Self {
        // Recheck 6 of M9a, F2: oldest first, so the most recent are kept.
        self.unconfirmed = crate::agent_pty::newest(&ids).to_vec();
        self
    }

    /// PRD #2662 M9a: that the agent this launch runs was taken back by
    /// this daemon process after the deck restarted, with
    /// [`Self::with_unconfirmed`]'s messages: both clients show it as their
    /// own lines ([`crate::agent_pty::PlacementView::restart_lines`]), never
    /// in the agent's terminal, where what the agent draws could hide it.
    /// Set once its host greeted the adoption; `None` for an agent this
    /// process started, and again once a new generation of it starts.
    ///
    /// Recheck 6 of M9a, R1: owned by the generation that was taken back. A
    /// pane restarted before the adoption was greeted starts a newer one, and
    /// this is `None` for it even once that greeting comes.
    pub fn restarted(&self) -> Option<crate::agent_pty::RestartedView> {
        let (generation, view) = self
            .restarted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        (self.last_generation() == Some(generation)).then_some(view)
    }

    /// PRD #2662 M9a: told how the agent's card stands, for the actor map
    /// ([`Self::save_status`]).
    pub fn on_status(&self, saver: StatusSaver) {
        *self.statuses.lock().unwrap_or_else(|e| e.into_inner()) = Some(saver);
    }

    /// PRD #2662 M9a (re-review of M9a part 2, finding 1): the agent's card
    /// now stands as `status` says, after the deck applied a report of it.
    /// `revision` orders the saves as the deck folded the reports
    /// ([`crate::substrate::cluster_state::next_status_revision`]): one older
    /// than a status already saved is dropped (final review, finding 3).
    /// `agent_id` is the agent the status was read for: the saver keeps it
    /// only while the map still names that agent (recheck R2).
    pub fn save_status(
        &self,
        revision: u64,
        agent_id: &str,
        status: &crate::substrate::cluster_state::SavedStatus,
    ) {
        let mut last = self
            .status_revision
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if revision <= *last {
            return;
        }
        *last = revision;
        let saver = self
            .statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(saver) = saver {
            saver(agent_id, status);
        }
    }

    /// The repository the host clones for the agent, for the actor map.
    pub fn checkout(&self) -> Option<&super::frame::Checkout> {
        self.checkout.as_ref()
    }

    /// PRD #2662 M9f: what the agent was approved as, for one started from a
    /// repository, which each new run of it on this host is checked against.
    pub fn with_approved(
        mut self,
        approved: Option<crate::substrate::repository::ApprovedStart>,
    ) -> Self {
        self.approved = approved;
        self
    }

    /// [`Self::with_approved`]'s.
    pub fn approved(&self) -> Option<&crate::substrate::repository::ApprovedStart> {
        self.approved.as_ref()
    }

    /// PRD #2662 M9g: the size its sandbox was made with, and who named it.
    pub fn with_size(mut self, size: crate::substrate::sizes::AgentSize) -> Self {
        self.size = size;
        self
    }

    /// [`Self::with_size`]'s.
    pub fn size(&self) -> &crate::substrate::sizes::AgentSize {
        &self.size
    }

    /// PRD #2662 M9a: where the host is, for the actor map, with the session
    /// key it admits; `None` for a launch the map cannot keep.
    pub fn saved_host(&self) -> Option<(&crate::substrate::cluster_state::SavedHost, &str)> {
        Some((self.saved_host.as_ref()?, self.session_key.as_deref()?))
    }

    /// PRD #2662 M9f: the way to its host, for a host that is asked without
    /// an agent on it ([`super::reader`]).
    pub(crate) fn transport(&self) -> Arc<dyn LinkTransport> {
        Arc::clone(&self.transport)
    }

    /// PRD #2662 M9a: the newest generation started on this launch's
    /// session, while it is open.
    pub fn last_generation(&self) -> Option<u32> {
        self.live_session()
            .map(|s| s.core.next_generation().saturating_sub(1))
    }

    /// PRD #2662 M9a: tell `told` the host's boot id when the session
    /// [`Self::start`] opens first attaches to it. Set before the start.
    pub fn on_first_attach(&self, told: OnAttached) {
        *self.on_attached.lock().unwrap_or_else(|e| e.into_inner()) = Some(told);
    }

    /// PRD #2662 M9a: wrap the cleanup the session runs when it ends, so
    /// `then` runs after it and is told whether it ended the host. Not for a
    /// session left for the next daemon ([`Self::leave`]), which runs no
    /// cleanup.
    pub fn then_after_cleanup(&self, then: AfterCleanup) {
        let mut cleanup = self.cleanup.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(first) = cleanup.take() {
            *cleanup = Some(Box::new(move || {
                let done = first();
                then(&done);
                done
            }));
        }
    }

    /// PRD #2662 M9a: ask `gate` before the agent is closed, and refuse the
    /// close with its reason when it says no ([`Self::may_close`]).
    pub fn gate_close(&self, gate: CloseGate) {
        *self.close_gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate);
    }

    /// PRD #2662 M9a: whether the agent may be closed now: `Err` says why
    /// not, and the close is then refused with the agent left as it was.
    /// `Ok` for a launch with no gate.
    pub fn may_close(&self) -> Result<(), String> {
        if let Some(gate) = &*self.close_gate.lock().unwrap_or_else(|e| e.into_inner()) {
            gate()?;
        }
        // Read by a session that is ending ([`Self::keep_unless_closed`]): it
        // either finds this and runs its cleanup, or has put the cleanup
        // where [`Self::end_withheld`], called next, finds it.
        self.fate.closed.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// PRD #2662 M9b: keep the host when the session ends without a close of
    /// its agent, unless the agent never ran ([`Fate`]): `kept` is told why
    /// the session ended, and a close then ends the host
    /// ([`Self::end_withheld`]).
    pub fn keep_unless_closed(&self, kept: Box<dyn FnOnce(&str) + Send>) {
        let mut cleanup = self.cleanup.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(then) = cleanup.take() {
            self.fate.keeps.store(true, Ordering::SeqCst);
            let withheld = Arc::clone(&self.withheld);
            let fate = Arc::clone(&self.fate);
            *cleanup = Some(Box::new(move || {
                let mut slot = withheld.lock().unwrap_or_else(|e| e.into_inner());
                let Some(why) = fate.kept() else {
                    drop(slot);
                    return then();
                };
                tracing::warn!(why, "agent link: the agent ended without a close");
                if fate.lost().is_none() {
                    kept(&why);
                }
                *slot = Some(then);
                Err(why)
            }));
        }
    }

    /// PRD #2662 M9b: whether the host is kept until the agent is closed,
    /// now that its agent ended ([`Fate`]).
    pub fn keeps_host(&self) -> bool {
        self.kept().is_some()
    }

    /// PRD #2662 M9b (recheck 7): what an automatic rollback asks before it
    /// closes the agent. `false` when the close would delete a sandbox whose
    /// agent may have run ([`Fate`]): the deck keeps the host until a close,
    /// and the agent was adopted or its host greeted the deck, so it is left
    /// for a person to close. `true` cancels the start: from then on the
    /// agent does not run, so the close deletes no work.
    pub fn cancel_start(&self) -> bool {
        self.fate.cancel_start()
    }

    /// PRD #2662 M9b: why the agent ended without being closed, while its
    /// host is kept for a close to end ([`Fate`]): the deck lost it for good,
    /// or its newest generation ended by itself, with no restart holding the
    /// session. `None` while it runs, and for an agent that never started.
    pub fn kept(&self) -> Option<String> {
        if self.start_error().is_some() {
            return None;
        }
        let why = self.fate.kept()?;
        if self.fate.lock_why().is_some() {
            return Some(why);
        }
        let Some(session) = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return Some(why);
        };
        let core = &session.core;
        let newest = core.next_generation().checked_sub(1)?;
        (core.holds.load(Ordering::SeqCst) == 0 && core.exit_status(newest).is_some())
            .then(|| ENDED_BY_ITSELF.to_string())
    }

    /// PRD #2662 M9a (re-audit R2): run `first` before the cleanup, whatever
    /// runs after it. When `first` says no (final audit, F1), the cleanup
    /// does not run: the host is left as it is, and the cleanup is kept for
    /// [`Self::end_withheld`].
    ///
    /// `first` runs holding the slot the cleanup is kept in (recheck R1), so
    /// a close that recorded itself meanwhile either finds the cleanup kept,
    /// once `first` has said no, or has already made `first` say yes.
    pub fn before_cleanup(&self, first: BeforeCleanup) {
        let mut cleanup = self.cleanup.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(then) = cleanup.take() {
            // Weak (PRD #2662 M9b): [`Self::keep_unless_closed`] keeps this
            // closure in the slot itself, which a strong handle would keep
            // alive, with the deck's state, after the launch is gone.
            let withheld = Arc::downgrade(&self.withheld);
            *cleanup = Some(Box::new(move || {
                let Some(withheld) = withheld.upgrade() else {
                    // The launch is gone, so no close can come to end the
                    // host: it is ended only when `first` lets it be.
                    return first().and_then(|()| then());
                };
                let mut slot = withheld.lock().unwrap_or_else(|e| e.into_inner());
                match first() {
                    Ok(()) => {
                        drop(slot);
                        then()
                    }
                    Err(why) => {
                        *slot = Some(then);
                        Err(why)
                    }
                }
            }));
        }
    }

    /// PRD #2662 M9a (recheck R1): whether a cleanup is held back for
    /// [`Self::end_withheld`]: the host was kept, and a close ends it.
    pub fn holds_back(&self) -> bool {
        self.withheld
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// PRD #2662 M9a (final audit, F1): run the cleanup a session that ended
    /// on its own held back ([`Self::before_cleanup`]), on a thread of its
    /// own, as the session's would have, or on this one when no thread can
    /// be started (recheck R1). Waits while the session is deciding whether
    /// to hold it back. `false` when none was held back.
    pub fn end_withheld(&self) -> bool {
        let Some(cleanup) = self
            .withheld
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        else {
            return false;
        };
        *PENDING_CLEANUPS.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        let job = Arc::new(Mutex::new(Some(cleanup)));
        let theirs = Arc::clone(&job);
        let spawned = if refuse_cleanup_thread() {
            Err(std::io::Error::other("refused by the test"))
        } else {
            std::thread::Builder::new()
                .name("agent-link-cleanup".into())
                .spawn(move || {
                    let cleanup = theirs.lock().unwrap_or_else(|e| e.into_inner()).take();
                    // What it says goes to what [`Self::then_after_cleanup`] added.
                    if let Some(cleanup) = cleanup {
                        let _ = cleanup();
                    }
                    cleanup_finished();
                })
                .map(drop)
        };
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "agent link: no thread for the held-back cleanup; it runs here");
            let cleanup = job.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(cleanup) = cleanup {
                let _ = cleanup();
            }
            cleanup_finished();
        }
        true
    }

    /// PRD #2662 M9a: run the cleanup now, without a session: stop the host
    /// or delete its actor, and say whether that was done. For an agent the
    /// daemon before this one left behind.
    pub fn remove_host(&self) -> Result<(), String> {
        let cleanup = self
            .cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| "its host is already being ended".to_string())?;
        cleanup()
    }

    /// PRD #2662 M9a: whether this launch's session was opened: until then
    /// nothing was asked of its host, nor of Substrate.
    pub fn opened(&self) -> bool {
        self.cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_none()
    }

    /// PRD #2662 M9a: adopt `generation` of an agent another daemon process
    /// started on this launch's host, whose boot id that daemon read as
    /// `boot_id`: a session that attaches to the running agent, and the PTY
    /// over it. Nothing is started on the host, and nothing is made in the
    /// cluster.
    pub fn adopt(
        &self,
        generation: u32,
        boot_id: String,
        start: RemoteStart,
    ) -> Result<AgentPty, AgentPtyError> {
        let cleanup = self
            .cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| AgentPtyError::Spawn("this agent host was already adopted".into()))?;
        let session = LinkSession::open_with(
            Arc::clone(&self.transport),
            self.hook_socket.clone(),
            self.attach_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            cleanup,
            (start.rows, start.cols),
            Arc::clone(&self.watcher),
            self.session_key.clone(),
            self.sleeper.clone(),
            Arc::clone(&self.net),
            OpenExtras {
                adopt_boot_id: self.never_started.is_none().then_some(boot_id),
                adopt_generation: self.never_started.is_none().then_some(generation),
                on_attached: None,
                adopt_unconfirmed: self.unconfirmed.clone(),
                restarted: Arc::clone(&self.restarted),
                start_failure: Arc::clone(&self.start_failure),
                fate: Arc::clone(&self.fate),
                #[cfg(test)]
                start_steps: self.start_steps.clone(),
            },
        )
        .map_err(|e| AgentPtyError::Spawn(format!("cannot start the agent link: {e}")))?;
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&session);
        let core = Arc::clone(&session.core);
        // So its first listing already says that it did not start.
        if let Some(why) = &self.never_started {
            let _gens = core.lock_gens();
            *core.start_failure() = Some(why.clone());
            *core.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.clone());
        }
        #[cfg(test)]
        if let Some(hold) = self
            .before_registration
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            hold();
        }
        let adopted = self.start_on(session, generation, start, false);
        // Registered, or failed and ending: either way the link may go on
        // (final review of M9a, finding 2).
        core.registered.store(true, Ordering::SeqCst);
        core.registered_now.notify_one();
        adopted
    }

    /// PRD #2662 M9a (final review, finding 2): run `hold` in
    /// [`Self::adopt`] after its session opened and before its generation
    /// is registered.
    #[cfg(test)]
    pub(crate) fn hold_registration(&self, hold: Box<dyn FnOnce() + Send>) {
        *self
            .before_registration
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(hold);
    }

    /// Test seam ([`StartStep`]).
    #[cfg(test)]
    fn with_start_steps(mut self, steps: StartSteps) -> Self {
        self.start_steps = Some(steps);
        self
    }

    /// PRD #2662 M5b: the agent works on a clone of `checkout`'s repository,
    /// made on its host before it starts. A host that cannot make one is
    /// refused at its greeting, so the agent never starts in an empty folder
    /// instead.
    pub fn with_checkout(mut self, checkout: super::frame::Checkout) -> Self {
        self.checkout = Some(checkout);
        self
    }

    /// PRD #2662 M5a (audit A11-2): its placement read the deck's settings
    /// at or after deck network revision `revision`. Set before
    /// [`Self::start`].
    pub fn with_deck_revision(self, revision: u64) -> Self {
        self.net.note_deck_revision(revision);
        self
    }

    /// PRD #2662 M5a (audit A12-1, A12-2): what the deck asked of this
    /// agent's network and could not put in force; `None` when nothing.
    pub fn network_note(&self) -> Option<String> {
        self.net.note()
    }

    /// PRD #2662 M5a: the agent may reach `allow` (its actor's policy as
    /// written at the start), and `policy` rewrites that policy when the agent's network changes. Set
    /// before [`Self::start`].
    pub fn with_network(self, allow: Vec<String>, policy: Option<Arc<dyn NetworkPolicy>>) -> Self {
        self.net.set(allow, policy);
        self
    }

    /// PRD #2662 M5a: the hosts the agent's network refused, as its host
    /// last reported them, the most recent first; `None` when there are none.
    pub fn blocked(&self) -> Option<Vec<crate::agent_pty::BlockedView>> {
        self.net.blocked()
    }

    /// PRD #2662 M5a: what the agent's network allows.
    #[cfg(test)]
    pub fn allow_list(&self) -> Vec<String> {
        self.net.allow_list()
    }

    /// PRD #2662 M5a: allow `host` (a host name or `*.` pattern) for this
    /// agent alone: queued for the agent's writer, which rewrites its
    /// actor's egress policy with it (Substrate applies that without a
    /// restart); once written, the host stops counting it and the card
    /// clears it. Refused at once, with nothing queued, when the agent's
    /// network would not take it with what is in force and queued, or with
    /// `in_flight`, the deck change being saved (audit A10-3, A11-3).
    pub fn allow_host(&self, host: &str, in_flight: net::InFlight<'_>) -> Result<Pending, String> {
        let host = crate::substrate::egress::validate_pattern(host)?;
        self.net.allow_for_agent(&host, in_flight)
    }

    /// PRD #2662 M5a (audit A10-3, A11-3): whether the deck's network
    /// settings `deck` would still make a policy Substrate takes for this
    /// agent, without writing or queuing anything: the preflight of a
    /// deck-wide allow, before the deck's settings are saved.
    pub fn deck_fits(
        &self,
        deck: &crate::substrate::settings::NetworkSettings,
    ) -> Result<(), String> {
        self.net.check(deck)
    }

    /// PRD #2662 M5a (audit A11-2, A12-1): a deck allow of `host` saved the
    /// deck's network settings `deck` at `revision`: queued for the agent's
    /// writer. A write that fails is shown on the card until a write of this
    /// revision or a later one succeeds.
    pub fn push_deck(
        &self,
        revision: u64,
        deck: crate::substrate::settings::NetworkSettings,
        host: &str,
    ) -> Pending {
        self.net.push_deck(revision, deck, Some(host))
    }

    /// PRD #2662 M5a (audit A11-2, A12-1, review R12-2): the deck's
    /// settings `deck`, saved at `revision`, are queued for this agent when
    /// the settings in force for it are older and nothing that new is
    /// queued: one placed from settings read before a save, or one a deck
    /// change missed.
    pub fn catch_up(&self, revision: u64, deck: &crate::substrate::settings::NetworkSettings) {
        self.net.catch_up(revision, deck);
    }

    /// PRD #2662 M5a (audit A10-2, review R12-1, R13-2): a restart of the
    /// agent on this host, under the deck's network settings `deck` as they
    /// now stand (read
    /// at deck network revision `revision`; superseded when newer ones are in
    /// force or queued, and left out when the agent missed them and they do
    /// not fit): the policy is rewritten from them and the hosts
    /// allowed for this agent alone, before the next generation starts.
    /// Answers why it could not be, in which case the old policy stays and
    /// the restart is to be refused; otherwise the change, which a restart
    /// refused afterwards undoes ([`RestartChange::undo`]).
    /// `access` is what the next generation signs in with, when it is another
    /// kind of agent or the deck was installed again with other credentials
    /// (Qodo 4896924938); `None` keeps what the policy has.
    pub async fn begin_restart(
        &self,
        deck: Option<(u64, crate::substrate::settings::NetworkSettings)>,
        access: Option<crate::substrate::credentials::Access>,
        in_flight: net::InFlight<'_>,
    ) -> Result<RestartChange, String> {
        self.net.begin_restart(deck, access, in_flight).await
    }

    /// What the running agent was started to sign in with through the
    /// gateway; `None` when its policy's writer keeps none.
    pub fn access(&self) -> Option<crate::substrate::credentials::Access> {
        self.net.access()
    }

    /// PRD #2662 M4: this host can sleep, by `sleeper`. Set before
    /// [`Self::start`].
    pub fn with_sleeper(mut self, sleeper: Arc<dyn Sleeper>) -> Self {
        self.sleeper = Some(sleeper);
        self
    }

    /// PRD #2662 M4 (review R5-2, A5-3): the link's activity count now, to
    /// pass to [`Self::try_sleep_since`] once a decision to sleep taken from
    /// what the pane looks like now is made. `None` when the session is not
    /// running.
    pub fn activity_mark(&self) -> Option<u64> {
        self.live_session().map(|s| s.core.activity_mark())
    }

    /// PRD #2662 M4 (review R5-2, A5-3): ask the link to put the host to
    /// sleep, once its connection is idle, for a decision taken at activity
    /// count `mark` ([`Self::activity_mark`]). `false` when it cannot (no
    /// sleeper, not connected, already sleeping or asked) and when anything
    /// counted since (a wake, a shown pane, mail, output, a hook, a
    /// command, [`Self::note_activity`]), and cancelled by anything counted
    /// after it and before the suspend.
    pub fn try_sleep_since(&self, mark: u64) -> bool {
        self.live_session().is_some_and(|s| s.core.ask_sleep(mark))
    }

    /// PRD #2662 M4: something happened for the agent the link does not
    /// carry (a client hid its pane): count it as activity.
    pub fn note_activity(&self) {
        if let Some(session) = self.live_session() {
            session.core.bump_activity();
        }
    }

    /// PRD #2662 M4: ask a sleeping (or falling asleep) host to wake.
    /// Returns at once; does nothing to an awake host, and cancels a sleep
    /// asked for and not begun. A [`WakeTrigger::Delivery`] does not retry a
    /// failed wake before its backoff ends.
    pub fn wake(&self, trigger: WakeTrigger) {
        if let Some(session) = self.live_session() {
            session.core.wake(trigger);
        }
    }

    /// PRD #2662 M4: [`Self::wake`] for work for the agent
    /// ([`WakeTrigger::Delivery`]), with `need`: whether any work for the
    /// agent still needs its host. Audit A7-3: once a failed wake's backoff
    /// ends, the link retries it by itself only while `need` says so, so
    /// work retired meanwhile (a cancelled message) no longer wakes it.
    pub fn wake_for_delivery(&self, need: DeliveryNeed) {
        if let Some(session) = self.live_session() {
            session.core.set_delivery_need(need);
            session.core.wake(WakeTrigger::Delivery);
        }
    }

    /// PRD #2662 M4: how long ago the link last carried anything for the
    /// agent: output, keystrokes, a hook, a command or mail from it. `None`
    /// before [`Self::start`] and after the session ended.
    pub fn quiet_for(&self) -> Option<Duration> {
        self.live_session().map(|s| s.core.quiet_for())
    }

    /// PRD #2662 M4: whether this host can sleep at all.
    pub fn can_sleep(&self) -> bool {
        self.sleeper.is_some()
    }

    /// PRD #2662 M4: whether a sleep is asked for, under way, or the agent
    /// sleeps (or is being woken, or could not be): anything but awake.
    pub fn sleeping(&self) -> bool {
        self.live_session()
            .is_some_and(|s| s.core.lock_sleep().phase != SleepPhase::Awake)
    }

    /// PRD #2662 M4: why the deck could not wake the agent, while it could
    /// not.
    pub fn wake_error(&self) -> Option<String> {
        let session = self.live_session()?;
        let sleep = session.core.lock_sleep();
        match &sleep.phase {
            SleepPhase::WakeFailed(why) => Some(why.clone()),
            _ => None,
        }
    }

    /// PRD #2662 M4 (review R5-9): a `dot-agent-deck` command from the agent is in flight (the deck's
    /// own admitted inbox waiter is not one).
    pub fn commands_open(&self) -> bool {
        self.live_session().is_some_and(|s| s.core.commands_open())
    }

    /// PRD #2662 M4 (review R5-9): keystrokes the host has not written to the agent yet.
    pub fn input_outstanding(&self) -> bool {
        self.live_session()
            .is_some_and(|s| s.core.input_outstanding())
    }

    /// PRD #2662 M5b: the agent's project is being checked out on its host.
    pub fn checking_out(&self) -> bool {
        self.live_session().is_some_and(|s| s.core.checking_out())
    }

    /// PRD #2662 M4: the deck's own admitted inbox waiters on this link's
    /// open connections, as the host attested who opened each
    /// ([`conns::deck_waiter`]). The sleep check does not count what the
    /// process table bears out of them.
    pub fn deck_waiters(&self) -> Vec<crate::substrate::sleep::DeckWaiter> {
        self.live_session()
            .map(|s| s.core.deck_waiters())
            .unwrap_or_default()
    }

    /// PRD #2662 M9a: the daemon is going, and leaves this agent running on
    /// its host for the next daemon process to adopt. What was queued for
    /// the host is given [`LEAVE_FLUSH`] to reach it; then the session ends
    /// without stopping the host or deleting its actor, and no signal of the
    /// teardown reaches the agent.
    pub fn leave(&self) {
        let Some(session) = self.live_session() else {
            return;
        };
        session.core.leaving.store(true, Ordering::SeqCst);
        let deadline = std::time::Instant::now() + LEAVE_FLUSH;
        while session.core.end.out_pending()
            && session.core.link_state() == LinkState::Connected
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        session.end();
    }

    fn live_session(&self) -> Option<Arc<LinkSession>> {
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
    }

    /// PRD #2662 M3: the terminal of the generation [`Self::start`] started
    /// last, as its doorbell reads it: its mode and its writes, as the host
    /// attests them.
    pub fn terminal(&self) -> Option<Arc<dyn crate::doorbell_generation::RemoteTerminal>> {
        self.terminal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Hand the agent's attach connections to `service`, the daemon's AGENT
    /// attach endpoint. Without it they are refused. Set before
    /// [`Self::start`].
    pub fn serve_attach_with(&self, service: AgentAttachService) {
        // PRD #2662 M9a: a session already open (an agent adopted before the
        // daemon served its endpoints) takes it from now on too.
        if let Some(session) = self.live_session() {
            *session
                .core
                .attach_service
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&service));
        }
        *self
            .attach_service
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    /// Attach with `key`: the key whose [`super::claim_commitment`] the host
    /// was created with, so the host admits this session's first attach and
    /// nobody else's.
    pub fn with_session_key(mut self, key: String) -> Self {
        self.session_key = Some(key);
        self
    }

    /// Call `watcher` with the link's state now and on each later change.
    /// The first call is made under the lock a change calls it under, so a
    /// link that connects meanwhile is told after it rather than to nobody.
    pub fn watch_link(&self, watcher: LinkWatcher) {
        let mut slot = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        watcher(self.link_state());
        *slot = Some(watcher);
    }

    /// Where the link stands: [`LinkState::Starting`] before
    /// [`Self::start`], and after the session ended.
    pub fn link_state(&self) -> LinkState {
        if self.start_error().is_some() {
            return LinkState::StartFailed;
        }
        self.session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
            .map(|s| s.link_state())
            .unwrap_or(LinkState::Starting)
    }

    /// PRD #2662 M9a: why the agent never started, the words its pane's last
    /// line says ([`LinkState::StartFailed`]); `None` for an agent that did,
    /// or has not finished starting.
    pub fn start_error(&self) -> Option<String> {
        let why = self.start_failure.lock().unwrap_or_else(|e| e.into_inner());
        why.as_ref().map(|why| why.0.clone())
    }

    /// The record's view of this placement ([`crate::agent_pty::AgentRecord::placement`]).
    pub fn view(&self) -> crate::agent_pty::PlacementView {
        use crate::agent_pty::LinkView;
        let kept = self.kept();
        let link = match (&kept, self.link_state().view()) {
            (Some(_), _) if self.fate.lock_why().is_some() => LinkView::Failed,
            (Some(_), _) => LinkView::Ended,
            (None, link) => link,
        };
        let lost = self.lost().filter(|_| kept.is_some());
        let out_of_memory = lost == Some(HostEnd::OutOfMemory);
        let (lost, kept) = match lost {
            Some(_) => (kept, None),
            None => (None, kept),
        };
        crate::agent_pty::PlacementView {
            start_again: (link == LinkView::StartFailed || out_of_memory)
                && self.start_again.load(Ordering::SeqCst),
            lost,
            out_of_memory,
            link,
            wake_error: self.wake_error(),
            start_error: self.start_error(),
            no_room: link == LinkView::StartFailed && self.no_room(),
            kept,
            blocked: self.blocked(),
            network_note: self.network_note(),
            restarted: self.restarted(),
            size: self.size.clone(),
            usage: self.usage().filter(|_| link == LinkView::Connected),
        }
    }

    /// Whether its start failed for want of room in the cluster
    /// ([`LinkTransport::no_room`]).
    pub fn no_room(&self) -> bool {
        self.transport.no_room()
    }

    /// PRD #2662 M9i: what its sandbox uses, for [`Self::view`].
    fn usage(&self) -> Option<crate::agent_pty::SandboxUse> {
        self.live_session()?.core.procs.used()?.against(&self.size)
    }

    /// PRD #2662 M4: the host's process table ([`LinkSession::procs`]);
    /// `None` when the session is not running. The clients are told when what
    /// they show of the sandbox's use ([`Self::view`]) changed with it. It is
    /// nothing that happens for the agent, so it delays no sleep.
    pub async fn procs(&self) -> Option<super::frame::ProcsReply> {
        let session = self.live_session()?;
        let line = || self.usage().map(|used| used.line());
        let before = line();
        let reply = session.procs().await;
        if line() != before {
            session.core.poke_watcher();
        }
        reply
    }

    /// Keep this launch's session (and so its host, or its actor) alive while
    /// a restart replaces the agent on it: dropping the outgoing generation's
    /// child would otherwise end the session ([`RemoteChild`]). `None` when
    /// the session has already ended, or was never started. Also (PRD #2662
    /// M9b) when its link was lost for good: no next generation could start,
    /// and the pane is what a person closes to delete the kept host.
    pub fn hold(&self) -> Option<SessionHold> {
        let session = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()?;
        if session.core.link_state() == LinkState::Failed {
            return None;
        }
        session.core.keep()?;
        session.core.holds.fetch_add(1, Ordering::SeqCst);
        Some(SessionHold { session })
    }

    /// Start the agent on the host: a session that connects in the
    /// background, and the PTY over it, as generation 1. PRD #2662 M3: on a
    /// launch whose session is still alive (a restart of the pane, which
    /// holds it with [`Self::hold`] across the old generation's teardown),
    /// the next generation starts on that same session instead, so the agent
    /// restarts in the same host, or the same actor, keeping its volume.
    pub fn start(&self, start: RemoteStart) -> Result<AgentPty, AgentPtyError> {
        // PRD #2662 M9a: a new generation is a new run; the restart was the
        // adopted one's.
        *self.restarted.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let live = self
            .session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
            .filter(|s| !s.core.stopping.load(Ordering::SeqCst));
        if let Some(session) = live {
            let generation = session.core.next_generation();
            return self.start_on(session, generation, start, true);
        }
        let cleanup = self
            .cleanup
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .ok_or_else(|| AgentPtyError::Spawn("this agent host was already started".into()))?;
        let session = LinkSession::open_with(
            Arc::clone(&self.transport),
            self.hook_socket.clone(),
            self.attach_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            cleanup,
            (start.rows, start.cols),
            Arc::clone(&self.watcher),
            self.session_key.clone(),
            self.sleeper.clone(),
            Arc::clone(&self.net),
            OpenExtras {
                adopt_boot_id: None,
                adopt_generation: None,
                on_attached: self
                    .on_attached
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take(),
                adopt_unconfirmed: Vec::new(),
                restarted: Arc::clone(&self.restarted),
                start_failure: Arc::clone(&self.start_failure),
                fate: Arc::clone(&self.fate),
                #[cfg(test)]
                start_steps: self.start_steps.clone(),
            },
        )
        .map_err(|e| AgentPtyError::Spawn(format!("cannot start the agent link: {e}")))?;
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(&session);
        self.start_on(session, 1, start, true)
    }

    /// Start `generation` of the agent on `session`, and the PTY over it;
    /// without `run`, the PTY over the generation already running there
    /// (PRD #2662 M9a).
    fn start_on(
        &self,
        session: Arc<LinkSession>,
        generation: u32,
        start: RemoteStart,
        run: bool,
    ) -> Result<AgentPty, AgentPtyError> {
        // Counted before anything can fail, so the child's drop (on any
        // path below) is what lets the session go.
        let child = RemoteChild::new(Arc::clone(&session), generation);
        let allow = self.net.start_list(generation);
        let spec = StartSpec {
            generation,
            agent_type: start.agent_type,
            command: start.command.clone(),
            shell: start.shell,
            cwd: if self.pass_cwd { start.cwd } else { None },
            env: start.env,
            rows: start.rows,
            cols: start.cols,
            role: start.role,
            allow: allow.hosts,
            allow_revision: allow.stamp.revision,
            checkout: self.checkout.clone(),
        };
        let reader = session.start_generation(spec, start.receipt_spool, run)?;
        let reads_last_line = Some(Arc::clone(&reader.last_line));
        *self.terminal.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(mode::Terminal {
            mode: Arc::clone(&session.core.mode),
            keys: Arc::clone(&session.core.keys),
            core: Arc::downgrade(&session.core),
            generation,
        }));
        let argv = start
            .command
            .map(|c| vec![std::ffi::OsString::from(c)])
            .unwrap_or_default();
        Ok(AgentPty {
            child: Box::new(child),
            master: Box::new(RemoteMaster {
                session: Arc::clone(&session),
            }),
            writer: Box::new(RemoteWriter {
                session: Arc::clone(&session),
                generation,
            }),
            reader: Box::new(reader),
            reads_last_line,
            process_group: crate::platform::proc::AgentProcessGroup::adopt(None),
            argv,
            #[cfg(target_os = "linux")]
            opened: None,
            launch_dir: None,
            launch_dir_moved_from: None,
            launch_dir_identity: None,
        })
    }
}

/// TEST: [`RemoteLaunch::end_withheld`] finds no thread to start
/// (recheck of M9a, R1).
#[cfg(test)]
pub(crate) static REFUSE_CLEANUP_THREAD: AtomicBool = AtomicBool::new(false);

fn refuse_cleanup_thread() -> bool {
    #[cfg(test)]
    {
        REFUSE_CLEANUP_THREAD.load(Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Link sessions whose cleanup has not finished yet, across the process:
/// what [`wait_for_cleanups`] waits on.
static PENDING_CLEANUPS: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

fn cleanup_finished() {
    let (count, done) = &PENDING_CLEANUPS;
    let mut count = count.lock().unwrap_or_else(|e| e.into_inner());
    *count = count.saturating_sub(1);
    done.notify_all();
}

/// Wait until every link session in this process has stopped and run its
/// cleanup (for an agent in Substrate, deleting its actor), or until
/// `deadline`. The daemon's shutdown calls it after stopping its agents, so
/// it does not exit while an actor's delete is still on its way. Returns how
/// many cleanups were still pending at the deadline.
pub fn wait_for_cleanups(deadline: std::time::Instant) -> usize {
    let (count, done) = &PENDING_CLEANUPS;
    let mut count = count.lock().unwrap_or_else(|e| e.into_inner());
    while *count > 0 {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        count = done
            .wait_timeout(count, left)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    *count
}

/// One remote pane's link, kept across reconnects. Dropping the last handle
/// stops it and runs the launch's cleanup.
pub struct LinkSession {
    core: Arc<Core>,
}

impl std::fmt::Debug for LinkSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkSession")
            .field("transport", &self.core.transport.describe())
            .field("link", &self.core.link_state())
            .finish_non_exhaustive()
    }
}

struct Core {
    transport: Arc<dyn LinkTransport>,
    hook_socket: Option<PathBuf>,
    /// This pane's share of the relays ([`RELAYS_PER_PANE`]).
    relays: Arc<Semaphore>,
    session_key: String,
    /// The host process the session attached to first: a different one
    /// means the host restarted, and its agent and its log with it.
    boot_id: Mutex<Option<String>>,
    end: Arc<LinkEnd>,
    gens: Mutex<HashMap<u32, Gen>>,
    exited: Condvar,
    size: Mutex<(u16, u16)>,
    link: AtomicU8,
    stopping: AtomicBool,
    stop: Notify,
    /// Why the session ended for good, once it has: a generation started
    /// after that ends at once with it.
    failed: Mutex<Option<Reason>>,
    cleanup: Mutex<Option<Cleanup>>,
    watcher: Arc<Mutex<Option<LinkWatcher>>>,
    /// PRD #2662 M5a: the agent's network, which the host's reports of
    /// refused names update.
    net: Arc<NetState>,
    /// The keystroke bytes pushed to the log since the session opened.
    in_sent: Mutex<u64>,
    /// The daemon's AGENT attach endpoint, for the agent's attach
    /// connections.
    attach_service: Mutex<Option<AgentAttachService>>,
    /// The logical connections open now, by the host's number.
    conns: Mutex<HashMap<u32, conns::OpenConn>>,
    /// What keeps the session alive: one for each generation's child the
    /// deck still holds ([`RemoteChild`]) and each restart's
    /// [`SessionHold`]. The last to let go ends the session.
    keepers: Mutex<u32>,
    /// Whether the host was ever attached: until then it is sent no mail
    /// ([`super::mail::MailLink`]).
    greeted: Arc<AtomicBool>,
    /// PRD #2662 M3: each running generation's receipts
    /// ([`super::mail::MailLink`]), by generation.
    mails: Mutex<HashMap<u32, Arc<super::mail::MailLink>>>,
    /// Review R8-3, R8-4: a pump runs on a connection to the host, so the
    /// link carries frames to it. Written and read under [`Self::mails`]'s
    /// lock, so each mailbox is told every change, in order.
    pump_up: AtomicBool,
    /// Test seam: see [`Core::run_adopt_hook`].
    #[cfg(test)]
    adopt_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// PRD #2662 M3: the host's answers about its terminal, for the
    /// doorbell ([`mode::ModeEvidence`]).
    mode: Arc<mode::ModeEvidence>,
    /// Its answers about its Codex's key bindings ([`ring_keys::KeysAsker`]).
    keys: Arc<ring_keys::KeysAsker>,
    /// PRD #2662 M4: the daemon's questions about the host's processes, for
    /// the sleep check ([`procs::ProcsAsker`]).
    procs: Arc<procs::ProcsAsker>,
    /// PRD #2662 M4: how the host sleeps; `None` for one that never does.
    sleeper: Option<Arc<dyn Sleeper>>,
    /// PRD #2662 M4: where the pane stands between awake and asleep. Only
    /// [`Core::run_link`] suspends, resumes or dials, so the three never
    /// overlap for one pane.
    sleep: Mutex<SleepState>,
    /// Told when a sleep is asked for ([`Core::ask_sleep`]).
    sleep_asked: Notify,
    /// Told when a sleeping host is asked to wake ([`Core::wake`]).
    wake: Notify,
    /// Audit A7-3: whether work for the agent still needs its host, as the
    /// latest [`RemoteLaunch::wake_for_delivery`] said; `None` until one
    /// does, when a delivery's need lasts until the host wakes.
    delivery_need: Mutex<Option<DeliveryNeed>>,
    /// When the link last carried anything for the agent.
    last_activity: Mutex<std::time::Instant>,
    /// PRD #2662 M4 (review R5-2, A5-3): counts every [`Core::bump_activity`],
    /// so a sleep decided from what the pane looked like at one count is
    /// refused once anything happened since ([`RemoteLaunch::activity_mark`],
    /// [`RemoteLaunch::try_sleep_since`]).
    activity_epoch: std::sync::atomic::AtomicU64,
    /// The restarts holding the session now ([`SessionHold`]): a signal to a
    /// sleeping agent while one is held is a restart, which wakes it, and
    /// otherwise a stop, which does not.
    holds: std::sync::atomic::AtomicU32,
    /// PRD #2662 M9a: this session adopts a host another daemon process
    /// started, until its first attach ([`RemoteLaunch::adopt`]).
    adopting: AtomicBool,
    /// PRD #2662 M9a: the daemon is going and leaves the agent running for
    /// the next one: no signal reaches it, and the cleanup does not run
    /// ([`RemoteLaunch::leave`]).
    leaving: AtomicBool,
    /// PRD #2662 M9a: told the host's boot id at the first attach, so the
    /// deck's actor map records the agent as started.
    on_attached: Mutex<Option<OnAttached>>,
    /// PRD #2662 M9a: the generation an adopting session registered, which
    /// the host must be running ([`OpenExtras::adopt_generation`]).
    adopt_generation: Option<u32>,
    /// PRD #2662 M9a: the messages an adopted agent had not confirmed, which
    /// the clients name below the restart line ([`RemoteLaunch::restarted`]).
    adopt_unconfirmed: Vec<String>,
    /// PRD #2662 M9a: set once the adoption was greeted
    /// ([`RemoteLaunch::restarted`]).
    restarted: Restarted,
    /// PRD #2662 M9a (final review, finding 2): the adopted generation is
    /// registered, so a greeting has a pane to name the restart and the
    /// unconfirmed messages in. An adopting session attempts nothing before.
    registered: AtomicBool,
    registered_now: Notify,
    /// PRD #2662 M9a: why the agent never started, for its launch to keep
    /// ([`RemoteLaunch::start_error`]). Set and cleared under [`Self::gens`]'s
    /// lock, so it speaks of the newest generation.
    start_failure: StartFailure,
    /// PRD #2662 M9b: its launch's ([`Fate`]).
    fate: Arc<Fate>,
    /// Test seam ([`StartStep`]).
    #[cfg(test)]
    start_steps: Option<StartSteps>,
}

/// The host of [`RemoteLaunch::never_started`]: none, for this reason.
#[derive(Debug)]
struct NeverStarted {
    why: String,
    no_room: bool,
}

impl LinkTransport for NeverStarted {
    fn prepare(&self) -> super::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Err(self.why.clone()) })
    }

    fn no_room(&self) -> bool {
        self.no_room
    }

    fn dial(
        &self,
    ) -> super::transport::BoxFuture<'_, std::io::Result<Box<dyn super::transport::LinkIo>>> {
        Box::pin(async { Err(std::io::Error::other(self.why.clone())) })
    }

    fn describe(&self) -> String {
        "an agent that did not start".to_string()
    }
}

/// PRD #2662 M9a: what ends an agent's host once its session ends: stops
/// it, or deletes its actor. `Err` says why that was not done (security audit
/// of M9a part 2, finding 6).
pub type Cleanup = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// PRD #2662 M9a: run before a [`Cleanup`] ([`RemoteLaunch::before_cleanup`]);
/// `Err` says why the cleanup must not run yet.
pub type BeforeCleanup = Box<dyn FnOnce() -> Result<(), String> + Send>;

/// PRD #2662 M9a: told after a [`Cleanup`] whether it ended the host.
pub type AfterCleanup = Box<dyn FnOnce(&Result<(), String>) + Send>;

/// PRD #2662 M9a: asked before an agent is closed ([`RemoteLaunch::gate_close`]);
/// `Err` says why it may not be.
pub type CloseGate = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

/// PRD #2662 M9a: why a host running another generation of the agent than
/// the deck saved is not adopted.
const ADOPTED_ANOTHER_GENERATION: &str = "the agent was restarted in its pane while DOT Deck \
     restarted, and DOT Deck did not save which start of it runs there, so it cannot be taken \
     back";

/// PRD #2662 M9a: why a host from before adoption is not adopted.
const HOST_BEFORE_ADOPTION: &str = "the agent image's dot-agent-deck is too old to be taken \
     back after DOT Deck restarts, so the agent cannot be taken back; rebuild the image to keep \
     agents across restarts";

/// Why a host of another link version, with no agent in it, is given up.
pub(super) fn cannot_talk_to_the_image(why: &str) -> String {
    format!(
        "the agent image's dot-agent-deck cannot talk to this daemon ({why}): rebuild the image"
    )
}

/// PRD #2662 M9b: why an agent that runs in an image of another link version
/// cannot be reached, as after an upgrade of the deck across such a change.
/// The deck's saved record of it stays as it was, so the version before can
/// adopt it again.
fn cannot_talk_to_a_running_agent(detail: &str) -> String {
    format!(
        "this version of DOT Deck cannot talk to the dot-agent-deck in the agent's image \
         ({detail}). Going back to the version of DOT Deck that started it can take the agent back"
    )
}

/// PRD #2662 M9a: told the host's boot id at a session's first attach,
/// before the host is sent the agent's start. `Err` says why the agent must
/// not be started (PRD #2662 M9b): its start then fails.
type OnAttached = Box<dyn FnOnce(&str) -> Result<(), String> + Send>;

/// PRD #2662 M9a: told how the agent's card stands each time the deck applies
/// a report of it (review of M9a part 2, findings 7 and re-review 1).
pub type StatusSaver =
    Arc<dyn Fn(&str, &crate::substrate::cluster_state::SavedStatus) + Send + Sync>;

/// PRD #2662 M9a: the generation taken back after the deck restarted, and its
/// unconfirmed messages ([`RemoteLaunch::restarted`]).
type Restarted = Arc<Mutex<Option<(u32, crate::agent_pty::RestartedView)>>>;

/// PRD #2662 M9a: what a session opened to adopt a running host, or to tell
/// the deck its first attach, starts with ([`LinkSession::open_with`]).
#[derive(Default)]
struct OpenExtras {
    /// The host's boot id, as the daemon that started it read it.
    adopt_boot_id: Option<String>,
    /// The generation the deck's actor map saved for it, whose agent id and
    /// capability the adoption registers.
    adopt_generation: Option<u32>,
    on_attached: Option<OnAttached>,
    /// The ids of the messages the agent had not confirmed when the daemon
    /// before this one went.
    adopt_unconfirmed: Vec<String>,
    /// Set once the adoption was greeted.
    restarted: Restarted,
    /// Where the session records why the agent never started.
    start_failure: StartFailure,
    /// What decides whether the host is kept ([`Fate`]).
    fate: Arc<Fate>,
    #[cfg(test)]
    start_steps: Option<StartSteps>,
}

/// PRD #2662 M9a: how long a leaving session waits for the host to take what
/// it queued (keystrokes typed just before the deck went).
const LEAVE_FLUSH: Duration = Duration::from_secs(1);

/// PRD #2662 M4: one pane's way between awake and asleep.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SleepPhase {
    Awake,
    /// A sleep was asked for: the pump ends, and the link suspends the host
    /// if nothing happened since the ask.
    Asked,
    /// The sleeper is suspending the host.
    Suspending,
    Asleep,
    /// The sleeper is resuming the host.
    Waking,
    /// The host could not be woken, for this reason.
    WakeFailed(String),
}

/// How [`Core::reconcile`] ended.
#[derive(Debug)]
enum Reconciled {
    Answer(AfterFailedSuspend),
    /// A wake was asked before the answer came.
    Woken,
    /// The session is ending.
    Stop,
}

#[derive(Debug)]
struct SleepState {
    phase: SleepPhase,
    /// The activity count ([`Core::activity_epoch`]) the sleep now asked for
    /// was decided at: anything that happened since cancels it.
    asked_epoch: Option<u64>,
    /// A wake arrived while the host was falling asleep or asleep.
    wake_asked: bool,
    /// Before this, a [`WakeTrigger::Delivery`] does not retry a failed wake.
    retry_at: Option<std::time::Instant>,
    /// The wait the next failed wake sets.
    retry_wait: Duration,
    /// Qodo finding 2: a [`WakeTrigger::Delivery`] arrived while the host
    /// was falling asleep, asleep, waking (review R8-2, audit A7-2) or
    /// failing to wake, and it has not woken since. Mail handed to the
    /// agent's inbox waiter asks for its wake once and is no longer queued,
    /// so nothing else would ask again: while this is set, a failed wake is
    /// retried by the link itself once its backoff ends, if work for the
    /// agent still needs its host then ([`Core::delivery_need`], audit A7-3).
    delivery_pending: bool,
    /// Review R9-1: counts each [`WakeTrigger::Delivery`] that sets
    /// `delivery_pending`, so a retry that found no work still needing the
    /// host (asked with no lock held) clears it only when no delivery came
    /// in while it asked.
    delivery_epoch: u64,
    /// Audit A7-1: when a host whose state could not be read after a failed
    /// suspend is asked again; `None` once its state is known.
    reconcile_at: Option<std::time::Instant>,
    /// The wait the next unreadable answer sets.
    reconcile_wait: Duration,
}

impl Default for SleepState {
    fn default() -> Self {
        Self {
            phase: SleepPhase::Awake,
            asked_epoch: None,
            wake_asked: false,
            retry_at: None,
            retry_wait: WAKE_RETRY_FIRST,
            delivery_pending: false,
            delivery_epoch: 0,
            reconcile_at: None,
            reconcile_wait: RECONCILE_RETRY_FIRST,
        }
    }
}

/// How a pump ended.
enum Pumped<E> {
    Ended(E),
    Sleep,
    Stop,
}

/// Review R6-1: the end of the pump's delivery queue that [`Core::consume`]
/// reads, behind a lock that [`Core::sleep_and_wake`] takes too. Taking a
/// frame and counting it as activity happen under the lock with no wait
/// between them, so while the lock is held, every frame the pump admitted is
/// either still queued or already counted.
struct Inlet(Mutex<mpsc::Receiver<Inbound>>);

impl Inlet {
    fn new(rx: mpsc::Receiver<Inbound>) -> Self {
        Self(Mutex::new(rx))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, mpsc::Receiver<Inbound>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The next frame, counted by `count` before the lock is let go; `None`
    /// once the pump's side is gone.
    async fn next(&self, count: impl Fn(&Inbound)) -> Option<Inbound> {
        std::future::poll_fn(|cx| {
            let mut rx = self.lock();
            match rx.poll_recv(cx) {
                std::task::Poll::Ready(Some(item)) => {
                    count(&item);
                    std::task::Poll::Ready(Some(item))
                }
                other => other,
            }
        })
        .await
    }
}

/// Returns at `at`, or never when there is none.
async fn until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// A connection attached to the host, and the input it had applied.
type Attached = (
    super::transport::LinkSocket<Box<dyn super::transport::LinkIo>>,
    u64,
);

/// How a sleep ended.
enum Slept {
    /// The host is awake (it never slept, or it woke): dial it.
    Awake,
    /// Qodo finding 4884343857: a wake the sleeper could not perform reached
    /// the host by an attach: carry on over this connection.
    Attached(Box<Attached>),
    /// The session is ending.
    Stop,
}

/// The pane and spawn a link's relayed status events are bound to, read
/// from the generation's start ([`StatusOwner::of`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StatusOwner {
    pub pane_id: Option<String>,
    pub agent_id: Option<String>,
    pub token: Option<String>,
}

impl StatusOwner {
    /// The owner `env` (a generation's start environment) names.
    pub(crate) fn of(env: &[(String, String)]) -> Self {
        let get = |name: &str| {
            env.iter()
                .rev()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.is_empty())
        };
        Self {
            pane_id: get(crate::agent_pty::DOT_AGENT_DECK_PANE_ID),
            agent_id: get(crate::agent_pty::DOT_AGENT_DECK_AGENT_ID),
            token: get(crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY),
        }
    }
}

#[derive(Default)]
struct Gen {
    out: Option<mpsc::Sender<PaneText>>,
    exit: Option<ExitStatus>,
    /// PRD #2662 M9b: its agent ran: the host said it started, or may have
    /// said so among what its log lost, or its greeting says it did
    /// ([`Core::note_ran`]).
    started: bool,
    /// Identity, fixed when the generation starts (review SF-R2-1, re-audit
    /// N2): whom its relayed status events and its connections are from, the
    /// pane, the agent and the hook capability the daemon started it with.
    owner: StatusOwner,
    /// PRD #2662 M5b: its project is still being checked out: the host has
    /// said neither that the agent started nor that it ended.
    preparing: bool,
    /// The agent type the daemon started it as, as the hook socket spells it
    /// (`claude_code`, `codex`): a relayed status event naming another is
    /// refused. `None` when the daemon named none.
    agent_type: Option<String>,
}

/// What a generation's reader is handed.
#[derive(Debug)]
enum PaneText {
    /// The agent's output, or a line of the deck's beside it.
    Output(Vec<u8>),
    /// PRD #2662 M9b: the deck's last line, which says why the generation
    /// ended ([`AgentPty::reads_last_line`]). Made by [`Reason::last_line`].
    LastLine(Vec<u8>),
}

/// What a hook or connection the host admitted is bound to: the identity of
/// the generation it came from, read with the check that it may still reach
/// the daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Identity {
    owner: StatusOwner,
    agent_type: Option<String>,
}

/// The generation a hook or connection the host admitted for `tagged` is
/// bound to, if it may reach the daemon. Tagged (review SF1): that
/// generation, only while it is the newest the daemon started and has not
/// exited. Untagged (made before any generation started): the newest
/// generation still running, if any.
fn live_generation(gens: &HashMap<u32, Gen>, tagged: Option<u32>) -> Option<&Gen> {
    match tagged {
        Some(tagged) => gens
            .get(&tagged)
            .filter(|g| g.exit.is_none() && gens.keys().all(|n| *n <= tagged)),
        None => gens
            .iter()
            .filter(|(_, g)| g.exit.is_none())
            .max_by_key(|(n, _)| **n)
            .map(|(_, g)| g),
    }
}

impl LinkSession {
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn open(
        transport: Arc<dyn LinkTransport>,
        hook_socket: Option<PathBuf>,
        attach_service: Option<AgentAttachService>,
        cleanup: Box<dyn FnOnce() + Send>,
        size: (u16, u16),
        watcher: Arc<Mutex<Option<LinkWatcher>>>,
        session_key: Option<String>,
        sleeper: Option<Arc<dyn Sleeper>>,
        net: Arc<NetState>,
    ) -> std::io::Result<Arc<Self>> {
        Self::open_with(
            transport,
            hook_socket,
            attach_service,
            Box::new(move || {
                cleanup();
                Ok(())
            }),
            size,
            watcher,
            session_key,
            sleeper,
            net,
            OpenExtras::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_with(
        transport: Arc<dyn LinkTransport>,
        hook_socket: Option<PathBuf>,
        attach_service: Option<AgentAttachService>,
        cleanup: Cleanup,
        size: (u16, u16),
        watcher: Arc<Mutex<Option<LinkWatcher>>>,
        session_key: Option<String>,
        sleeper: Option<Arc<dyn Sleeper>>,
        net: Arc<NetState>,
        extras: OpenExtras,
    ) -> std::io::Result<Arc<Self>> {
        let adopting = extras.adopt_boot_id.is_some();
        if adopting {
            extras.fate.may_have_run.store(true, Ordering::SeqCst);
        }
        let session_key = match session_key {
            Some(key) => key,
            None => super::random_hex(32)?,
        };
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let mode = Arc::new(mode::ModeEvidence::new(Arc::clone(&end)));
        let keys = Arc::new(ring_keys::KeysAsker::new(Arc::clone(&end)));
        let procs = Arc::new(procs::ProcsAsker::new(Arc::clone(&end)));
        let core = Arc::new(Core {
            transport,
            hook_socket,
            relays: Arc::new(Semaphore::new(RELAYS_PER_PANE)),
            session_key,
            boot_id: Mutex::new(extras.adopt_boot_id),
            end,
            gens: Mutex::new(HashMap::new()),
            exited: Condvar::new(),
            size: Mutex::new(size),
            // An adopted agent is running: its pane is not starting, it is
            // being reached again.
            link: AtomicU8::new(if adopting {
                LinkState::Reconnecting as u8
            } else {
                LinkState::Starting as u8
            }),
            stopping: AtomicBool::new(false),
            stop: Notify::new(),
            failed: Mutex::new(None),
            cleanup: Mutex::new(Some(cleanup)),
            watcher,
            in_sent: Mutex::new(0),
            attach_service: Mutex::new(attach_service),
            conns: Mutex::new(HashMap::new()),
            keepers: Mutex::new(0),
            greeted: Arc::new(AtomicBool::new(false)),
            mails: Mutex::new(HashMap::new()),
            pump_up: AtomicBool::new(false),
            #[cfg(test)]
            adopt_hook: Mutex::new(None),
            mode,
            keys,
            procs,
            sleeper,
            sleep: Mutex::new(SleepState::default()),
            sleep_asked: Notify::new(),
            wake: Notify::new(),
            delivery_need: Mutex::new(None),
            last_activity: Mutex::new(std::time::Instant::now()),
            activity_epoch: std::sync::atomic::AtomicU64::new(0),
            holds: std::sync::atomic::AtomicU32::new(0),
            net,
            adopting: AtomicBool::new(adopting),
            leaving: AtomicBool::new(false),
            on_attached: Mutex::new(extras.on_attached),
            adopt_generation: extras.adopt_generation,
            start_failure: extras.start_failure,
            fate: extras.fate,
            #[cfg(test)]
            start_steps: extras.start_steps,
            adopt_unconfirmed: extras.adopt_unconfirmed,
            restarted: extras.restarted,
            registered: AtomicBool::new(!adopting),
            registered_now: Notify::new(),
        });
        // PRD #2662 M5a: each network change the agent's writer settles is
        // told to its host (the list it may now reach, [`net::Notifier`])
        // and to the clients.
        let told = Arc::downgrade(&core);
        core.net.set_notifier(Arc::new(move |list| {
            if let Some(core) = told.upgrade() {
                if let Some(list) = list {
                    core.end.control(Frame::NetAllow(list));
                }
                core.poke_watcher();
            }
        }));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread_core = Arc::clone(&core);
        *PENDING_CLEANUPS.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        let spawned = std::thread::Builder::new()
            .name("agent-link".into())
            .spawn(move || {
                runtime.block_on(thread_core.clone().run());
                let cleanup = thread_core
                    .cleanup
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                // PRD #2662 M9a: a daemon leaving its agents for the next one
                // stops neither the host nor its actor.
                let cleanup = cleanup.filter(|_| !thread_core.leaving.load(Ordering::SeqCst));
                // For Substrate, deleting the actor: it runs its own runtime.
                if let Some(cleanup) = cleanup {
                    // What it says goes to what [`RemoteLaunch::then_after_cleanup`] added.
                    let _ = cleanup();
                }
                // Whatever else the run left (a pending relay), the session
                // is over. Let go of without waiting for its blocking pool
                // (Qodo 4885862221's pattern): a Substrate token read on a
                // stalled mount, which a suspend or a state question gave up
                // on, cannot be cancelled, and dropping the runtime would wait
                // for it, holding the session's end from the daemon's
                // shutdown wait for as long as the mount stalls.
                runtime.shutdown_background();
                cleanup_finished();
            });
        if let Err(e) = spawned {
            cleanup_finished();
            return Err(e);
        }
        Ok(Arc::new(Self { core }))
    }

    /// Where the link stands.
    pub fn link_state(&self) -> LinkState {
        self.core.link_state()
    }

    /// PRD #2662 M4: the host's process table, asked now and waited for up
    /// to [`procs::PROCS_LIMIT`]; `None` when the link is down or the host
    /// does not answer in time.
    pub async fn procs(&self) -> Option<super::frame::ProcsReply> {
        self.core.procs.ask(procs::PROCS_LIMIT).await
    }

    fn start_generation(
        &self,
        spec: StartSpec,
        receipt_spool: Option<PathBuf>,
        run: bool,
    ) -> Result<RemoteReader, AgentPtyError> {
        let owner = StatusOwner::of(&spec.env);
        if let (Some(pane_id), Some(agent_id)) = (owner.pane_id.clone(), owner.agent_id.clone()) {
            let mail = super::mail::MailLink::new(
                Arc::clone(&self.core.end),
                Arc::clone(&self.core.greeted),
                spec.generation,
                pane_id,
                agent_id,
                receipt_spool,
            );
            self.core.adopt_mail(spec.generation, mail);
        }
        let (tx, rx) = mpsc::channel(OUT_QUEUE);
        #[cfg(test)]
        self.core.at_start_step(StartStep::Registering);
        // The generation's identity is published with it, in one insert:
        // what an earlier generation's hook or connection is bound to is
        // that generation's own, never this one's (review SF-R2-1).
        let cleared = {
            let mut gens = self.core.lock_gens();
            gens.insert(
                spec.generation,
                Gen {
                    out: Some(tx),
                    exit: None,
                    started: false,
                    owner,
                    preparing: spec.checkout.is_some(),
                    agent_type: spec.agent_type.clone(),
                },
            );
            // PRD #2662 M9b: a new run of an agent that had not started is
            // one that has not finished starting, unless the session it
            // starts on has already failed.
            self.core.failure().is_none() && self.core.start_failure().take().is_some()
        };
        if cleared {
            self.core.poke_watcher();
        }
        #[cfg(test)]
        self.core.at_start_step(StartStep::Registered);
        let generation = spec.generation;
        // PRD #2662 M9a: an adopted generation's START went before.
        if run {
            self.core
                .end
                .push(Sequenced::Start(Box::new(spec)))
                .map_err(|e| AgentPtyError::Spawn(e.to_string()))?;
            // PRD #2662 M4 (review R5-7): a generation started on a session
            // that sleeps (a restart whose old generation already ended)
            // wakes its host, which then takes the START from the log; on an
            // awake one it counts as activity.
            self.core.wake(WakeTrigger::Restart);
        }
        // The session may have failed before this generation was there for
        // `fail_all` to end.
        if let Some(why) = self.core.failure() {
            self.core.finish(
                generation,
                ExitStatus::with_exit_code(1),
                Some(self.core.fate.last_lines(&why)),
            );
        }
        Ok(RemoteReader {
            rx,
            pending: Vec::new(),
            at: 0,
            last_line: Arc::new(AtomicBool::new(false)),
        })
    }

    fn signal(self: &Arc<Self>, generation: u32, signo: i32) -> bool {
        if self.core.exit_status(generation).is_some() {
            return true;
        }
        // PRD #2662 M9a: a daemon leaving its agents to the next one does
        // not stop them on its way out.
        if self.core.leaving.load(Ordering::SeqCst) {
            return true;
        }
        self.core.bump_activity();
        // PRD #2662 M4: a signal to a sleeping agent is a stop unless a
        // restart holds the session. A stop ends the generation now without
        // waking the host, and ending the session (which follows) deletes
        // the actor; a restart wakes the host, which then takes the signal
        // and the next generation's START from the log, in that order.
        let sleeping = self.core.is_sleeping();
        if sleeping && self.core.holds.load(Ordering::SeqCst) == 0 {
            self.core.finish(
                generation,
                ExitStatus::with_signal("Stopped while the agent was asleep"),
                None,
            );
            return true;
        }
        self.core.wake(WakeTrigger::Restart);
        // A kill while the link is down cannot be confirmed before the link
        // is back, which may be never: the generation ends now, and ending
        // the session (which follows a kill) stops the host or deletes its
        // actor, which ends the agent there.
        if signo == libc::SIGKILL && !sleeping && self.core.link_state() != LinkState::Connected {
            self.core.finish(
                generation,
                ExitStatus::with_signal("Killed (the agent host was not reachable)"),
                None,
            );
            return true;
        }
        if self
            .core
            .end
            .push(Sequenced::Signal { generation, signo })
            .is_err()
        {
            tracing::warn!(
                generation,
                signo,
                "agent link: the signal could not be queued"
            );
        }
        if signo == libc::SIGKILL {
            let core = Arc::clone(&self.core);
            std::thread::spawn(move || {
                let gens = core.lock_gens();
                let (_gens, timeout) = core
                    .exited
                    .wait_timeout_while(gens, KILL_CONFIRM_LIMIT, |gens| {
                        gens.get(&generation).is_some_and(|g| g.exit.is_none())
                    })
                    .unwrap_or_else(|e| e.into_inner());
                drop(_gens);
                if timeout.timed_out() {
                    tracing::warn!(
                        generation,
                        host = %core.transport.describe(),
                        "agent link: the host did not confirm the kill; ending the generation without it"
                    );
                    core.finish(
                        generation,
                        ExitStatus::with_signal("Killed (the agent host did not confirm it)"),
                        None,
                    );
                }
            });
        }
        true
    }
}

impl LinkSession {
    /// End the session: its thread stops the link and runs the launch's
    /// cleanup, whoever still holds a handle.
    fn end(&self) {
        self.core.stopping.store(true, Ordering::SeqCst);
        self.core.stop.notify_one();
        self.core.end.wake_input_waiters();
    }
}

impl Drop for LinkSession {
    fn drop(&mut self) {
        self.end();
    }
}

impl Core {
    fn lock_sleep(&self) -> std::sync::MutexGuard<'_, SleepState> {
        self.sleep.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Something happened on the link for the agent.
    fn bump_activity(&self) {
        let mut last = self.last_activity.lock().unwrap_or_else(|e| e.into_inner());
        *last = std::time::Instant::now();
        // Counted under the same lock, so a reader of the count never sees
        // it ahead of the time.
        self.activity_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// The activity count now ([`Self::activity_epoch`]).
    fn activity_mark(&self) -> u64 {
        self.activity_epoch.load(Ordering::SeqCst)
    }

    fn quiet_for(&self) -> Duration {
        self.last_activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    /// No command from the agent is in flight, every keystroke was written,
    /// and its repository is not being cloned.
    fn link_quiet(&self) -> bool {
        // The deck's own inbox waiter waits for the agent's mail for as long
        // as the agent is idle: it is not a command in flight.
        !self.commands_open() && !self.input_outstanding() && !self.checking_out()
    }

    /// Whether the host is still cloning the agent's repository.
    fn checking_out(&self) -> bool {
        self.lock_gens()
            .values()
            .any(|g| g.preparing && g.exit.is_none())
    }

    /// Keystrokes pushed that the host has not reported written.
    fn input_outstanding(&self) -> bool {
        let sent = *self.in_sent.lock().unwrap_or_else(|e| e.into_inner());
        sent > self.end.peer_input_done()
    }

    /// Anything between asked-to-sleep and awake again.
    fn is_sleeping(&self) -> bool {
        matches!(
            self.lock_sleep().phase,
            SleepPhase::Suspending
                | SleepPhase::Asleep
                | SleepPhase::Waking
                | SleepPhase::WakeFailed(_)
        )
    }

    /// Ask the link to sleep, as decided at activity count `mark`
    /// ([`RemoteLaunch::try_sleep_since`]): refused when anything happened
    /// since, and cancelled by anything that happens before the suspend.
    fn ask_sleep(&self, mark: u64) -> bool {
        if self.sleeper.is_none()
            || self.stopping.load(Ordering::SeqCst)
            || self.link_state() != LinkState::Connected
        {
            return false;
        }
        {
            let mut sleep = self.lock_sleep();
            if sleep.phase != SleepPhase::Awake {
                return false;
            }
            // Read under the sleep lock, which every wake takes after it
            // counts: a wake either counted before this read (refused here)
            // or finds the sleep asked for (and cancels it).
            if self.activity_mark() != mark {
                return false;
            }
            sleep.phase = SleepPhase::Asked;
            sleep.asked_epoch = Some(mark);
            sleep.wake_asked = false;
        }
        self.sleep_asked.notify_one();
        true
    }

    /// [`RemoteLaunch::wake`]. Review R5-1: every wake the trigger is let
    /// through for counts as activity, an awake pane's included, so a sleep
    /// decided before it is refused and the quiet time starts again.
    fn wake(&self, trigger: WakeTrigger) {
        {
            let sleep = self.lock_sleep();
            let held_back = matches!(sleep.phase, SleepPhase::WakeFailed(_))
                && trigger == WakeTrigger::Delivery
                && sleep
                    .retry_at
                    .is_some_and(|at| std::time::Instant::now() < at);
            drop(sleep);
            if !held_back {
                self.bump_activity();
            }
        }
        let mut sleep = self.lock_sleep();
        if trigger == WakeTrigger::Delivery
            && matches!(
                sleep.phase,
                SleepPhase::Suspending
                    | SleepPhase::Asleep
                    | SleepPhase::Waking
                    | SleepPhase::WakeFailed(_)
            )
        {
            sleep.delivery_pending = true;
            sleep.delivery_epoch = sleep.delivery_epoch.wrapping_add(1);
        }
        match sleep.phase {
            SleepPhase::Awake | SleepPhase::Waking => {}
            SleepPhase::Asked => {
                sleep.phase = SleepPhase::Awake;
                sleep.asked_epoch = None;
            }
            SleepPhase::Suspending => {
                // Qodo finding 4884343857: told, so the question that follows
                // a failed suspend stops waiting long for its answer.
                sleep.wake_asked = true;
                drop(sleep);
                self.wake.notify_one();
            }
            SleepPhase::Asleep => {
                sleep.wake_asked = true;
                drop(sleep);
                self.wake.notify_one();
            }
            SleepPhase::WakeFailed(_) => {
                if trigger == WakeTrigger::Delivery
                    && sleep
                        .retry_at
                        .is_some_and(|at| std::time::Instant::now() < at)
                {
                    // Held back until the backoff ends. Review R8-2: the
                    // link is told, so it retries then for this delivery,
                    // whatever wake failed before it.
                    drop(sleep);
                    self.wake.notify_one();
                    return;
                }
                sleep.wake_asked = true;
                drop(sleep);
                self.wake.notify_one();
            }
        }
    }

    /// Audit A7-3: whether work for the agent still needs its host, as the
    /// latest [`RemoteLaunch::wake_for_delivery`] said; with no such word, a
    /// delivery's need lasts until the host wakes. Asked with no lock held.
    fn delivery_needed(&self) -> bool {
        let need = self
            .delivery_need
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        need.is_none_or(|need| need())
    }

    /// [`RemoteLaunch::wake_for_delivery`]'s `need`, kept for the link's own
    /// retries of a failed wake.
    fn set_delivery_need(&self, need: DeliveryNeed) {
        *self.delivery_need.lock().unwrap_or_else(|e| e.into_inner()) = Some(need);
    }

    /// Returns once a sleep is asked for. A stale notification (the ask was
    /// cancelled) is waited past.
    async fn sleep_wanted(&self) {
        loop {
            let notified = self.sleep_asked.notified();
            if self.lock_sleep().phase == SleepPhase::Asked {
                return;
            }
            notified.await;
        }
    }

    /// A line in every running generation's pane. Never waits. `true` when
    /// some pane's output took it.
    fn tell_panes(&self, line: &str) -> bool {
        let mut taken = false;
        for out in self
            .lock_gens()
            .values()
            .filter(|g| g.exit.is_none())
            .filter_map(|g| g.out.as_ref())
        {
            taken |= out
                .try_send(PaneText::Output(line.as_bytes().to_vec()))
                .is_ok();
        }
        taken
    }

    /// Ask `sleeper` whether a host whose suspend erred is asleep (Qodo
    /// finding 9), or again, whether one whose state could not be read is
    /// (audit A7-1). A wake asked meanwhile waits no more than `grace` for
    /// the answer; then the question is dropped and the wake goes ahead,
    /// resuming the host (which leaves a running host as it is). Review R9-4:
    /// the question asked again does not wait at all (`grace` zero); Qodo
    /// finding 4884343857: the first one waits [`WAKE_QUESTION_LIMIT`], so an
    /// answer that comes in time still decides whether a resume is needed.
    async fn reconcile(&self, sleeper: &dyn Sleeper, grace: Duration) -> Reconciled {
        let asked = sleeper.asleep_after_failed_suspend();
        tokio::pin!(asked);
        let mut give_up: Option<tokio::time::Instant> = None;
        loop {
            let woken = self.wake.notified();
            if give_up.is_none() && self.lock_sleep().wake_asked {
                if grace.is_zero() {
                    return Reconciled::Woken;
                }
                give_up = Some(tokio::time::Instant::now() + grace);
            }
            tokio::select! {
                after = &mut asked => return Reconciled::Answer(after),
                // A delivery held back by a backoff notifies too, but asks
                // for no wake: the question goes on.
                () = woken, if give_up.is_none() => {}
                () = until(give_up) => return Reconciled::Woken,
                () = self.stop.notified() => return Reconciled::Stop,
            }
        }
    }

    /// The pump ended for a sleep: suspend the host unless anything
    /// happened since the ask, then wait for a wake and resume it. Returns
    /// once the host is awake (dial it) or the session is ending.
    async fn sleep_and_wake(&self, inlet: &Inlet) -> Slept {
        let sleeper = {
            // Review R6-1: decided with the pump stopped and the inlet held,
            // so every frame the host's connection delivered is either still
            // queued (something happened: stay awake) or already counted in
            // the activity mark, and a command it opened is already open;
            // and the mark is read under the sleep lock, which a wake takes
            // after it counts, so a wake either counted first (refused here)
            // or finds the suspend started (and wakes it after).
            let held = inlet.lock();
            let queued = !held.is_empty();
            let mut sleep = self.lock_sleep();
            let quiet =
                !queued && self.link_quiet() && sleep.asked_epoch == Some(self.activity_mark());
            match self.sleeper.clone() {
                Some(sleeper) if quiet && sleep.phase == SleepPhase::Asked => {
                    sleep.phase = SleepPhase::Suspending;
                    sleeper
                }
                _ => {
                    // Cancelled, or something happened since the ask: the
                    // agent stays awake.
                    sleep.phase = SleepPhase::Awake;
                    sleep.asked_epoch = None;
                    sleep.wake_asked = false;
                    sleep.delivery_pending = false;
                    return Slept::Awake;
                }
            }
        };
        let hint = self.procs.hint();
        let suspended = tokio::select! {
            suspended = sleeper.suspend(hint) => suspended,
            () = self.stop.notified() => return Slept::Stop,
        };
        if let Err(why) = suspended {
            // Qodo finding 9: an error can hide a suspend that committed (its
            // answer lost to the call's deadline). Dialling such a host would
            // wake it with nobody asking, and a wake asked meanwhile would be
            // dropped, so the sleeper is asked first.
            // Qodo finding 4884343857: a wake asked while the question runs
            // waits for its answer no longer than [`WAKE_QUESTION_LIMIT`],
            // and then goes ahead with the host's state unknown.
            let after = match self.reconcile(sleeper.as_ref(), WAKE_QUESTION_LIMIT).await {
                Reconciled::Answer(after) => after,
                Reconciled::Woken => {
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: the suspend's answer was lost and a wake was asked before the agent host's state was read");
                    AfterFailedSuspend::Unknown
                }
                Reconciled::Stop => return Slept::Stop,
            };
            match after {
                AfterFailedSuspend::Asleep => {
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: the suspend's answer was lost, but the agent host is asleep");
                }
                AfterFailedSuspend::Unknown => {
                    // Audit A7-1: a host that may be asleep is not dialled
                    // (a dial can wake it with nobody asking). It is taken
                    // for asleep, a wake resumes it (which leaves a running
                    // host as it is), and its state is asked again.
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: the suspend's answer was lost and the agent host's state could not be read; it is taken for asleep");
                    let mut sleep = self.lock_sleep();
                    sleep.reconcile_at = Some(std::time::Instant::now() + sleep.reconcile_wait);
                    sleep.reconcile_wait = (sleep.reconcile_wait * 2).min(RECONCILE_RETRY_MAX);
                }
                AfterFailedSuspend::Awake => {
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: the agent host could not be put to sleep; it stays awake");
                    let mut sleep = self.lock_sleep();
                    sleep.phase = SleepPhase::Awake;
                    sleep.asked_epoch = None;
                    sleep.wake_asked = false;
                    sleep.delivery_pending = false;
                    return Slept::Awake;
                }
            }
        }
        self.lock_sleep().phase = SleepPhase::Asleep;
        self.rest_and_wake(sleeper).await
    }

    /// Asleep: wait for a wake, without dialling meanwhile, then wake the
    /// host ([`Self::sleep_and_wake`]'s second half, and where an adopted
    /// host that is asleep starts, PRD #2662 M9a).
    async fn rest_and_wake(&self, sleeper: Arc<dyn Sleeper>) -> Slept {
        let asleep = !self.lock_sleep().wake_asked;
        if asleep {
            tracing::info!(host = %self.transport.describe(), "agent link: the agent is asleep");
            self.set_link(LinkState::Asleep);
        }
        loop {
            // Wait for a wake: no dial meanwhile.
            loop {
                let notified = self.wake.notified();
                let (retry_at, delivery_epoch, reconcile_at) = {
                    let mut sleep = self.lock_sleep();
                    if sleep.wake_asked {
                        sleep.wake_asked = false;
                        sleep.phase = SleepPhase::Waking;
                        break;
                    }
                    // Qodo finding 2: mail that asked for a wake which
                    // failed is retried once the backoff ends, as its
                    // doorbell would retry it were it still queued.
                    let retry_at = match (&sleep.phase, sleep.delivery_pending, sleep.retry_at) {
                        (SleepPhase::WakeFailed(_), true, Some(at)) => {
                            Some(tokio::time::Instant::from_std(at))
                        }
                        _ => None,
                    };
                    (
                        retry_at,
                        sleep.delivery_epoch,
                        sleep.reconcile_at.map(tokio::time::Instant::from_std),
                    )
                };
                tokio::select! {
                    () = notified => {}
                    () = until(retry_at) => {
                        // Audit A7-3: only while work still needs the host;
                        // a delivery retired meanwhile wakes nothing.
                        // Review R9-1: a delivery that came in while that was
                        // asked keeps its retry.
                        let needed = self.delivery_needed();
                        let mut sleep = self.lock_sleep();
                        if needed {
                            sleep.wake_asked = true;
                        } else if sleep.delivery_epoch == delivery_epoch {
                            sleep.delivery_pending = false;
                        }
                    }
                    () = until(reconcile_at) => {
                        let after = match self.reconcile(sleeper.as_ref(), Duration::ZERO).await {
                            Reconciled::Answer(after) => after,
                            // Still due: asked again if this wake fails.
                            Reconciled::Woken => continue,
                            Reconciled::Stop => return Slept::Stop,
                        };
                        let mut sleep = self.lock_sleep();
                        match after {
                            AfterFailedSuspend::Awake => {
                                // The suspend never happened: dial it.
                                *sleep = SleepState::default();
                                drop(sleep);
                                self.bump_activity();
                                tracing::info!(host = %self.transport.describe(), "agent link: the agent host is awake after all");
                                return Slept::Awake;
                            }
                            AfterFailedSuspend::Asleep => sleep.reconcile_at = None,
                            AfterFailedSuspend::Unknown => {
                                sleep.reconcile_at =
                                    Some(std::time::Instant::now() + sleep.reconcile_wait);
                                sleep.reconcile_wait =
                                    (sleep.reconcile_wait * 2).min(RECONCILE_RETRY_MAX);
                            }
                        }
                    }
                    () = self.stop.notified() => return Slept::Stop,
                }
            }
            self.set_link(LinkState::Waking);
            let resumed = tokio::select! {
                resumed = sleeper.resume() => resumed,
                () = self.stop.notified() => return Slept::Stop,
            };
            match resumed {
                Ok(()) => {
                    // Review R5-1: the quiet time starts when the host is
                    // awake again, not before a resume that took seconds.
                    self.bump_activity();
                    let mut sleep = self.lock_sleep();
                    *sleep = SleepState::default();
                    tracing::info!(host = %self.transport.describe(), "agent link: the agent woke");
                    return Slept::Awake;
                }
                Err(why) => {
                    let why = Reason::of(&why).0;
                    let lost = tokio::select! {
                        lost = self.is_lost() => lost,
                        () = self.stop.notified() => return Slept::Stop,
                    };
                    if lost {
                        return Slept::Stop;
                    }
                    // Qodo finding 4884343857: a host whose suspend may never
                    // have happened (its state unknown) can be running and
                    // reachable through the router while the control plane
                    // that would resume it is not. A wake was asked, so one
                    // bounded attach is tried; reaching the host is the wake.
                    let unknown = self.lock_sleep().reconcile_at.is_some();
                    if unknown {
                        let attached = tokio::select! {
                            attached = self.attempt() => attached,
                            () = self.stop.notified() => return Slept::Stop,
                        };
                        match attached {
                            Ok(conn) => {
                                self.bump_activity();
                                *self.lock_sleep() = SleepState::default();
                                tracing::info!(why, host = %self.transport.describe(), "agent link: the agent could not be resumed, but its host was reached");
                                return Slept::Attached(Box::new(conn));
                            }
                            // Review R10-2 / audit A9-1: a host that refused
                            // for good (restarted, so the agent is gone, or
                            // refusing this session) ends the session, as an
                            // ordinary attach's refusal does; a wake cannot
                            // bring it back.
                            Err(ConnectError::Fatal(e)) => {
                                tracing::warn!(why = e, host = %self.transport.describe(), "agent link: refused for good");
                                self.fail_for_good(&e);
                                return Slept::Stop;
                            }
                            Err(ConnectError::Retry(e)) => {
                                tracing::debug!(why = e, host = %self.transport.describe(), "agent link: the agent's host could not be reached either");
                            }
                        }
                    }
                    {
                        let mut sleep = self.lock_sleep();
                        sleep.retry_at = Some(std::time::Instant::now() + sleep.retry_wait);
                        sleep.retry_wait = (sleep.retry_wait * 2).min(WAKE_RETRY_MAX);
                        sleep.phase = SleepPhase::WakeFailed(why.clone());
                    }
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: the agent could not be woken");
                    self.set_link(LinkState::WakeFailed);
                    self.tell_panes(&pane_line(&format!(
                        "the agent could not be woken: {why}. Type in the pane to try again."
                    )));
                }
            }
        }
    }

    /// Count one more keeper, unless the session is already ending.
    fn keep(&self) -> Option<()> {
        let mut keepers = self.keepers.lock().unwrap_or_else(|e| e.into_inner());
        if self.stopping.load(Ordering::SeqCst) {
            return None;
        }
        *keepers += 1;
        Some(())
    }

    /// One keeper let go: whether it was the last.
    fn let_go(&self) -> bool {
        let mut keepers = self.keepers.lock().unwrap_or_else(|e| e.into_inner());
        *keepers = keepers.saturating_sub(1);
        // Marked under the same lock [`Self::keep`] reads, so a hold cannot
        // be taken on a session its last keeper is ending.
        let last = *keepers == 0;
        if last {
            self.stopping.store(true, Ordering::SeqCst);
        }
        last
    }

    /// The generation after every one this session has started.
    fn next_generation(&self) -> u32 {
        self.lock_gens().keys().copied().max().unwrap_or(0) + 1
    }

    fn link_state(&self) -> LinkState {
        if self.start_failure().is_some() {
            return LinkState::StartFailed;
        }
        LinkState::from_u8(self.link.load(Ordering::SeqCst))
    }

    /// Why the session ended for good, once it did.
    fn failure(&self) -> Option<Reason> {
        self.failed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn start_failure(&self) -> std::sync::MutexGuard<'_, Option<Reason>> {
        self.start_failure.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    fn at_start_step(&self, step: StartStep) {
        if let Some(steps) = &self.start_steps {
            steps(step);
        }
    }

    /// Generation `generation`'s receipts, from now on told whether the link
    /// carries frames to the host.
    fn adopt_mail(&self, generation: u32, mail: Arc<super::mail::MailLink>) {
        // Review R8-3: inserted, read and told under one lock of the
        // mailboxes, which [`Self::set_pump_up`] takes to change and tell,
        // so a change either comes before (and is read here) or after (and
        // tells this mailbox).
        let mut mails = self.mails.lock().unwrap_or_else(|e| e.into_inner());
        mails.insert(generation, Arc::clone(&mail));
        let up = self.pump_up.load(Ordering::SeqCst);
        #[cfg(test)]
        self.run_adopt_hook();
        mail.set_link_up(up, std::time::Instant::now());
    }

    /// Qodo finding 13, review R8-4: a long message's copy waits for its
    /// host's answer only while a pump runs on a connection to it, which is
    /// closed while the host is put to sleep, asleep, woken or reconnected
    /// to, whatever the link's state reads meanwhile.
    fn set_pump_up(&self, up: bool) {
        let mails = self.mails.lock().unwrap_or_else(|e| e.into_inner());
        if self.pump_up.swap(up, Ordering::SeqCst) == up {
            return;
        }
        let now = std::time::Instant::now();
        for mail in mails.values() {
            mail.set_link_up(up, now);
        }
    }

    /// Test seam: runs between [`Self::adopt_mail`] deciding whether the link
    /// is up and telling the mail.
    #[cfg(test)]
    fn run_adopt_hook(&self) {
        let hook = self
            .adopt_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(hook) = hook {
            hook();
        }
    }

    /// PRD #2662 M5a: tell the watcher the link's state again, unchanged,
    /// so the clients are sent the placement (its blocked hosts) anew.
    fn poke_watcher(&self) {
        if let Some(watcher) = self
            .watcher
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            watcher(self.link_state());
        }
    }

    fn set_link(&self, state: LinkState) {
        let before = self.link.swap(state as u8, Ordering::SeqCst);
        let watcher = self.watcher.lock().unwrap_or_else(|e| e.into_inner());
        // PRD #2662 M9a: an agent that never started reads so, whatever its
        // host's link does after.
        if before != state as u8
            && self.start_failure().is_none()
            && let Some(watcher) = watcher.as_ref()
        {
            watcher(state);
        }
    }

    fn lock_gens(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Gen>> {
        self.gens.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The identity a hook or connection the host admitted for `tagged` is
    /// bound to ([`live_generation`]), checked and read under one lock of the
    /// generations, so a successor started in between cannot lend it its
    /// own (re-audit N2).
    fn identity_of(&self, tagged: Option<u32>) -> Option<Identity> {
        live_generation(&self.lock_gens(), tagged).map(|g| Identity {
            owner: g.owner.clone(),
            agent_type: g.agent_type.clone(),
        })
    }

    fn exit_status(&self, generation: u32) -> Option<ExitStatus> {
        self.lock_gens()
            .get(&generation)
            .and_then(|g| g.exit.clone())
    }

    fn wait(&self, generation: u32) -> ExitStatus {
        let gens = self.lock_gens();
        let gens = self
            .exited
            .wait_while(gens, |gens| {
                gens.get(&generation).is_some_and(|g| g.exit.is_none())
            })
            .unwrap_or_else(|e| e.into_inner());
        gens.get(&generation)
            .and_then(|g| g.exit.clone())
            .unwrap_or_else(|| ExitStatus::with_exit_code(1))
    }

    /// End generation `generation`: a last line when there is one, then
    /// the reader's EOF, then the exit for `try_wait`/`wait`.
    fn finish(&self, generation: u32, status: ExitStatus, last_line: Option<PaneText>) {
        let number = generation;
        let mut gens = self.lock_gens();
        let Some(generation) = gens.get_mut(&generation) else {
            return;
        };
        if generation.exit.is_some() {
            return;
        }
        if let (Some(out), Some(line)) = (generation.out.as_ref(), last_line) {
            // Never waits: a reader too far behind misses the last line, not
            // its end.
            let _ = out.try_send(line);
        }
        generation.out = None;
        generation.exit = Some(status);
        drop(gens);
        self.mails
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&number);
        self.close_conns_of(number);
        self.exited.notify_all();
        self.end.wake_input_waiters();
        // PRD #2662 M9b: the newest agent ended, with no close and no
        // restart: the clients are told it ended and its host was kept.
        if self.fate.kept().is_some()
            && self.holds.load(Ordering::SeqCst) == 0
            && self.next_generation().checked_sub(1) == Some(number)
        {
            self.poke_watcher();
        }
    }

    /// End every generation still running with `why`.
    fn fail_all(&self, why: &Reason) {
        let running: Vec<u32> = self
            .lock_gens()
            .iter()
            .filter(|(_, g)| g.exit.is_none())
            .map(|(n, _)| *n)
            .collect();
        for generation in running {
            self.finish(
                generation,
                ExitStatus::with_exit_code(1),
                Some(self.fate.last_lines(why)),
            );
        }
    }

    /// PRD #2662 M9b: whether the agent of the host's newest generation ever
    /// ran, as `hello` says, noted on the generation: its `started` event may
    /// have gone to an earlier daemon, or have been lost.
    ///
    /// The greeting of a host built before M9b does not say. When such a host
    /// is adopted, a generation with no project to check out is taken to have
    /// run; one with a project may still be at it, so it is not, until the
    /// host says it started.
    fn note_ran(&self, hello: &super::frame::Hello, adopting: bool) -> bool {
        let mut gens = self.lock_gens();
        let Some(generation) = gens.get_mut(&hello.generation) else {
            return false;
        };
        if hello.ran.unwrap_or(adopting && !generation.preparing) {
            generation.started = true;
            generation.preparing = false;
        }
        generation.started
    }

    /// PRD #2662 M9a: the first greeting of a host this daemon process
    /// adopts. The link goes on from where the daemon before it left it: this
    /// end's log is numbered after what the host applied, and its keystroke
    /// counts become this session's, so keystrokes typed since are neither
    /// lost nor sent twice. The pane is told that the deck restarted, and an
    /// agent that `ran` is asked to redraw its screen (`SIGWINCH`), since the
    /// output before it went with the old daemon. One whose project is still
    /// being checked out has drawn nothing, and a host from before M9b takes
    /// any signal then for a stop.
    fn continue_from(&self, hello: &super::frame::Hello, ran: bool) {
        // Present: a host without it is refused at the greeting.
        let input = hello.input.unwrap_or_default();
        self.end.adopt_peer(hello.in_applied, input);
        *self.in_sent.lock().unwrap_or_else(|e| e.into_inner()) += input.admitted;
        self.adopting.store(false, Ordering::SeqCst);
        // Shown by the clients as their own lines, not written into the
        // agent's terminal ([`RemoteLaunch::restarted`]); told to them with
        // the link's state. Recheck 6 of M9a, R1: only while the adopted
        // generation is still the newest; a pane restarted before this
        // greeting started a run that was not taken back. Checked and set
        // under the generations' lock, which a new generation takes to start.
        if let Some(adopted) = self.adopt_generation {
            let gens = self.lock_gens();
            if gens.keys().copied().max() == Some(adopted) {
                *self.restarted.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                    adopted,
                    crate::agent_pty::RestartedView::new(&self.adopt_unconfirmed),
                ));
            }
        }
        self.poke_watcher();
        // PRD #2662 M9b: an agent that had ended, whose end the daemon before
        // this one took, so the host does not say it again: its log is empty.
        // With anything in it, the end is taken from there.
        if hello.state == super::frame::HostState::Exited && hello.out_head == 0 {
            let why = Reason::of("it had ended before DOT Deck restarted");
            self.did_not_start(hello.generation, &why);
            let lead = if ran {
                "the agent is not running: "
            } else {
                "the agent did not start: "
            };
            self.finish(
                hello.generation,
                ExitStatus::with_exit_code(1),
                Some(why.last_line(lead)),
            );
        } else if ran && self.exit_status(hello.generation).is_none() {
            let _ = self.end.push(Sequenced::Signal {
                generation: hello.generation,
                signo: libc::SIGWINCH,
            });
        }
        tracing::info!(host = %self.transport.describe(), in_applied = hello.in_applied, ?input, "agent link: adopted a running agent host");
    }

    /// PRD #2662 M9a: whether an adopted host is asleep, as its sleeper
    /// reads its state, before the session dials it: a dial would wake it
    /// with nobody asking. A state that cannot be read is taken for awake,
    /// and the dial decides.
    async fn adopted_asleep(&self) -> bool {
        let Some(sleeper) = self.sleeper.clone() else {
            return false;
        };
        if !self.adopting.load(Ordering::SeqCst) {
            return false;
        }
        let asked = sleeper.asleep_after_failed_suspend();
        matches!(
            tokio::time::timeout(WAKE_QUESTION_LIMIT * 4, asked).await,
            Ok(AfterFailedSuspend::Asleep)
        )
    }

    /// PRD #2662 M9a: the host could not start `generation`'s agent: its
    /// clone failed, say. When it is the newest and none of the agent's ever
    /// ran, the agent never started, as one whose host could not be made
    /// ([`LinkState::StartFailed`]). Told before the generation ends, so its
    /// pane's end finds it. PRD #2662 M9h: a host says only whether its newest
    /// generation ran, so an agent adopted after its pane was restarted is
    /// taken to have run before.
    fn did_not_start(&self, generation: u32, why: &Reason) {
        {
            let gens = self.lock_gens();
            if self.adopt_generation.is_some_and(|adopted| adopted > 1)
                || gens.keys().copied().max() != Some(generation)
                || gens.values().any(|g| g.started)
            {
                return;
            }
            *self.start_failure() = Some(why.clone());
        }
        self.fate.start_failed(why, self.transport.no_room());
        self.poke_watcher();
    }

    /// PRD #2662 M9i: whether the host, which could not be reached, has ended
    /// with everything in it; the session is then ended for good. Asked
    /// between connections and with no lock held.
    async fn is_lost(&self) -> bool {
        let end = match self.transport.ended().await {
            None => return false,
            Some(HostEnd::Crashed(words)) => HostEnd::Crashed(
                crate::untrusted_text::cut_keeping_substrate_frame(&Reason::of(&words).0, 200),
            ),
            Some(end) => end,
        };
        if self.stopping.load(Ordering::SeqCst) {
            return false;
        }
        tracing::warn!(?end, host = %self.transport.describe(), "agent link: the agent's host ended");
        let sentence = {
            let teller = self.fate.on_lost.lock().unwrap_or_else(|e| e.into_inner());
            match &*teller {
                Some(LostTeller(tell)) => tell(&end),
                None => end.sentence(&Default::default(), false),
            }
        };
        *self.fate.lost.lock().unwrap_or_else(|e| e.into_inner()) = Some(end);
        self.fail_for_good(&sentence);
        true
    }

    /// End the session for good with `why`.
    fn fail_for_good(&self, why: &str) {
        let why = Reason::of(why);
        // PRD #2662 M9a: a host never greeted, for an agent this session
        // started rather than adopted, never ran it: its start failed.
        // Both are set under the generations' lock (M9b), so whoever ends a
        // generation for this failure does so with its start marked failed.
        let never_ran =
            !self.greeted.load(Ordering::SeqCst) && !self.adopting.load(Ordering::SeqCst);
        let why = if self.fate.would_keep() {
            *self.fate.why.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.0.clone());
            match self.fate.lost() {
                Some(_) => why,
                None => Reason(format!("{}{HOST_KEPT}", why.0.trim_end_matches('.'))),
            }
        } else {
            why
        };
        {
            let _gens = self.lock_gens();
            if never_ran {
                *self.start_failure() = Some(why.clone());
            }
            *self.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(why.clone());
        }
        if never_ran {
            self.fate.start_failed(&why, self.transport.no_room());
            self.poke_watcher();
        } else {
            self.set_link(LinkState::Failed);
        }
        self.fail_all(&why);
    }

    async fn run(self: Arc<Self>) {
        self.run_link().await;
        // PRD #2662 M5a (review R14-1): the agent's network writer ends with
        // the session, and what was queued for it is dropped.
        self.net.close();
        #[cfg(test)]
        self.at_start_step(StartStep::LinkEnded);
        // However the session ended, a generation still open ends with it,
        // so its reader reads EOF and its waiters return. PRD #2662 M9b: one
        // registered since a failure ended the others is told why as well.
        let why = self.failure();
        let open: Vec<u32> = self
            .lock_gens()
            .iter()
            .filter(|(_, g)| g.exit.is_none())
            .map(|(n, _)| *n)
            .collect();
        for generation in open {
            self.finish(
                generation,
                match why {
                    Some(_) => ExitStatus::with_exit_code(1),
                    None => ExitStatus::with_signal("the agent link was closed"),
                },
                why.as_ref().map(|why| self.fate.last_lines(why)),
            );
        }
        #[cfg(test)]
        self.at_start_step(StartStep::Swept);
    }

    async fn run_link(self: &Arc<Self>) {
        let (deliver_tx, deliver_rx) = session::deliver_queue();
        let inlet = Arc::new(Inlet::new(deliver_rx));
        tokio::spawn(Arc::clone(self).consume(Arc::clone(&inlet)));
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        // PRD #2662 M9a (final review, finding 2): an adoption greets its
        // host only once its generation is registered ([`Self::registered`]).
        while !self.registered.load(Ordering::SeqCst) {
            tokio::select! {
                () = self.registered_now.notified() => {}
                () = self.stop.notified() => return,
            }
        }
        let prepared = tokio::select! {
            prepared = self.transport.prepare() => prepared,
            () = self.stop.notified() => return,
        };
        if let Err(why) = prepared {
            tracing::warn!(why, host = %self.transport.describe(), "agent link: the host could not be prepared");
            self.fail_for_good(&why);
            return;
        }
        // PRD #2662 M5a (review R14-1): the host is ready (for Substrate, its
        // actor made), so the agent's network writer starts, on this
        // session's runtime; changes asked before now waited for it.
        if self.net.policy().is_some() {
            self.net.start_writer();
        }
        let mut backoff = BACKOFF_FIRST;
        let first_attach_by = tokio::time::Instant::now() + FIRST_ATTACH_LIMIT;
        // An adopted agent was attached by the daemon before this one, so it
        // is out of reach, not starting: [`FIRST_ATTACH_LIMIT`] is not its.
        let mut attached_once = self.adopting.load(Ordering::SeqCst);
        let mut last_error = String::new();
        // When its host may be asked again how it stands.
        let mut ask_from = tokio::time::Instant::now();
        // A connection [`Self::sleep_and_wake`] already attached.
        let mut handed: Option<Attached> = None;
        // PRD #2662 M9a: an adopted host that is asleep stays asleep until
        // something wakes it, as it would have under the daemon before.
        if self.adopted_asleep().await {
            self.lock_sleep().phase = SleepPhase::Asleep;
            let sleeper = self.sleeper.clone().expect("asleep has a sleeper");
            match self.rest_and_wake(sleeper).await {
                Slept::Stop => return,
                Slept::Awake => {}
                Slept::Attached(conn) => handed = Some(*conn),
            }
        }
        loop {
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            let connected = match handed.take() {
                Some(conn) => Ok(conn),
                None => {
                    // Before the first attach, no attempt runs past its
                    // limit, so the session gives up when it says it does.
                    let attempt = async {
                        if attached_once {
                            return self.attempt().await;
                        }
                        tokio::time::timeout_at(first_attach_by, self.attempt())
                            .await
                            .unwrap_or_else(|_| {
                                Err(ConnectError::Retry(UNFINISHED_ATTEMPT.to_string()))
                            })
                    };
                    tokio::select! {
                        connected = attempt => connected,
                        () = self.stop.notified() => break,
                    }
                }
            };
            match connected {
                Ok((ws, in_applied)) => {
                    attached_once = true;
                    self.mode.connected();
                    self.keys.connected(true);
                    self.procs.connected();
                    self.set_pump_up(true);
                    self.set_link(LinkState::Connected);
                    backoff = BACKOFF_FIRST;
                    ask_from = tokio::time::Instant::now();
                    let (rows, cols) = *self.size.lock().unwrap_or_else(|e| e.into_inner());
                    self.end.control(Frame::Resize { rows, cols });
                    tracing::info!(host = %self.transport.describe(), "agent link: attached");
                    let pumped = tokio::select! {
                        ended = session::pump(ws, &self.end, in_applied, &deliver_tx, PumpOptions { ping_every: Some(PING_EVERY) }) => Pumped::Ended(ended),
                        () = self.sleep_wanted() => Pumped::Sleep,
                        () = self.stop.notified() => Pumped::Stop,
                    };
                    self.set_pump_up(false);
                    self.mode.disconnected();
                    self.keys.connected(false);
                    self.procs.disconnected();
                    match pumped {
                        Pumped::Stop => break,
                        // PRD #2662 M4: the connection was closed for a
                        // sleep. The host keeps its log; the next attach
                        // replays from it, as after any cut.
                        Pumped::Sleep => match self.sleep_and_wake(&inlet).await {
                            Slept::Stop => break,
                            Slept::Awake => {
                                backoff = BACKOFF_FIRST;
                                continue;
                            }
                            Slept::Attached(conn) => {
                                handed = Some(*conn);
                                backoff = BACKOFF_FIRST;
                                continue;
                            }
                        },
                        Pumped::Ended(ended) => {
                            // A sleep asked for on a connection that then
                            // ended is not carried to the next one.
                            self.wake(WakeTrigger::Restart);
                            tracing::info!(?ended, host = %self.transport.describe(), "agent link: the connection ended");
                        }
                    }
                }
                Err(ConnectError::Fatal(why)) => {
                    tracing::warn!(why, host = %self.transport.describe(), "agent link: refused for good");
                    self.fail_for_good(&why);
                    break;
                }
                Err(ConnectError::Retry(why)) => {
                    tracing::debug!(why, host = %self.transport.describe(), "agent link: cannot connect");
                    // An attempt cut off at the limit says less than why an
                    // earlier one failed: that reason stays.
                    if why != UNFINISHED_ATTEMPT || last_error.is_empty() {
                        last_error = why;
                    }
                    if attached_once && tokio::time::Instant::now() >= ask_from {
                        let lost = tokio::select! {
                            lost = self.is_lost() => lost,
                            () = self.stop.notified() => break,
                        };
                        if lost {
                            break;
                        }
                        ask_from = tokio::time::Instant::now() + ASK_AGAIN_AFTER;
                    }
                }
            }
            if !attached_once && tokio::time::Instant::now() >= first_attach_by {
                self.give_up_first_attach(&last_error);
                break;
            }
            // A pane never attached is still starting: it has not lost a
            // connection, it has yet to make one.
            if attached_once {
                self.set_link(LinkState::Reconnecting);
            }
            let jitter = Duration::from_millis(
                u64::from(jitter_ms()) % (backoff.as_millis() as u64 / 2 + 1),
            );
            let mut wake = tokio::time::Instant::now() + backoff + jitter;
            if !attached_once {
                wake = wake.min(first_attach_by);
            }
            tokio::select! {
                () = tokio::time::sleep_until(wake) => {}
                () = self.stop.notified() => break,
            }
            if !attached_once && tokio::time::Instant::now() >= first_attach_by {
                self.give_up_first_attach(&last_error);
                break;
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    /// End a session that never attached, within [`FIRST_ATTACH_LIMIT`],
    /// with the last reason an attempt gave.
    fn give_up_first_attach(&self, last_error: &str) {
        let why = format!(
            "the agent host could not be reached within {}s: {}",
            FIRST_ATTACH_LIMIT.as_secs(),
            Reason::of(last_error).0
        );
        tracing::warn!(why, host = %self.transport.describe(), "agent link: giving up on the first attach");
        self.fail_for_good(&why);
    }

    /// One attempt: what the transport needs before its dial, within
    /// [`BEFORE_DIAL_LIMIT`], then the dial, the upgrade and the greeting,
    /// within [`CONNECT_LIMIT`]. The first is not cut short by the dial's
    /// shorter limit.
    async fn attempt(
        &self,
    ) -> Result<
        (
            super::transport::LinkSocket<Box<dyn super::transport::LinkIo>>,
            u64,
        ),
        ConnectError,
    > {
        match tokio::time::timeout(BEFORE_DIAL_LIMIT, self.transport.before_dial()).await {
            Ok(Ok(())) => {}
            Ok(Err(why)) => return Err(ConnectError::Retry(why)),
            Err(_) => {
                return Err(ConnectError::Retry(format!(
                    "getting ready to connect took over {}s",
                    BEFORE_DIAL_LIMIT.as_secs()
                )));
            }
        }
        match tokio::time::timeout(CONNECT_LIMIT, self.connect()).await {
            Ok(connected) => connected,
            Err(_) => Err(ConnectError::Retry(format!(
                "connecting took over {}s",
                CONNECT_LIMIT.as_secs()
            ))),
        }
    }

    /// One attempt to dial, upgrade, attach and read the greeting. A
    /// refusal no retry can cure is [`ConnectError::Fatal`]; anything else
    /// is [`ConnectError::Retry`], which [`Self::run_link`] retries after its
    /// backoff.
    async fn connect(
        &self,
    ) -> Result<
        (
            super::transport::LinkSocket<Box<dyn super::transport::LinkIo>>,
            u64,
        ),
        ConnectError,
    > {
        let io = self
            .transport
            .dial()
            .await
            .map_err(|e| ConnectError::Retry(e.to_string()))?;
        let mut ws = open_link(io)
            .await
            .map_err(|e| ConnectError::Retry(e.to_string()))?;
        session::send(
            &mut ws,
            &Frame::Attach(Attach {
                link: LINK_VERSION,
                daemon_version: env!("DAD_VERSION").to_string(),
                session_key: self.session_key.clone(),
                out_acked: self.end.applied(),
                adopt: self.adopting.load(Ordering::SeqCst),
            }),
        )
        .await
        .map_err(|e| ConnectError::Retry(format!("{e:?}")))?;
        match session::recv(&mut ws).await {
            Ok(Frame::Hello(hello)) => {
                if hello.link != LINK_VERSION {
                    return Err(ConnectError::Fatal(
                        if self.fate.may_have_run.load(Ordering::SeqCst) {
                            cannot_talk_to_a_running_agent(&format!(
                                "it speaks link protocol {}, and this daemon {LINK_VERSION}",
                                hello.link
                            ))
                        } else {
                            incompatible(hello.link)
                        },
                    ));
                }
                let adopting = self.adopting.load(Ordering::SeqCst);
                {
                    let mut boot = self.boot_id.lock().unwrap_or_else(|e| e.into_inner());
                    match boot.as_deref() {
                        Some(_) if adopting && hello.generation == 0 => {
                            return Err(ConnectError::Fatal(
                                "the agent host restarted while DOT Deck was down, and the agent with it"
                                    .to_string(),
                            ));
                        }
                        // Security audit of M9a part 2, finding 4: the map's
                        // agent id and capability are those of the generation
                        // it saved. A host running another one (a pane restart
                        // the daemon did not live to finish saving, or saved
                        // before the host started it) runs an agent this
                        // daemon cannot name, so it is not taken back.
                        Some(_)
                            if adopting
                                && self
                                    .adopt_generation
                                    .is_some_and(|saved| saved != hello.generation) =>
                        {
                            return Err(ConnectError::Fatal(
                                ADOPTED_ANOTHER_GENERATION.to_string(),
                            ));
                        }
                        // Review of M9a part 2, finding 5: a host from before
                        // adoption sends no keystroke counts, and neither ends
                        // the commands the daemon before this one left open
                        // nor drops their frames, so one could run twice. Its
                        // counts are not taken for zero: it is not adopted.
                        Some(_) if adopting && hello.input.is_none() => {
                            return Err(ConnectError::Fatal(HOST_BEFORE_ADOPTION.to_string()));
                        }
                        Some(first) if first != hello.boot_id => {
                            return Err(ConnectError::Fatal(if adopting {
                                "the agent host restarted while DOT Deck was down, and the agent with it"
                                    .to_string()
                            } else {
                                "the agent host restarted, and the agent with it".to_string()
                            }));
                        }
                        Some(_) => {}
                        None => *boot = Some(hello.boot_id.clone()),
                    }
                }
                let told = self
                    .on_attached
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(told) = told {
                    told(&hello.boot_id).map_err(ConnectError::Fatal)?;
                }
                // From here the host is sent the agent's start, so the agent
                // may run; a rollback that decided to close it came first
                // otherwise, and it is not started.
                if !self.fate.admit_start() {
                    return Err(ConnectError::Fatal(START_CANCELLED.to_string()));
                }
                self.greeted.store(true, Ordering::SeqCst);
                self.end.wake_input_waiters();
                let ran = self.note_ran(&hello, adopting);
                if adopting {
                    self.continue_from(&hello, ran);
                }
                Ok((ws, hello.in_applied))
            }
            Ok(Frame::Error(error)) if error.code == LinkError::UNAUTHORIZED => {
                Err(ConnectError::Fatal(format!(
                    "the agent host refused this deck's session: {}",
                    error.message
                )))
            }
            Ok(Frame::Error(error)) if error.code == LinkError::INCOMPATIBLE => Err(
                ConnectError::Fatal(if self.fate.may_have_run.load(Ordering::SeqCst) {
                    cannot_talk_to_a_running_agent(&error.message)
                } else {
                    cannot_talk_to_the_image(&error.message)
                }),
            ),
            Ok(Frame::Error(error)) => Err(ConnectError::Retry(format!(
                "the host refused the attach: {}: {}",
                error.code, error.message
            ))),
            Ok(other) => Err(ConnectError::Retry(format!("no HELLO: {other:?}"))),
            Err(e) => Err(ConnectError::Retry(format!("no greeting: {e:?}"))),
        }
    }

    /// A hook the host relayed whole ([`Event::Hook`]): its status events
    /// go to the daemon's hook socket, bound to the identity of the
    /// generation it came from.
    async fn hook_from_host(self: &Arc<Self>, event: Event) {
        let Event::Hook {
            conn, generation, ..
        } = event
        else {
            return;
        };
        let relay = match (event.hook_bytes(), self.hook_socket.clone()) {
            (Some(bytes), Some(socket)) => Some((bytes, socket)),
            _ => None,
        };
        let Some((bytes, socket)) = relay else {
            self.end.control(hook_end(conn));
            return;
        };
        // A generation that has exited reports nothing more: its late hooks
        // are dropped. A hook the host tagged with the generation it admitted
        // it for (review SF1) goes only while that generation is the newest
        // and has not exited, and the identity it is bound to is read with
        // that check (review SF-R2-1), so an older one's hook is never read
        // as its successor's.
        let Some(Identity { owner, agent_type }) = self.identity_of(generation) else {
            tracing::warn!(
                conn,
                "agent link: dropped a hook from an agent in Substrate that has already exited"
            );
            self.end.control(hook_end(conn));
            return;
        };
        // Checked before taking a slot: a hook with nothing to relay never
        // reaches the daemon's socket, so it holds no relay slot either.
        let Relayable { lines, refused } = relayable_as(&bytes, &owner, agent_type.as_deref());
        for why in &refused {
            tracing::warn!(
                conn,
                refused = %why,
                "agent link: refused a hook message from an agent in Substrate; only status events are relayed"
            );
        }
        if lines.is_empty() {
            self.end.control(hook_end(conn));
            return;
        }
        // This pane's turn first, in order; then a daemon-wide slot, refused
        // when there is none.
        let Ok(own) = Arc::clone(&self.relays).acquire_owned().await else {
            return;
        };
        let Ok(shared) = Arc::clone(&RELAYS).try_acquire_owned() else {
            tracing::warn!(
                conn,
                "agent link: every hook relay is busy; refused a hook from an agent in Substrate"
            );
            self.end.control(hook_end(conn));
            return;
        };
        tokio::spawn(relay_hook(
            Arc::clone(&self.end),
            socket,
            conn,
            lines,
            (own, shared),
        ));
    }

    /// Whether `generation`'s agent ran ([`Gen::started`]).
    fn ran(&self, generation: u32) -> bool {
        self.lock_gens().get(&generation).is_some_and(|g| g.started)
    }

    /// The generation's output queue, while it is open.
    fn out_of(&self, generation: u32) -> Option<mpsc::Sender<PaneText>> {
        self.lock_gens()
            .get(&generation)
            .and_then(|g| g.out.clone())
    }

    /// Review R5-4: whether a frame from the host is the agent doing
    /// something. The end of the deck's own waiter is not (its connection's
    /// lifetime ends it every few minutes), nor its answer to a keepalive,
    /// nor is a frame for a connection
    /// no longer open, nor an unsequenced frame.
    fn frame_is_activity(&self, item: &Inbound) -> bool {
        match item {
            Inbound::Seq(Sequenced::ConnEof { conn } | Sequenced::ConnClose { conn }) => {
                self.conn_frame_is_activity(*conn, None)
            }
            Inbound::Seq(Sequenced::ConnData { conn, bytes }) => {
                self.conn_frame_is_activity(*conn, Some(bytes))
            }
            Inbound::Seq(_) => true,
            Inbound::Control(_) => false,
        }
    }

    /// The host says `generation` ended, with `error` when its agent could
    /// not be started, or when how it ended could not be read.
    async fn exited(
        &self,
        generation: u32,
        code: Option<u32>,
        signal: Option<String>,
        error: Option<String>,
    ) {
        let status = match (code, signal) {
            (_, Some(signal)) => ExitStatus::with_signal(&signal),
            (Some(code), None) => ExitStatus::with_exit_code(code),
            (None, None) => ExitStatus::with_exit_code(1),
        };
        let why = error.as_deref().map(Reason::of);
        if let Some(why) = &why {
            self.did_not_start(generation, why);
        }
        if let (Some(why), Some(out)) = (why, self.out_of(generation)) {
            // PRD #2662 M9b: an agent that ran can end with an
            // error too, when its host could not read how it ended.
            let lead = if self.ran(generation) {
                "the agent ended, and its host could not tell how: "
            } else {
                "the agent did not start on its host: "
            };
            let _ = out.send(why.last_line(lead)).await;
        }
        self.finish(generation, status, None);
    }

    async fn consume(self: Arc<Self>, inlet: Arc<Inlet>) {
        // Review R6-1: each frame is counted as it is taken, under the
        // inlet's lock, so a sleep decided under that lock sees it.
        let count = |item: &Inbound| {
            if self.frame_is_activity(item) {
                self.bump_activity();
            }
        };
        while let Some(item) = inlet.next(count).await {
            match item {
                Inbound::Seq(Sequenced::Out { generation, bytes }) => {
                    // Waits while the reader is behind, which holds the pump.
                    if let Some(out) = self.out_of(generation) {
                        let _ = out.send(PaneText::Output(bytes)).await;
                    }
                }
                Inbound::Seq(Sequenced::Event(Event::Started {
                    generation,
                    pid,
                    cwd,
                    copies,
                })) => {
                    tracing::info!(generation, ?pid, ?cwd, host = %self.transport.describe(), "agent link: the agent started");
                    if let Some(g) = self.lock_gens().get_mut(&generation) {
                        g.preparing = false;
                        g.started = true;
                    }
                    if let Some(dir) = copies {
                        let mail = self
                            .mails
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&generation)
                            .cloned();
                        if let Some(mail) = mail {
                            mail.set_copies(std::path::PathBuf::from(dir));
                        }
                    }
                }
                Inbound::Seq(Sequenced::Event(Event::Exited {
                    generation,
                    code,
                    signal,
                    error,
                })) => self.exited(generation, code, signal, error).await,
                Inbound::Seq(Sequenced::Event(event @ Event::Hook { .. })) => {
                    self.hook_from_host(event).await
                }
                Inbound::Seq(Sequenced::ConnOpen {
                    conn,
                    kind,
                    generation,
                }) => self.open_conn(conn, kind, generation),
                Inbound::Seq(Sequenced::ConnData { conn, bytes }) => {
                    self.to_conn(conn, conns::FromHost::Data(bytes))
                }
                Inbound::Seq(Sequenced::ConnEof { conn }) => {
                    self.to_conn(conn, conns::FromHost::Eof)
                }
                Inbound::Seq(Sequenced::ConnClose { conn }) => self.closed_by_host(conn),
                Inbound::Seq(Sequenced::Mail(mail)) => self.mail_from_host(mail),
                Inbound::Seq(Sequenced::Event(Event::Gap { lost_from, lost_to })) => {
                    tracing::warn!(lost_from, lost_to, "agent link: the host's log overflowed");
                    let open: Vec<mpsc::Sender<PaneText>> = self
                        .lock_gens()
                        .values_mut()
                        .filter_map(|g| {
                            // What was lost may have said so.
                            g.started = true;
                            g.out.clone().filter(|_| g.exit.is_none())
                        })
                        .collect();
                    for out in open {
                        let _ = out
                            .send(PaneText::Output(GAP_NOTICE.as_bytes().to_vec()))
                            .await;
                    }
                    // A resize nudge, so a full-screen agent redraws.
                    let (rows, cols) = *self.size.lock().unwrap_or_else(|e| e.into_inner());
                    self.end.control(Frame::Resize { rows, cols });
                }
                Inbound::Seq(other) => {
                    tracing::warn!(
                        ?other,
                        "agent link: a daemon-bound frame the daemon does not take"
                    );
                }
                Inbound::Control(Frame::ModeReply(reply)) => self.mode.reply(reply),
                Inbound::Control(Frame::RingKeysReply(reply)) => self.keys.reply(reply),
                Inbound::Control(Frame::NetBlocked(table)) => {
                    let agent = self
                        .identity_of(None)
                        .and_then(|running| running.agent_type);
                    let agent = agent.and_then(|t| serde_json::from_value(t.into()).ok());
                    if self.net.set_blocked(table, agent.as_ref()) {
                        self.poke_watcher();
                    }
                }
                Inbound::Control(Frame::ProcsReply(reply)) => self.procs.reply(reply),
                Inbound::Control(Frame::Error(error)) => {
                    tracing::warn!(?error, "agent link: the host reported an error");
                }
                Inbound::Control(other) => {
                    tracing::debug!(?other, "agent link: ignoring a control frame");
                }
            }
        }
    }
}

/// Why one connection attempt failed.
#[derive(Debug)]
enum ConnectError {
    /// A refusal no reconnect can cure.
    Fatal(String),
    /// Anything a later attempt may get past.
    Retry(String),
}

/// The empty, final `HOOK_REPLY` that closes relayed connection `conn`.
fn hook_end(conn: u32) -> Frame {
    Frame::HookReply {
        conn,
        fin: true,
        bytes: Vec::new(),
    }
}

fn incompatible(theirs: u32) -> String {
    format!(
        "the agent image's dot-agent-deck speaks link protocol {theirs}; this daemon needs {LINK_VERSION}: rebuild the image"
    )
}

fn jitter_ms() -> u32 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b)
}

/// What a relayed hook connection may hand the daemon: its status events.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Relayable {
    /// The status events, one JSON line each, as the daemon's hook socket
    /// reads them.
    pub lines: Vec<u8>,
    /// What was refused, one short reason per line: never the line itself.
    pub refused: Vec<String>,
}

/// [`relayable_as`] with no agent type to bind to.
#[cfg(test)]
pub(crate) fn relayable(bytes: &[u8], owner: &StatusOwner) -> Relayable {
    relayable_as(bytes, owner, None)
}

/// Sort a relayed hook connection's lines into what goes to the daemon and
/// what does not. A line goes only when it is one bare status event: a JSON
/// object with no `message_type`, which the daemon's hook socket reads as an
/// [`crate::event::AgentEvent`] and nothing else. A `question` message goes
/// as the bare event it carries, so the card reads the status it reports;
/// the question itself, which only a held `question` connection may raise,
/// does not. Every other message — a dispatch, a delegation, a work-done, the inbox, a card, a schedule,
/// anything else a `message_type` names — is refused. Each line that goes is
/// written again from its parsed form, so what the daemon reads is exactly
/// what was checked.
///
/// Every event that goes is bound to `owner`, the pane and spawn the link
/// was started for: one naming another pane, another agent or another
/// capability is refused, and one that names none of them is given the
/// link's. So an agent in a sandbox reports only its own card's status, and
/// cannot make the daemon show a card for a pane that is not its own.
///
/// Each event is also bound to `agent_type`, the type the daemon started the
/// agent as (spelled as the hook socket reads it): one naming another type is
/// refused, and one naming none is given it. And whatever its type, an event
/// loses the metadata the daemon would read as a path, a turn or a telemetry
/// run on its own machine ([`DAEMON_LOCAL_METADATA_KEYS`]): the agent runs in
/// its actor, so a rollout it names is not on the daemon's disk, and the
/// daemon must not open whatever file of its own the name happens to match;
/// and the deck's launch shim, which gives an agent started inside another its
/// own run, does not run there, so no run the event names was given by the
/// deck.
pub(crate) fn relayable_as(
    bytes: &[u8],
    owner: &StatusOwner,
    agent_type: Option<&str>,
) -> Relayable {
    let mut out = Relayable::default();
    for raw in bytes.split(|b| *b == b'\n') {
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let value = match serde_json::from_slice::<serde_json::Value>(raw) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => {
                out.refused.push("not a JSON object".into());
                continue;
            }
        };
        let event = match value.get("message_type") {
            None => value,
            Some(serde_json::Value::String(kind)) if kind == "question" => {
                match question_status(value) {
                    Some(event) => event,
                    None => {
                        out.refused.push("a question with no event".into());
                        continue;
                    }
                }
            }
            Some(serde_json::Value::String(kind)) => {
                out.refused
                    .push(format!("message_type {}", short_name(kind)));
                continue;
            }
            Some(_) => {
                out.refused.push("a malformed message_type".into());
                continue;
            }
        };
        let mut event = event;
        if let Err(why) = bind_to_owner(&mut event, owner) {
            out.refused.push(why.to_string());
            continue;
        }
        if let Err(why) = bind_to_agent_type(&mut event, agent_type) {
            out.refused.push(why.to_string());
            continue;
        }
        strip_daemon_local_metadata(&mut event);
        let event = serde_json::Value::Object(event);
        if serde_json::from_value::<crate::event::AgentEvent>(event.clone()).is_err() {
            out.refused.push("not a status event".into());
            continue;
        }
        match serde_json::to_vec(&event) {
            Ok(line) => {
                out.lines.extend_from_slice(&line);
                out.lines.push(b'\n');
            }
            Err(_) => out.refused.push("not a status event".into()),
        }
    }
    out
}

/// Bind `event` to `owner`: each of its pane, agent and capability must be
/// the owner's or absent, and an absent one becomes the owner's; an agent
/// or a capability the owner has none of is removed. A link that knows no
/// pane binds nothing to one, so it relays nothing.
fn bind_to_owner(
    event: &mut serde_json::Map<String, serde_json::Value>,
    owner: &StatusOwner,
) -> Result<(), &'static str> {
    if owner.pane_id.is_none() {
        return Err("no pane to bind it to");
    }
    for (field, want, refusal) in [
        ("pane_id", &owner.pane_id, "a status event for another pane"),
        (
            "agent_id",
            &owner.agent_id,
            "a status event for another agent",
        ),
        (
            "token",
            &owner.token,
            "a status event with another capability",
        ),
    ] {
        let Some(want) = want else {
            // Nothing to bind it to: a value the sandbox supplied is
            // dropped, never passed on as if the daemon had given it.
            event.remove(field);
            continue;
        };
        match event.get(field) {
            None | Some(serde_json::Value::Null) => {
                event.insert(field.to_string(), serde_json::Value::String(want.clone()));
            }
            Some(serde_json::Value::String(have)) if have == want => {}
            Some(_) => return Err(refusal),
        }
    }
    Ok(())
}

/// The status-event metadata the daemon reads as naming something on its own
/// machine: the Claude Code transcript it would read for an interrupted turn,
/// the Codex rollout it would read for a turn's failure and the run's usage,
/// and the turn it would watch there. An agent in an actor has none of them
/// on the daemon's disk, so a path it names could only be a file of
/// the daemon's own. And the run of an agent started inside another, with its
/// parent ([`crate::telemetry::nested`]): the launch shim on the daemon's
/// machine mints those, and an actor has none.
const DAEMON_LOCAL_METADATA_KEYS: [&str; 5] = [
    crate::claude_interrupt::CLAUDE_TRANSCRIPT_PATH_METADATA_KEY,
    crate::codex_rollout_tail::CODEX_TRANSCRIPT_PATH_METADATA_KEY,
    crate::codex_rollout_tail::CODEX_TURN_ID_METADATA_KEY,
    crate::telemetry::nested::RUN_METADATA_KEY,
    crate::telemetry::nested::PARENT_METADATA_KEY,
];

/// Remove [`DAEMON_LOCAL_METADATA_KEYS`] from `event`'s metadata.
fn strip_daemon_local_metadata(event: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some(serde_json::Value::Object(metadata)) = event.get_mut("metadata") {
        for key in DAEMON_LOCAL_METADATA_KEYS {
            metadata.remove(key);
        }
    }
}

/// Bind `event` to `agent_type`, the type the daemon started the agent as:
/// one naming another type is refused, one naming none is given it. With no
/// type to bind to, the event's own stands.
fn bind_to_agent_type(
    event: &mut serde_json::Map<String, serde_json::Value>,
    agent_type: Option<&str>,
) -> Result<(), &'static str> {
    let Some(want) = agent_type else {
        return Ok(());
    };
    match event.get("agent_type") {
        None | Some(serde_json::Value::Null) => {
            event.insert(
                "agent_type".to_string(),
                serde_json::Value::String(want.to_string()),
            );
            Ok(())
        }
        Some(serde_json::Value::String(have)) if have == want => Ok(()),
        Some(_) => Err("a status event for another agent type"),
    }
}

/// `sentence` as the deck writes it into an agent's pane, which a person
/// reads: without the frame around Substrate's words. The deck frames a
/// pane's text whole when it quotes it to another agent.
fn pane_line(sentence: &str) -> String {
    let sentence = crate::untrusted_text::without_substrate_frame(sentence);
    format!("\r\n[dot-agent-deck] {sentence}\r\n")
}

/// The most characters of a [`Reason`]'s content, not counting the markers
/// around outside text in it: room for git's words on a clone that
/// failed, its repository's URL in them, and the host's hint after them.
const REASON_CHARS: usize = 400;

/// Why an agent did not start, its link ended or its wake failed, for its
/// record and its pane alike. Its words can be the host's or Substrate's, so
/// it is made in one place ([`Self::of`]): one printable line of at most
/// [`REASON_CHARS`] of content, what looks like a credential hidden, and Substrate's
/// words still framed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reason(String);

impl Reason {
    fn of(why: &str) -> Self {
        let text = crate::state::normalise_untrusted_text(why).replace(['\n', '\t'], " ");
        // Before the cut, which could leave a credential's beginning.
        let text = crate::substrate::repository::guarded(&text);
        let text = crate::untrusted_text::cut_keeping_substrate_frame(text.trim(), REASON_CHARS);
        Self(if text.is_empty() {
            "no reason was given".to_string()
        } else {
            text
        })
    }

    /// The pane's last line: `lead`, then the reason.
    fn last_line(&self, lead: &str) -> PaneText {
        PaneText::LastLine(pane_line(&format!("{lead}{}", self.0)).into_bytes())
    }
}

/// The bare status event a `question` message carries, with the message's
/// token and pane id, which the daemon attests it by.
fn question_status(
    mut message: serde_json::Map<String, serde_json::Value>,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let serde_json::Value::Object(mut event) = message.remove("event")? else {
        return None;
    };
    for key in ["token", "pane_id"] {
        if let Some(value) = message.remove(key) {
            event.entry(key).or_insert(value);
        }
    }
    event.remove("message_type");
    Some(event)
}

/// A `message_type` for a log line: a short name, never arbitrary text.
fn short_name(kind: &str) -> String {
    if kind.len() <= 32 && kind.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        kind.to_string()
    } else {
        "(unrecognised)".to_string()
    }
}

/// Hand the status events of one relayed hook connection ([`relayable`]'s
/// `lines`) to this daemon's own hook socket, and the socket's answer back
/// to the host. `permits` are the relay's slots: this pane's, held until the
/// relay ends so the pane's hooks keep their order, and the daemon-wide one,
/// given back as soon as the daemon's socket is done with. Every wait is
/// bounded by the host's own [`crate::hook::SIGNAL_ACK_TIMEOUT`], past which
/// the host has stopped waiting for this answer anyway.
async fn relay_hook(
    end: Arc<LinkEnd>,
    socket: PathBuf,
    conn: u32,
    lines: Vec<u8>,
    permits: (OwnedSemaphorePermit, OwnedSemaphorePermit),
) {
    let (_own, shared) = permits;
    let deadline = tokio::time::Instant::now() + crate::hook::SIGNAL_ACK_TIMEOUT;
    let relayed = tokio::time::timeout_at(deadline, async {
        let mut stream = tokio::net::UnixStream::connect(&socket).await?;
        stream.write_all(&lines).await?;
        stream.shutdown().await?;
        let mut buf = vec![0u8; 8192];
        loop {
            let n = stream.read(&mut buf).await?;
            if n == 0 {
                return Ok::<_, std::io::Error>(());
            }
            end.control_wait(Frame::HookReply {
                conn,
                fin: false,
                bytes: buf[..n].to_vec(),
            })
            .await;
        }
    })
    .await;
    drop(shared);
    match relayed {
        Ok(Ok(())) => tracing::debug!(conn, "agent link: relayed a status hook"),
        Ok(Err(e)) => {
            tracing::warn!(conn, error = %e, "agent link: relaying a hook into the daemon failed")
        }
        Err(_) => tracing::warn!(
            conn,
            "agent link: relaying a hook into the daemon timed out"
        ),
    }
    if tokio::time::timeout_at(deadline, end.control_wait(hook_end(conn)))
        .await
        .is_err()
    {
        tracing::debug!(
            conn,
            "agent link: no room to end a relayed hook before the host stopped waiting for it"
        );
    }
}

/// A generation's output, as the daemon's `pump_reader` reads it.
pub struct RemoteReader {
    rx: mpsc::Receiver<PaneText>,
    pending: Vec<u8>,
    at: usize,
    /// Whether `pending` is the deck's last line ([`AgentPty::reads_last_line`]).
    last_line: Arc<AtomicBool>,
}

impl Read for RemoteReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.at >= self.pending.len() {
            match self.rx.blocking_recv() {
                Some(text) => {
                    let last = matches!(text, PaneText::LastLine(_));
                    self.last_line.store(last, Ordering::SeqCst);
                    let (PaneText::Output(bytes) | PaneText::LastLine(bytes)) = text;
                    self.pending = bytes;
                    self.at = 0;
                }
                // The generation exited: its sender is gone.
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.at);
        buf[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

struct RemoteWriter {
    session: Arc<LinkSession>,
    generation: u32,
}

impl Write for RemoteWriter {
    /// Push up to [`IN_CHUNK`] of `buf` as one `IN` frame, once the host has
    /// room for it: while [`IN_WINDOW`] bytes are outstanding this waits, as a
    /// write to a local terminal whose agent is not reading waits. Fails once
    /// the generation or the session has ended.
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let core = &self.session.core;
        // PRD #2662 M4: typing in the pane wakes a sleeping agent; the
        // keystrokes wait in the log and reach it after the wake.
        core.bump_activity();
        core.wake(WakeTrigger::Person);
        loop {
            if core.exit_status(self.generation).is_some() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the agent exited; the keystrokes were not sent",
                ));
            }
            if core.stopping.load(Ordering::SeqCst) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the agent link has ended; the keystrokes were not sent",
                ));
            }
            let mut sent = core.in_sent.lock().unwrap_or_else(|e| e.into_inner());
            let done = core.end.peer_input_done();
            let room = IN_WINDOW.saturating_sub(sent.saturating_sub(done));
            if room > 0 {
                let n = buf
                    .len()
                    .min(IN_CHUNK)
                    .min(usize::try_from(room).unwrap_or(usize::MAX));
                // A refusal is the keystrokes' half of the log, full of frames
                // the host has not acknowledged yet (the link is down): wait,
                // as for the window.
                if core.end.push(Sequenced::In(buf[..n].to_vec())).is_ok() {
                    *sent += n as u64;
                    drop(sent);
                    core.bump_activity();
                    return Ok(n);
                }
            }
            drop(sent);
            core.end.wait_peer_input_done(done, IN_WAIT_TICK);
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct RemoteMaster {
    session: Arc<LinkSession>,
}

impl portable_pty::MasterPty for RemoteMaster {
    fn resize(&self, size: PtySize) -> Result<(), anyhow::Error> {
        *self
            .session
            .core
            .size
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (size.rows, size.cols);
        self.session.core.end.control(Frame::Resize {
            rows: size.rows,
            cols: size.cols,
        });
        Ok(())
    }

    fn get_size(&self) -> Result<PtySize, anyhow::Error> {
        let (rows, cols) = *self
            .session
            .core
            .size
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Ok(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>, anyhow::Error> {
        Err(anyhow::anyhow!("a remote pane's output has one reader"))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>, anyhow::Error> {
        Err(anyhow::anyhow!("a remote pane's input has one writer"))
    }

    fn process_group_leader(&self) -> Option<libc::pid_t> {
        None
    }

    fn as_raw_fd(&self) -> Option<std::os::unix::io::RawFd> {
        None
    }
}

#[derive(Debug)]
struct RemoteChild {
    session: Arc<LinkSession>,
    generation: u32,
}

impl RemoteChild {
    /// `generation`'s child, counted as one of the session's keepers.
    fn new(session: Arc<LinkSession>, generation: u32) -> Self {
        *session
            .core
            .keepers
            .lock()
            .unwrap_or_else(|e| e.into_inner()) += 1;
        Self {
            session,
            generation,
        }
    }
}

/// The deck letting go of the last child — once a close or a shutdown has
/// stopped it, or a spawn that failed — ends the session, unless a restart
/// holds it ([`SessionHold`]) to start the next generation on it. Its other
/// handles do not keep it alive: an attached client holds the pane's writer
/// for as long as it stays attached, and the actor must not wait for that
/// client to leave.
impl Drop for RemoteChild {
    fn drop(&mut self) {
        if self.session.core.let_go() {
            self.session.end();
        }
    }
}

/// PRD #2662 M3: a restart's claim on a launch's session
/// ([`RemoteLaunch::hold`]). While it is held, the outgoing generation's
/// child letting go does not end the session; dropping it ends the session
/// when nothing else keeps it (the restart did not start a new generation).
#[derive(Debug)]
pub struct SessionHold {
    session: Arc<LinkSession>,
}

impl Drop for SessionHold {
    fn drop(&mut self) {
        self.session.core.holds.fetch_sub(1, Ordering::SeqCst);
        if self.session.core.let_go() {
            self.session.end();
        }
    }
}

#[derive(Debug)]
struct RemoteKiller {
    session: Arc<LinkSession>,
    generation: u32,
}

impl portable_pty::ChildKiller for RemoteKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        self.session.signal(self.generation, libc::SIGKILL);
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(RemoteKiller {
            session: Arc::clone(&self.session),
            generation: self.generation,
        })
    }
}

impl portable_pty::ChildKiller for RemoteChild {
    fn kill(&mut self) -> std::io::Result<()> {
        self.session.signal(self.generation, libc::SIGKILL);
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(RemoteKiller {
            session: Arc::clone(&self.session),
            generation: self.generation,
        })
    }
}

impl portable_pty::Child for RemoteChild {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Ok(self.session.core.exit_status(self.generation))
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        Ok(self.session.core.wait(self.generation))
    }

    /// No pid on this machine. A teardown asking for a signal while it reads
    /// the pid gets it sent over the link instead.
    fn process_id(&self) -> Option<u32> {
        let _ = crate::platform::proc::answer_signal_request(|signal| {
            self.session.signal(self.generation, signal)
        });
        None
    }
}

#[cfg(test)]
mod tests;
