//! Whether a request on the attach socket came from a process running in one
//! of this daemon's panes (PRD #1790, the maintainer's decision of
//! 2026-12-03: person-only verbs need proof of a person).
//!
//! # The problem
//!
//! A request's `caller` field is the sender's pane claim, copied from the
//! pane's environment (`DOT_AGENT_DECK_PANE_ID`, `DOT_AGENT_DECK_AGENT_ID`,
//! `DOT_AGENT_DECK_PANE_CAPABILITY`). An absent claim used to mean "a person",
//! so an agent that removed those three variables before running the CLI was
//! taken for the person on the verbs left to the person.
//!
//! # What this module answers
//!
//! The kernel reports the process on the other end of the attach socket
//! (`SO_PEERCRED` on Linux, `LOCAL_PEERPID` on macOS), and an agent cannot
//! change that by editing its environment. Every pane process starts as the
//! daemon's own child, and each leads its pane's session (the PTY spawn makes
//! it one). So [`classify_with`] answers [`Origin::Pane`] when the sender
//! descends from the daemon's own process, or when it, or any process it
//! descends from, is a pane's process or belongs to a pane's session;
//! [`Origin::Person`] when the walk up its parents reaches the top of the
//! tree without meeting any of them; and [`Origin::Unknown`] when its
//! ancestry cannot be read to the top, which the person-only verbs refuse as
//! they refuse a pane (fail closed).
//!
//! # Why descending from the daemon is enough (the orchestrator's decision
//! # of 2026-12-03)
//!
//! A person's TUI, desktop app or CLI started outside the deck does not
//! descend from the daemon: the TUI and the desktop app start the daemon
//! detached as *their* child (`daemon_attach::spawn_daemon_serve_detached`),
//! so they are its parent, not its descendants, and a daemon restarted by
//! `restart-daemon` is a new process whose pid is the one compared. A remote
//! client reaches the socket through `sshd`, which the daemon did not start.
//! A pane's process, by contrast, is the daemon's child from its fork until
//! it is reaped: before its pane is published, while it is closed or
//! respawned and given its termination grace, and while a retry of an
//! unconfirmed close holds it. The ancestry answers for all of those without
//! the registry having to name the process at that instant. The daemon's own
//! process is not its own descendant, so a client running in the daemon's
//! process is judged by its parents like any other.
//!
//! # What counts as a pane
//!
//! Every process this daemon started in a pane, a plain shell pane's
//! included. A person typing a command into a deck shell pane is refused
//! like the pane's agent: that shell already carries the pane's identity, so
//! the CLI it runs was refused before this check existed, and the docs say a
//! shell opened in a deck pane counts as that pane. A TUI or a desktop app
//! started from inside one of this daemon's panes counts as that pane too: it
//! runs in the pane's session, as a forged CLI does, and nothing the kernel
//! reports tells the two apart. A client attached to a *different* daemon is
//! judged by that daemon's panes, so a TUI run inside a pane of one deck,
//! attached to another, is a person to the second.
//!
//! # Pane members that left the daemon's tree, and panes that have ended
//!
//! A process whose parent exits is re-parented out of the daemon's tree, so
//! the walk also matches sessions. A member that lost its parents still
//! carries its pane's session, whose id is the pane leader's pid, and that
//! session is recognised two ways:
//!
//! - while the leader has not been reaped, running or exited, its parent is
//!   still the daemon, so a session whose leader is the daemon's child is a
//!   pane's. This holds from the fork, before the registry has the leader's
//!   pid at all;
//! - from the moment the fork returns, before any later step of the spawn
//!   can fail and reap the leader, the registry keeps the leader's pid
//!   ([`PaneProcesses::ended`], `AgentPtyRegistry`'s `PaneForks`), through
//!   publication, close, respawn, a retried close and a spawn that failed
//!   after its fork, whether or not a record still names the pane. It is
//!   dropped once the pid is seen held by a process with another start
//!   time, or once two listings of every process, the second begun after
//!   the first ended, each found the pid free and nothing in the session.
//!   One listing is not an atomic look: a member that forks and exits while
//!   it is read can make its session look empty, so a listing in which a
//!   listed process is gone before its session is read decides nothing, and
//!   one listing alone never drops a session.
//!
//! The registry is copied before the walk reads the process table, so a
//! leader recorded after the copy and reaped before the walk's reads would
//! be in neither. [`classify_settled`] copies the registry again after the
//! walk and keeps a [`Origin::Person`] answer only when the walk's own reads,
//! judged against the second copy too, still say so: a leader is recorded
//! before anything can reap it, so one reaped before the walk read is in the
//! second copy, and the walk read its pid as the session it was matching.
//!
//! What this gives up (the orchestrator's decision of 2026-12-03, "C wins"):
//! a session whose leader the registry kept, whose pid was later reissued
//! to a person's terminal that called `setsid` and exited before any
//! request was classified, leaving a process of its own in that session,
//! cannot be told from the pane's: a pane member forked after its leader
//! was reaped looks the same. Such a process is refused like a pane; a
//! terminal of the person's own whose session the deck never ran is not
//! affected.
//!
//! The controlling terminal does not answer this: when a session leader
//! exits the kernel clears the controlling terminal of every member of its
//! session, so the members that need recognising no longer carry one.
//!
//! A pane whose process has ended keeps its card, and its pid can be given
//! to an unrelated process later. Such a pid is matched only as a *session*
//! ([`PaneProcesses::ended`]), and only while no other process holds it: a
//! session's id stays out of reuse while any member of the session lives,
//! so a session with that id is still the pane's.
//!
//! A remote deck is reached through an `ssh -L` forwarded socket, so on the
//! remote host the process on the other end is `sshd`, which runs in no pane
//! of the remote daemon: a person's request from a remote client is accepted,
//! as before.
//!
//! # What it is NOT
//!
//! Not a boundary against a deliberate same-uid adversary (issue #1129 put
//! the deck's trust boundary at the OS user; `hook_provenance`'s module docs
//! have the argument). A process that starts a new session *and* leaves the
//! pane's process tree (double fork with `setsid`) is no longer seen in the
//! pane, and an agent can reach the socket through a relay of its own. What
//! the check removes is the cheap path: deleting three variables from the
//! environment.
//!
//! # Platforms
//!
//! Linux reads the session with `getsid(2)` and the parent from
//! `/proc/<pid>/stat`, which still names the parent of an exited, unreaped
//! process. macOS reads the session with `getsid(2)` and the parent with
//! `proc_pidinfo`, asked with the `arg` that makes it find an exited,
//! unreaped process too (`platform::proc::unix`, with the XNU source it
//! rests on).
//! Windows has no sessions, so none of the session matching applies: a pane
//! member whose parent exited reads as the top of its tree and is taken for
//! a person. The pane's job object, which every process the pane starts
//! joins, is what could stand in there; it is not consulted today.

use std::collections::{HashMap, HashSet};

use crate::control_plane::{
    CallerClass, Connection, EndpointClass, UnsupportedReason, UnverifiedReason,
};

/// Where a request on the attach socket came from, as far as the kernel and
/// the process table say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The sender runs in none of this daemon's panes: the walk up its
    /// parents reached the top of the tree without meeting a pane's process
    /// or a pane's session.
    Person,
    /// The sender, or a process it descends from, is one of this daemon's
    /// pane processes or belongs to a pane's session.
    Pane,
    /// The sender could not be identified, or its ancestry could not be read
    /// to the top: refused like [`Origin::Pane`] by every person-only verb.
    Unknown,
}

impl Origin {
    /// Whether a person-only verb may proceed for this origin.
    pub fn is_person(self) -> bool {
        self == Origin::Person
    }
}

/// What a daemon runs in its panes, as [`classify_with`] reads it
/// (`AgentPtyRegistry::pane_process_ids`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PaneProcesses {
    /// Processes running in a pane, each leading its pane's session: a
    /// sender that is one, descends from one or belongs to one's session is
    /// a pane.
    pub live: HashSet<u32>,
    /// Pids of panes whose process has ended and that no other process holds
    /// now: matched only as a session id, which members of the pane's
    /// session still carry, never as a process or a parent, since a later
    /// process given the pid is not the pane.
    pub ended: HashSet<u32>,
    /// The daemon's own pid (`std::process::id()` in the daemon), every pane
    /// process's parent: a sender that descends from it is a pane, whatever
    /// the records above say. The daemon's process itself is not one of its
    /// descendants. `None` checks the records alone.
    pub daemon: Option<u32>,
    /// PRD #1886 (design 2.1): the leaders, running or ended, of panes the
    /// daemon started as a person's plain shell
    /// ([`crate::control_plane::PaneKind::PersonShell`]). Every other leader
    /// a walk matches is an agent's pane, a leader the registry has no record
    /// of included.
    pub person_shells: HashSet<u32>,
    /// PRD #1886: the pane id of each running leader, for the refusal log.
    pub pane_ids: HashMap<u32, String>,
}

impl PaneProcesses {
    /// Running panes only: `pids` is [`Self::live`].
    pub fn running(pids: impl IntoIterator<Item = u32>) -> Self {
        Self {
            live: pids.into_iter().collect(),
            ..Self::default()
        }
    }

    /// `self`, a later snapshot, also matching every pid `earlier` named:
    /// running in either is running (matched as a process and a session),
    /// ended in either and running in neither is ended. Its kinds and pane
    /// ids are `self`'s.
    fn widened_by(mut self, earlier: &PaneProcesses) -> PaneProcesses {
        self.live.extend(earlier.live.iter().copied());
        self.ended.extend(earlier.ended.iter().copied());
        let live = &self.live;
        self.ended.retain(|pid| !live.contains(pid));
        self
    }

    fn is_pane_session(&self, sid: u32) -> bool {
        self.live.contains(&sid) || self.ended.contains(&sid)
    }
}

/// The process-table reads [`classify_with`] makes, injectable so a test can
/// stand in a process table.
pub struct Lookups {
    /// The session a process belongs to (`getsid(2)`); `None` when it cannot
    /// be read or the platform has no sessions.
    pub session_of: fn(u32) -> Option<u32>,
    /// A process's parent; `None` when it cannot be read.
    pub parent_of: fn(u32) -> Option<u32>,
    /// Whether a process exited and only a handle somebody holds keeps its
    /// number ([`crate::platform::proc::ended_and_held`]).
    pub ended: fn(u32) -> bool,
}

/// This platform's process table.
pub const PLATFORM: Lookups = Lookups {
    session_of: crate::platform::proc::session_of,
    parent_of: crate::platform::proc::parent_even_ended_of,
    ended: crate::platform::proc::ended_and_held,
};

/// How many parents [`classify_with`] follows before answering
/// [`Origin::Unknown`].
const MAX_DEPTH: usize = crate::platform::proc::MAX_ANCESTRY_DEPTH;

/// Where the process walk placed a sender (PRD #1886, design 2.1 and 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// The walk reached the top of the tree without meeting a pane.
    Person,
    /// The sender runs in a pane. `leader` is the pane process or session
    /// leader the walk matched, or, when it matched by descending from the
    /// daemon, the daemon's child on the way (a pane not published yet).
    Pane { leader: Option<u32> },
    /// The walk could not finish on a host where it normally does: refused
    /// client-only requests.
    Unverified(UnverifiedReason),
    /// The walk cannot work on this host or platform at all: admitted.
    Unsupported(UnsupportedReason),
}

impl Placement {
    /// The PRD #1790 answer the person-only verbs read: anything but a
    /// person or a pane is [`Origin::Unknown`] there, as before.
    pub fn origin(self) -> Origin {
        match self {
            Placement::Person => Origin::Person,
            Placement::Pane { .. } => Origin::Pane,
            Placement::Unverified(_) | Placement::Unsupported(_) => Origin::Unknown,
        }
    }
}

/// What the daemon learned about its host once, at startup (design 2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Host {
    /// The platform has parent lookups and the daemon could read its own
    /// process entry with them.
    pub parent_lookups: bool,
    /// `/proc` hides other users' processes (`hidepid` or `subset=pid`).
    pub hides_other_users: bool,
}

impl Host {
    /// A host where the walk works and nothing is hidden: what
    /// [`classify_with`] assumes.
    pub const WALKABLE: Host = Host {
        parent_lookups: true,
        hides_other_users: false,
    };

    /// This host, probed once per process: the compile-time
    /// [`crate::platform::proc::ANCESTRY_LOOKUP`], a self-probe of the
    /// daemon's own entry, and on Linux `/proc/self/mountinfo`. Recorded
    /// before the first accept ([`init_host`]); no request or environment
    /// variable sets it.
    pub fn current() -> Host {
        static HOST: std::sync::OnceLock<Host> = std::sync::OnceLock::new();
        *HOST.get_or_init(|| Host {
            parent_lookups: crate::platform::proc::ANCESTRY_LOOKUP
                && crate::platform::proc::parent_pid_of(std::process::id()).is_some(),
            hides_other_users: proc_hides_other_users(),
        })
    }
}

/// Record [`Host::current`] now, before the daemon accepts its first
/// connection, so no request can race the probe.
pub fn init_host() {
    let host = Host::current();
    if !host.parent_lookups {
        tracing::warn!(
            "this daemon cannot read process ancestry here, so every caller on the client endpoint \
             is served as a person (agents in deck panes are not told apart on this host)"
        );
    }
}

#[cfg(target_os = "linux")]
fn proc_hides_other_users() -> bool {
    std::fs::read_to_string("/proc/self/mountinfo")
        .map(|text| mountinfo_hides_other_users(&text))
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn proc_hides_other_users() -> bool {
    false
}

/// Whether `/proc/self/mountinfo`'s text mounts `/proc` with `hidepid=1`,
/// `hidepid=2`, `hidepid=invisible`, `hidepid=noaccess` or `subset=pid`
/// (design 2.2). The last `/proc` mount listed is the one in effect.
pub fn mountinfo_hides_other_users(mountinfo: &str) -> bool {
    let mut hides = false;
    for line in mountinfo.lines() {
        // `<id> <parent> <maj:min> <root> <mount point> <mount opts>
        //  [optional fields…] - <fstype> <source> <super opts>`
        let Some((before, after)) = line.split_once(" - ") else {
            continue;
        };
        let fields: Vec<&str> = before.split_whitespace().collect();
        let tail: Vec<&str> = after.split_whitespace().collect();
        if fields.get(4) != Some(&"/proc") || tail.first() != Some(&"proc") {
            continue;
        }
        let options = fields
            .get(5)
            .into_iter()
            .chain(tail.get(2))
            .flat_map(|opts| opts.split(','));
        hides = options.into_iter().any(|option| {
            matches!(
                option,
                "hidepid=1" | "hidepid=2" | "hidepid=invisible" | "hidepid=noaccess" | "subset=pid"
            )
        });
    }
    hides
}

/// Classify the sender `peer` (the pid the kernel reported for the socket,
/// `None` when it could not) against `panes`, the processes this daemon runs
/// in its panes.
pub fn classify_with(peer: Option<u32>, panes: &PaneProcesses, lookups: &Lookups) -> Origin {
    place_with(peer, panes, lookups, Host::WALKABLE).origin()
}

/// How many fresh walks [`place_with`] makes from the peer before an ancestor
/// whose entry keeps disappearing is [`UnverifiedReason::AncestorGone`].
const ANCESTOR_RETRIES: usize = 8;

/// PRD #1886 (design 2.1): [`classify_with`], saying which pane, and telling
/// apart why a walk that cannot finish did not (design 2.2).
///
/// An ancestor whose entry disappears while the walk climbs has exited and
/// been reaped, and the kernel re-parented its children when it exited,
/// before that reap. So the walk starts again from the peer and follows the
/// chain as it stands now, which is the answer a walk begun a moment later
/// would give: a person whose launcher (a shell that started the TUI, a
/// desktop launcher) exits during the walk is a person, not
/// [`UnverifiedReason::AncestorGone`]. A pane member whose parent exits is
/// still in its pane's session, which the fresh walk matches, unless it
/// called `setsid` (the double-fork residual). Only an
/// ancestor still missing after [`ANCESTOR_RETRIES`] walks is
/// [`UnverifiedReason::AncestorGone`].
pub fn place_with(
    peer: Option<u32>,
    panes: &PaneProcesses,
    lookups: &Lookups,
    host: Host,
) -> Placement {
    place_reading(peer, panes, lookups, host, &mut Reads::default())
}

/// [`place_with`], leaving in `reads` what the walk that gave the answer read.
fn place_reading(
    peer: Option<u32>,
    panes: &PaneProcesses,
    lookups: &Lookups,
    host: Host,
    reads: &mut Reads,
) -> Placement {
    if !host.parent_lookups {
        return Placement::Unsupported(UnsupportedReason::NoParentLookups);
    }
    let Some(peer) = peer else {
        return Placement::Unverified(UnverifiedReason::PeerCredentialsUnavailable);
    };
    for _ in 0..ANCESTOR_RETRIES {
        *reads = Reads::default();
        let placement = walk(peer, panes, host, &mut Recording { lookups, reads });
        if placement != Placement::Unverified(UnverifiedReason::AncestorGone) {
            return placement;
        }
    }
    Placement::Unverified(UnverifiedReason::AncestorGone)
}

/// The process-table reads one walk makes.
trait Table {
    fn session_of(&mut self, pid: u32) -> Option<u32>;
    fn parent_of(&mut self, pid: u32) -> Option<u32>;
    fn ended(&mut self, pid: u32) -> bool;
}

/// What one walk read, each fact about a pid read at most once, so
/// the walk sees one answer per process and can be judged again against a
/// later snapshot without reading again ([`place_settled`]).
#[derive(Debug, Default)]
struct Reads {
    session: HashMap<u32, Option<u32>>,
    parent: HashMap<u32, Option<u32>>,
    ended: HashMap<u32, bool>,
}

/// Reads the process table through `lookups`, keeping each answer in `reads`.
struct Recording<'a> {
    lookups: &'a Lookups,
    reads: &'a mut Reads,
}

impl Table for Recording<'_> {
    fn session_of(&mut self, pid: u32) -> Option<u32> {
        let read = self.lookups.session_of;
        *self.reads.session.entry(pid).or_insert_with(|| read(pid))
    }

    fn parent_of(&mut self, pid: u32) -> Option<u32> {
        let read = self.lookups.parent_of;
        *self.reads.parent.entry(pid).or_insert_with(|| read(pid))
    }

    fn ended(&mut self, pid: u32) -> bool {
        let read = self.lookups.ended;
        *self.reads.ended.entry(pid).or_insert_with(|| read(pid))
    }
}

/// Answers from a [`Reads`] alone. `missed` is set when the walk asks for a
/// read the record does not hold, which a walk over the same reads judged
/// against more panes cannot do: it takes the same path until a match ends
/// it.
struct Replay<'a> {
    reads: &'a Reads,
    missed: bool,
}

impl Table for Replay<'_> {
    fn session_of(&mut self, pid: u32) -> Option<u32> {
        self.reads.session.get(&pid).copied().unwrap_or_else(|| {
            self.missed = true;
            None
        })
    }

    fn parent_of(&mut self, pid: u32) -> Option<u32> {
        self.reads.parent.get(&pid).copied().unwrap_or_else(|| {
            self.missed = true;
            None
        })
    }

    fn ended(&mut self, pid: u32) -> bool {
        self.reads.ended.get(&pid).copied().unwrap_or_else(|| {
            self.missed = true;
            false
        })
    }
}

/// One walk up from `peer` against `panes`, reading through `table`.
fn walk(peer: u32, panes: &PaneProcesses, host: Host, table: &mut impl Table) -> Placement {
    let mut current = peer;
    let mut below = None;
    for _ in 0..MAX_DEPTH {
        if panes.live.contains(&current) {
            return Placement::Pane {
                leader: Some(current),
            };
        }
        // Every pane process is the daemon's child: a sender below the
        // daemon is in a pane, published or not, closing or not.
        if current != peer && panes.daemon == Some(current) {
            return Placement::Pane { leader: below };
        }
        // A pane's process leads its session, so the session id is that
        // process's pid; a member that left the pane's process tree (its
        // parent exited) still carries it, as does a member that outlived
        // the pane's process.
        let session = table.session_of(current);
        if let Some(sid) = session.filter(|sid| panes.is_pane_session(*sid)) {
            return Placement::Pane { leader: Some(sid) };
        }
        // PRD #1790 (audit B1, round 4): a session led by the daemon's own
        // child is a pane's, recorded or not. The leader keeps the daemon as
        // its parent until the daemon reaps it, exited or not, which covers
        // the fork's return before the registry has its pid.
        if let (Some(daemon), Some(sid)) = (panes.daemon, session)
            && sid != current
            && sid != daemon
            && table.parent_of(sid) == Some(daemon)
        {
            return Placement::Pane { leader: Some(sid) };
        }
        if current <= 1 {
            return Placement::Person;
        }
        let Some(parent) = table.parent_of(current) else {
            // PRD #1886 (design 2.2): the peer runs as the user, so its own
            // entry is visible even where other users' are hidden: a missing
            // peer is one that has gone. A missing ancestor is hidden on a
            // host that hides processes, and gone on one that does not.
            return if current == peer {
                Placement::Unverified(UnverifiedReason::PeerGone)
            } else if table.ended(current) {
                // PRD #2828: an ancestor that exited, held open by somebody.
                // It is no pane's process, or the walk had ended at it above.
                Placement::Person
            } else if host.hides_other_users {
                Placement::Unsupported(UnsupportedReason::HiddenAncestor)
            } else {
                Placement::Unverified(UnverifiedReason::AncestorGone)
            };
        };
        if parent == current {
            return Placement::Person;
        }
        below = Some(current);
        current = parent;
    }
    Placement::Unverified(UnverifiedReason::TooDeep)
}

/// PRD #1886 (design 2.1, table): the caller class of a connection accepted on
/// `endpoint`, whose sender the walk placed at `placement` against `panes`.
pub fn caller_class(
    endpoint: EndpointClass,
    placement: Placement,
    panes: &PaneProcesses,
) -> CallerClass {
    let pane_of = |leader: Option<u32>| leader.and_then(|pid| panes.pane_ids.get(&pid).cloned());
    match (endpoint, placement) {
        (EndpointClass::Agent, Placement::Pane { leader }) => CallerClass::AgentPane {
            pane_id: pane_of(leader),
        },
        (EndpointClass::Agent, _) => CallerClass::AgentPane { pane_id: None },
        (EndpointClass::Client, Placement::Person) => CallerClass::Client,
        (EndpointClass::Client, Placement::Pane { leader }) => {
            if leader.is_some_and(|pid| panes.person_shells.contains(&pid)) {
                CallerClass::Client
            } else {
                CallerClass::AgentPane {
                    pane_id: pane_of(leader),
                }
            }
        }
        (EndpointClass::Client, Placement::Unverified(why)) => CallerClass::Unverified { why },
        (EndpointClass::Client, Placement::Unsupported(_)) => CallerClass::Client,
    }
}

/// [`classify_with`] for the process on the other end of `stream`, against
/// the processes `registry` runs in its panes ([`classify_settled`]).
pub fn of_stream(
    stream: &crate::platform::ipc::IpcStream,
    registry: &crate::agent_pty::AgentPtyRegistry,
) -> Origin {
    of_peer(crate::platform::peercred::peer_pid(stream).ok(), registry)
}

/// [`of_stream`] off the async worker (PR #2646 review, Qodo item 3): the
/// walk reads the process table, which can block, so it runs on the blocking
/// pool and leaves the worker free to serve other clients meanwhile. The
/// peer's pid is read from `stream` before the hand-off, so the socket stays
/// with the caller. A walk that panics, or that the runtime cancels, answers
/// [`Origin::Unknown`], which every person-only verb refuses.
pub async fn of_stream_off_worker(
    stream: &crate::platform::ipc::IpcStream,
    registry: &std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
) -> Origin {
    let peer = crate::platform::peercred::peer_pid(stream).ok();
    let registry = std::sync::Arc::clone(registry);
    tokio::task::spawn_blocking(move || of_peer(peer, &registry))
        .await
        .unwrap_or(Origin::Unknown)
}

/// PRD #1886 (design 2.1): who is calling on an attach connection just
/// accepted on `endpoint`, decided once, before its first frame is read. The
/// peer's pid (and, on Linux 6.5 and later, a reference to the exact peer
/// process, `SO_PEERPIDFD`) is taken from the socket now; the walk runs off
/// the async worker. A peer whose process reference says it has exited by
/// the time the walk ends is gone, whatever its pid now names, so, where that
/// reference exists, a pid reissued in the accept window is not followed. A walk that panics or is
/// cancelled reads as gone too.
pub async fn connection_of(
    stream: &crate::platform::ipc::IpcStream,
    registry: &std::sync::Arc<crate::agent_pty::AgentPtyRegistry>,
    endpoint: EndpointClass,
) -> Connection {
    let peer = crate::platform::peercred::peer_pid(stream).ok();
    let reference = PeerReference::of(stream);
    let registry = std::sync::Arc::clone(registry);
    let placed = tokio::task::spawn_blocking(move || {
        let mut last = PaneProcesses::default();
        let placement = place_registry(peer, &registry, &mut last);
        let placement = if reference.exited() {
            Placement::Unverified(UnverifiedReason::PeerGone)
        } else {
            placement
        };
        (placement, last)
    })
    .await;
    let (placement, panes) = placed.unwrap_or((
        Placement::Unverified(UnverifiedReason::PeerGone),
        PaneProcesses::default(),
    ));
    let caller = caller_class(endpoint, placement, &panes);
    // PR #2778: one line per accepted attach connection, so a test can read
    // from the deck log which class and pane a peer was given. Every value is
    // the kernel's or the daemon's own, never text a caller supplied. At
    // `debug`, not `info` (Qodo "Attach traffic swells daemon logs"): a TUI
    // or desktop app opens an attach connection for nearly every request, so
    // at the default level this line would be most of the deck log. Turn it
    // on with `RUST_LOG=dot_agent_deck::request_origin=debug`, as the
    // control-plane tests do.
    tracing::debug!(
        peer_pid = %peer.map_or_else(|| "unknown".to_string(), |pid| pid.to_string()),
        endpoint = endpoint.log_name(),
        caller_class = caller.log_name().as_str(),
        pane = caller.log_pane(),
        "attach caller placed"
    );
    match (&caller, placement) {
        (CallerClass::Unverified { why }, _) => tracing::warn!(
            endpoint = endpoint.log_name(),
            reason = why.log_name(),
            ?peer,
            "attach caller could not be placed; it gets the agent set only"
        ),
        (CallerClass::Client, Placement::Unsupported(reason)) => {
            static WARNED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                tracing::warn!(
                    ?reason,
                    "attach callers cannot be placed on this host; they are served as people"
                );
            }
        }
        _ => {}
    }
    Connection {
        endpoint,
        caller,
        bound: None,
    }
}

/// [`place_settled`] for `peer` against `registry`'s panes, on this host,
/// leaving the snapshot the answer was judged against in `last`.
fn place_registry(
    peer: Option<u32>,
    registry: &crate::agent_pty::AgentPtyRegistry,
    last: &mut PaneProcesses,
) -> Placement {
    let mut snapshot = || {
        let panes = registry.pane_process_ids();
        *last = panes.clone();
        panes
    };
    #[cfg(feature = "e2e")]
    if let Some(lookups) = test_lookups::get(registry) {
        return place_settled(peer, &mut snapshot, &lookups, Host::current());
    }
    place_settled(peer, &mut snapshot, &PLATFORM, Host::current())
}

/// A reference to the exact process on the other end of a socket, where the
/// kernel offers one (Linux 6.5 and later, `SO_PEERPIDFD`), so the daemon can
/// tell that process exited even after its pid number was issued again.
struct PeerReference {
    #[cfg(target_os = "linux")]
    pidfd: Option<std::os::fd::OwnedFd>,
}

impl PeerReference {
    #[cfg(target_os = "linux")]
    fn of(stream: &crate::platform::ipc::IpcStream) -> Self {
        use std::os::fd::{AsRawFd, FromRawFd};
        /// `SO_PEERPIDFD` from `<asm-generic/socket.h>`.
        const SO_PEERPIDFD: libc::c_int = 77;
        let mut fd: libc::c_int = -1;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `fd` is a stack `c_int` that outlives the call and `len`
        // is its size; the kernel writes at most `len` bytes. The socket is
        // the caller's and open for the call. An older kernel answers
        // ENOPROTOOPT, which leaves no reference.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                SO_PEERPIDFD,
                &mut fd as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        let pidfd = (rc == 0 && fd >= 0).then(|| {
            // SAFETY: the kernel just handed this process a new pidfd, which
            // nothing else owns.
            unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) }
        });
        Self { pidfd }
    }

    #[cfg(not(target_os = "linux"))]
    fn of(_stream: &crate::platform::ipc::IpcStream) -> Self {
        Self {}
    }

    /// Whether the referenced process has exited. A pidfd reads as readable
    /// once its process exits. `false` where there is no reference.
    #[cfg(target_os = "linux")]
    fn exited(&self) -> bool {
        use std::os::fd::AsRawFd;
        let Some(pidfd) = &self.pidfd else {
            return false;
        };
        let mut poll = libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid `pollfd` on the stack, a zero timeout.
        let ready = unsafe { libc::poll(&mut poll, 1, 0) };
        ready > 0 && poll.revents & libc::POLLIN != 0
    }

    #[cfg(not(target_os = "linux"))]
    fn exited(&self) -> bool {
        false
    }
}

/// [`classify_settled`] for the sender `peer` against the processes
/// `registry` runs in its panes.
fn of_peer(peer: Option<u32>, registry: &crate::agent_pty::AgentPtyRegistry) -> Origin {
    #[cfg(feature = "e2e")]
    if let Some(lookups) = test_lookups::get(registry) {
        return classify_settled(peer, || registry.pane_process_ids(), &lookups);
    }
    classify_settled(peer, || registry.pane_process_ids(), &PLATFORM)
}

/// Synthetic handler tests can replace process-table reads for one held
/// registry. The guard must be dropped before that registry is dropped.
#[cfg(feature = "e2e")]
#[doc(hidden)]
pub mod test_lookups {
    use super::Lookups;
    use crate::agent_pty::AgentPtyRegistry;
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    fn overrides() -> &'static Mutex<HashMap<usize, Lookups>> {
        static OVERRIDES: OnceLock<Mutex<HashMap<usize, Lookups>>> = OnceLock::new();
        OVERRIDES.get_or_init(Mutex::default)
    }

    pub struct Guard(usize);

    impl Drop for Guard {
        fn drop(&mut self) {
            overrides().lock().unwrap().remove(&self.0);
        }
    }

    pub fn install(registry: &AgentPtyRegistry, lookups: Lookups) -> Guard {
        let key = std::ptr::from_ref(registry) as usize;
        assert!(overrides().lock().unwrap().insert(key, lookups).is_none());
        Guard(key)
    }

    pub(super) fn get(registry: &AgentPtyRegistry) -> Option<Lookups> {
        overrides()
            .lock()
            .unwrap()
            .get(&(std::ptr::from_ref(registry) as usize))
            .map(|lookups| Lookups {
                session_of: lookups.session_of,
                parent_of: lookups.parent_of,
                ended: lookups.ended,
            })
    }
}

/// How many walks [`place_settled`] runs before it answers
/// [`UnverifiedReason::Unsettled`]. Each walk after the first runs only when
/// judging the previous walk's reads again asked for a read that walk did
/// not make, which a walk taking the same path cannot do, so in practice one
/// walk answers.
const SETTLE_ATTEMPTS: usize = 4;

/// PRD #1790 (round-4 re-audit B): [`classify_with`] against `snapshot()`,
/// with an [`Origin::Person`] answer kept only when the walk's own reads,
/// judged again against a snapshot taken after the last of them (widened by
/// the first), still say [`Origin::Person`].
///
/// The snapshot is copied from the registry before the walk reads the
/// process table, so a pane leader forked before the copy and recorded
/// after it, then exited and reaped before the walk read its session, would
/// be in neither: not in the copy, and no longer the daemon's child when its
/// parent was read. The registry records a leader the moment its fork
/// returns, before anything can reap it, so a leader reaped before the walk's
/// reads was recorded before them too, and the snapshot after the walk has
/// it. A leader not recorded by then was not reaped while the walk read, so
/// the walk saw it as the daemon's child. Only a [`Origin::Person`] answer is
/// rechecked: the others already refuse.
///
/// PRD #1886: the recheck judges the reads the walk made, not a new walk.
/// Until then a later snapshot that named any pane the first did not sent
/// the walk round again, and four in a row answered `Unknown`
/// ([`UnverifiedReason::Unsettled`] for an attach caller), so a person's
/// client could be refused its client requests because unrelated panes kept
/// starting while a loaded host walked slowly. A pane started during the
/// walk changes the answer only when the walk read its pid, as a process or
/// as a session, which is exactly the leader the recheck exists to catch.
pub fn classify_settled(
    peer: Option<u32>,
    snapshot: impl FnMut() -> PaneProcesses,
    lookups: &Lookups,
) -> Origin {
    place_settled(peer, snapshot, lookups, Host::WALKABLE).origin()
}

/// PRD #1886: [`classify_settled`] answering a [`Placement`]. A recheck
/// that cannot be answered from the walk's reads after
/// [`SETTLE_ATTEMPTS`] walks is [`UnverifiedReason::Unsettled`] (fail
/// closed).
pub fn place_settled(
    peer: Option<u32>,
    mut snapshot: impl FnMut() -> PaneProcesses,
    lookups: &Lookups,
    host: Host,
) -> Placement {
    let mut panes = snapshot();
    for _ in 0..SETTLE_ATTEMPTS {
        let mut reads = Reads::default();
        let placement = place_reading(peer, &panes, lookups, host, &mut reads);
        let (Placement::Person, Some(peer)) = (placement, peer) else {
            return placement;
        };
        // Taken after every read the walk made.
        let after = snapshot().widened_by(&panes);
        let mut replay = Replay {
            reads: &reads,
            missed: false,
        };
        let judged = walk(peer, &after, host, &mut replay);
        if !replay.missed {
            return judged;
        }
        panes = after;
    }
    Placement::Unverified(UnverifiedReason::Unsettled)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use spec::spec;

    /// Scenario: A pane connects to the attach endpoint after its child starts but while publication is deliberately paused. Removing its caller identity must not classify it as a person; after publication the same connection remains refused, while an external client's connection is accepted.
    #[spec("journal/restore/165")]
    #[cfg(unix)]
    #[tokio::test]
    async fn journal_restore_165_an_unpublished_pane_is_not_a_person() {
        use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
        use crate::platform::ipc::{IpcListener, IpcStream};
        use std::sync::Arc;
        use std::time::Duration;

        let root = crate::test_temp::tempdir().unwrap();
        let endpoint = root.path().join("origin.sock");
        let listener = IpcListener::bind(&endpoint).unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let (reached, release) = registry.pause_next_publish_for_test();
        let spawning = {
            let registry = Arc::clone(&registry);
            let endpoint = endpoint.clone();
            let cwd = root.path().to_path_buf();
            std::thread::spawn(move || {
                registry.spawn_agent(SpawnOptions {
                    // This is the actual PTY child, with an independent bound
                    // even if the test fails before registry cleanup.
                    command: Some("python3 -c 'import os,socket; [os.environ.pop(k,None) for k in (\"DOT_AGENT_DECK_PANE_ID\",\"DOT_AGENT_DECK_AGENT_ID\",\"DOT_AGENT_DECK_PANE_CAPABILITY\")]; s=socket.socket(socket.AF_UNIX); s.settimeout(30); s.connect(os.environ[\"ORIGIN_PROBE_SOCKET\"]); s.recv(1)'"),
                    cwd: cwd.to_str(),
                    env: crate::test_isolation::pin_unreachable_endpoints(vec![(
                        "ORIGIN_PROBE_SOCKET".into(), endpoint.to_string_lossy().into_owned(),
                    )]),
                    ..SpawnOptions::default()
                })
            })
        };
        reached
            .recv_timeout(Duration::from_secs(30))
            .expect("the child forked and publication is paused");
        let pane = tokio::time::timeout(Duration::from_secs(15), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let before = of_stream(&pane, &registry);
        release.send(()).unwrap();
        spawning.join().unwrap().expect("publish the spawned pane");
        let after = of_stream(&pane, &registry);
        let external = IpcStream::connect(&endpoint).await.unwrap();
        let external_peer = listener.accept().await.unwrap();
        let person = of_stream(&external_peer, &registry);
        drop(external);
        registry.shutdown_all();
        assert_eq!(
            person,
            Origin::Person,
            "control: a connection outside this registry's pane is accepted"
        );
        assert_eq!(
            after,
            Origin::Pane,
            "control: the published pane's connection is refused"
        );
        assert!(
            !before.is_person(),
            "a running pane before registry publication must not pass the person-only guard; classified {before:?}"
        );
    }

    // A stand-in process table: pid → (parent, session).
    //
    //   1 init (session 1)
    //   ├── 100 person's terminal shell (session 100)
    //   │    └── 101 person's CLI (session 100)
    //   └── 500 deck daemon (session 500)
    //        └── 600 pane process, leads session 600
    //             └── 601 agent's shell (session 600)
    //                  ├── 602 CLI with its identity removed (session 600)
    //                  └── 603 CLI after `setsid` (session 603)
    //   700 reparented to init, still in session 600
    //   750 reparented to init, in session 740, whose leader is reaped
    //   800 left both (session 800, parent 1)
    //   900 parent unreadable
    fn table(pid: u32) -> Option<(u32, u32)> {
        Some(match pid {
            1 => (0, 1),
            100 => (1, 100),
            101 => (100, 100),
            500 => (1, 500),
            600 => (500, 600),
            601 => (600, 600),
            602 => (601, 600),
            603 => (601, 603),
            700 => (1, 600),
            750 => (1, 740),
            800 => (1, 800),
            _ => return None,
        })
    }

    const LOOKUPS: Lookups = Lookups {
        session_of: |pid| table(pid).map(|(_, sid)| sid),
        parent_of: |pid| table(pid).map(|(parent, _)| parent),
        ended: |_| false,
    };

    fn panes() -> PaneProcesses {
        PaneProcesses::running([600])
    }

    #[test]
    fn a_process_outside_every_pane_is_a_person() {
        assert_eq!(classify_with(Some(101), &panes(), &LOOKUPS), Origin::Person);
        assert_eq!(classify_with(Some(100), &panes(), &LOOKUPS), Origin::Person);
        // The daemon's own ancestry is not a pane.
        assert_eq!(classify_with(Some(500), &panes(), &LOOKUPS), Origin::Person);
        assert_eq!(classify_with(Some(800), &panes(), &LOOKUPS), Origin::Person);
    }

    /// PRD #2828: on Windows an exited process that somebody holds open keeps
    /// its number, and nothing says any more who started it. What it left
    /// behind is a person's, unless it was a pane's own process. An ancestor
    /// that is merely gone, and a caller that has itself exited, are neither.
    #[test]
    fn what_an_exited_ancestor_left_is_a_persons_unless_it_was_a_panes() {
        let table = |ended: fn(u32) -> bool| Lookups {
            session_of: |_| None,
            parent_of: |pid| (pid == 30).then_some(20),
            ended,
        };
        let held = table(|pid| pid == 20);
        let pane = |pid| PaneProcesses::running([pid]);
        assert_eq!(classify_with(Some(30), &pane(600), &held), Origin::Person);
        assert_eq!(classify_with(Some(30), &pane(20), &held), Origin::Pane);
        assert_eq!(classify_with(Some(20), &pane(600), &held), Origin::Unknown);
        let gone = table(|_| false);
        assert_eq!(classify_with(Some(30), &pane(600), &gone), Origin::Unknown);
    }

    #[test]
    fn a_process_in_a_pane_is_the_pane_whatever_its_environment() {
        // The pane's process itself, and descendants in its session.
        assert_eq!(classify_with(Some(600), &panes(), &LOOKUPS), Origin::Pane);
        assert_eq!(classify_with(Some(602), &panes(), &LOOKUPS), Origin::Pane);
        // A new session under the pane's process: its ancestry says so.
        assert_eq!(classify_with(Some(603), &panes(), &LOOKUPS), Origin::Pane);
        // Reparented to init, still in the pane's session.
        assert_eq!(classify_with(Some(700), &panes(), &LOOKUPS), Origin::Pane);
    }

    #[test]
    fn an_ended_pane_is_only_a_session() {
        let ended = PaneProcesses {
            ended: HashSet::from([600]),
            ..PaneProcesses::default()
        };
        // Members of the ended pane's session are still the pane.
        assert_eq!(classify_with(Some(602), &ended, &LOOKUPS), Origin::Pane);
        assert_eq!(classify_with(Some(700), &ended, &LOOKUPS), Origin::Pane);
        // So is a process descending from one of them.
        assert_eq!(classify_with(Some(603), &ended, &LOOKUPS), Origin::Pane);
        assert_eq!(classify_with(Some(101), &ended, &LOOKUPS), Origin::Person);
    }

    #[test]
    fn a_process_below_the_daemon_is_a_pane_whatever_the_records_say() {
        // No record names any pane: the daemon's ancestry alone decides.
        let daemon = PaneProcesses {
            daemon: Some(500),
            ..PaneProcesses::default()
        };
        // The pane process, its descendants, and one that left the pane's
        // session with `setsid` but not the daemon's tree.
        for pid in [600, 601, 602, 603] {
            assert_eq!(
                classify_with(Some(pid), &daemon, &LOOKUPS),
                Origin::Pane,
                "{pid}"
            );
        }
        // The daemon itself, its ancestry and everyone else outside it.
        for pid in [500, 1, 100, 101, 800] {
            assert_eq!(
                classify_with(Some(pid), &daemon, &LOOKUPS),
                Origin::Person,
                "{pid}"
            );
        }
        // Re-parented out of the daemon's tree, in a session whose leader is
        // still the daemon's child (running, or exited and not yet reaped):
        // the session says so, with no record naming the leader.
        assert_eq!(classify_with(Some(700), &daemon, &LOOKUPS), Origin::Pane);
        // Its leader reaped: only the records catch it.
        assert_eq!(classify_with(Some(750), &daemon, &LOOKUPS), Origin::Person);
        let recorded = PaneProcesses {
            daemon: Some(500),
            ended: HashSet::from([740]),
            ..panes()
        };
        assert_eq!(classify_with(Some(700), &recorded, &LOOKUPS), Origin::Pane);
        assert_eq!(classify_with(Some(750), &recorded, &LOOKUPS), Origin::Pane);
        // A person's session is led by no child of the daemon.
        assert_eq!(
            classify_with(Some(101), &recorded, &LOOKUPS),
            Origin::Person
        );
        // An unreadable ancestry stays unknown.
        assert_eq!(classify_with(Some(900), &daemon, &LOOKUPS), Origin::Unknown);
    }

    #[test]
    fn a_person_answer_stands_only_against_a_snapshot_that_held_after_the_walk() {
        // 750's session leader, 740, is recorded only after the first copy.
        let mut copies = vec![
            PaneProcesses::default(),
            PaneProcesses {
                ended: HashSet::from([740]),
                ..PaneProcesses::default()
            },
        ]
        .into_iter();
        let mut last = PaneProcesses::default();
        let origin = classify_settled(
            Some(750),
            || {
                if let Some(next) = copies.next() {
                    last = next;
                }
                last.clone()
            },
            &LOOKUPS,
        );
        assert_eq!(origin, Origin::Pane);
        // A registry that keeps the same panes: one walk, accepted.
        let mut taken = 0;
        let origin = classify_settled(
            Some(101),
            || {
                taken += 1;
                panes()
            },
            &LOOKUPS,
        );
        assert_eq!((origin, taken), (Origin::Person, 2));
        // Panes that only leave: one walk, accepted.
        let mut leaving = vec![PaneProcesses::running([600, 601]), panes()].into_iter();
        let origin = classify_settled(Some(101), || leaving.next().unwrap(), &LOOKUPS);
        assert_eq!(origin, Origin::Person);
        // PRD #1886: one that keeps adding panes the walk never read: a
        // person, judged once, not refused for the deck being busy.
        let mut n = 0;
        let origin = classify_settled(
            Some(101),
            || {
                n += 1;
                PaneProcesses::running([10_000 + n])
            },
            &LOOKUPS,
        );
        assert_eq!((origin, n), (Origin::Person, 2));
    }

    #[test]
    fn what_cannot_be_read_is_unknown_not_a_person() {
        assert_eq!(classify_with(None, &panes(), &LOOKUPS), Origin::Unknown);
        assert_eq!(
            classify_with(Some(900), &panes(), &LOOKUPS),
            Origin::Unknown
        );
        assert!(!Origin::Unknown.is_person());
        assert!(!Origin::Pane.is_person());
        assert!(Origin::Person.is_person());
    }

    #[test]
    fn with_no_panes_every_readable_process_is_a_person() {
        assert_eq!(
            classify_with(Some(602), &PaneProcesses::default(), &LOOKUPS),
            Origin::Person
        );
    }

    #[test]
    fn a_walk_that_never_ends_is_unknown() {
        let looping = Lookups {
            session_of: |_| None,
            parent_of: |pid| Some(pid + 1),
            ended: |_| false,
        };
        assert_eq!(
            classify_with(Some(10), &PaneProcesses::default(), &looping),
            Origin::Unknown
        );
    }

    #[test]
    fn this_test_process_is_a_person_to_a_daemon_with_no_panes() {
        let me = std::process::id();
        let origin = classify_with(Some(me), &PaneProcesses::default(), &PLATFORM);
        if crate::platform::proc::ANCESTRY_LOOKUP {
            assert_eq!(origin, Origin::Person);
        } else {
            assert_eq!(origin, Origin::Unknown);
        }
    }

    // PRD #1886 (design 2.2): every row of the "walk cannot finish" table,
    // against the fixture tree above. 910's parent, 911, has no entry.
    fn hidden_table(pid: u32) -> Option<(u32, u32)> {
        match pid {
            910 => Some((911, 910)),
            _ => table(pid),
        }
    }

    const HIDDEN: Lookups = Lookups {
        session_of: |pid| hidden_table(pid).map(|(_, sid)| sid),
        parent_of: |pid| hidden_table(pid).map(|(parent, _)| parent),
        ended: |_| false,
    };

    const HIDING: Host = Host {
        parent_lookups: true,
        hides_other_users: true,
    };

    #[test]
    fn place_with_names_every_row_of_the_design_table() {
        let panes = panes();
        // Reached the top: a person; in a pane: that pane's leader.
        assert_eq!(
            place_with(Some(101), &panes, &LOOKUPS, Host::WALKABLE),
            Placement::Person
        );
        assert_eq!(
            place_with(Some(602), &panes, &LOOKUPS, Host::WALKABLE),
            Placement::Pane { leader: Some(600) }
        );
        // No peer credentials.
        assert_eq!(
            place_with(None, &panes, &LOOKUPS, Host::WALKABLE),
            Placement::Unverified(UnverifiedReason::PeerCredentialsUnavailable)
        );
        // The peer's own entry is missing: it has gone, on either host.
        for host in [Host::WALKABLE, HIDING] {
            assert_eq!(
                place_with(Some(900), &panes, &HIDDEN, host),
                Placement::Unverified(UnverifiedReason::PeerGone),
                "{host:?}"
            );
        }
        // An ancestor's entry is missing: gone where nothing is hidden,
        // hidden where the host hides other users' processes.
        assert_eq!(
            place_with(Some(910), &panes, &HIDDEN, Host::WALKABLE),
            Placement::Unverified(UnverifiedReason::AncestorGone)
        );
        assert_eq!(
            place_with(Some(910), &panes, &HIDDEN, HIDING),
            Placement::Unsupported(UnsupportedReason::HiddenAncestor)
        );
        // A walk that never ends.
        let looping = Lookups {
            session_of: |_| None,
            parent_of: |pid| Some(pid + 1),
            ended: |_| false,
        };
        assert_eq!(
            place_with(Some(10), &panes, &looping, Host::WALKABLE),
            Placement::Unverified(UnverifiedReason::TooDeep)
        );
        // A platform with no parent lookups never walks.
        let blind = Host {
            parent_lookups: false,
            hides_other_users: false,
        };
        assert_eq!(
            place_with(Some(602), &panes, &LOOKUPS, blind),
            Placement::Unsupported(UnsupportedReason::NoParentLookups)
        );
        // Every row keeps the PRD #1790 answer the person-only verbs read.
        assert_eq!(
            Placement::Unverified(UnverifiedReason::PeerGone).origin(),
            Origin::Unknown
        );
        assert_eq!(
            Placement::Unsupported(UnsupportedReason::HiddenAncestor).origin(),
            Origin::Unknown
        );
    }

    /// PRD #1886: a person's client attaching while panes keep starting is
    /// a person, however many start; a pane started meanwhile whose session
    /// the walk read still makes the walk a pane's.
    #[test]
    fn place_settled_keeps_a_person_while_unrelated_panes_start() {
        let mut n = 0;
        let placement = place_settled(
            Some(101),
            || {
                n += 1;
                PaneProcesses::running([10_000 + n])
            },
            &LOOKUPS,
            Host::WALKABLE,
        );
        assert_eq!(placement, Placement::Person);
        // A busy deck whose new pane is the one the walk read: 750 is in
        // session 740, recorded only after the first copy, and both copies
        // add unrelated panes too.
        let mut copies = vec![
            PaneProcesses::running([10_001]),
            PaneProcesses {
                ended: HashSet::from([740]),
                ..PaneProcesses::running([10_002])
            },
        ]
        .into_iter();
        let placement = place_settled(
            Some(750),
            || copies.next().unwrap(),
            &LOOKUPS,
            Host::WALKABLE,
        );
        assert_eq!(placement, Placement::Pane { leader: Some(740) });
    }

    // PRD #1886: an ancestor that exits and is reaped while the walk climbs.
    // 120 (session 110) was started by 115, a launcher in session 110, under
    // 110, a terminal shell. In pane 600, 630 (session 600) runs 640, still
    // in the pane's session, and 645, which called `setsid`. Reading the
    // parent of 120, 640 or 645 makes its parent exit at once: from then on
    // that parent's entry is gone and its child is re-parented to init.
    thread_local! {
        static PARENT_GONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn racing_table(pid: u32) -> Option<(u32, u32)> {
        let gone = PARENT_GONE.with(std::cell::Cell::get);
        match pid {
            110 => Some((1, 110)),
            115 | 630 if gone => None,
            115 => Some((110, 110)),
            630 => Some((600, 600)),
            120 => Some((if gone { 1 } else { 115 }, 110)),
            640 => Some((if gone { 1 } else { 630 }, 600)),
            645 => Some((if gone { 1 } else { 630 }, 645)),
            _ => table(pid),
        }
    }

    const RACING: Lookups = Lookups {
        session_of: |pid| racing_table(pid).map(|(_, sid)| sid),
        parent_of: |pid| {
            let parent = racing_table(pid).map(|(parent, _)| parent);
            if matches!(pid, 120 | 640 | 645) {
                PARENT_GONE.with(|gone| gone.set(true));
            }
            parent
        },
        ended: |_| false,
    };

    /// `peer` placed while its parent exits mid-walk, and placed by a walk
    /// begun after that exit.
    fn racing_and_after(peer: u32, panes: &PaneProcesses) -> (Placement, Placement) {
        PARENT_GONE.with(|gone| gone.set(false));
        let racing = place_with(Some(peer), panes, &RACING, Host::WALKABLE);
        PARENT_GONE.with(|gone| gone.set(true));
        let after = place_with(Some(peer), panes, &RACING, Host::WALKABLE);
        (racing, after)
    }

    #[test]
    fn an_ancestor_reaped_during_the_walk_is_walked_past() {
        // A person's TUI whose launcher exits mid-walk: a person, not an
        // unverified caller refused its client requests.
        assert_eq!(
            racing_and_after(120, &panes()),
            (Placement::Person, Placement::Person)
        );
        // In a pane, the race buys nothing a walk begun after the exit does
        // not already give: a member still in the pane's session is the
        // pane's, and one that called `setsid` and lost its parent is the
        // double-fork residual the module docs name.
        let panes = panes();
        assert_eq!(
            racing_and_after(640, &panes),
            (
                Placement::Pane { leader: Some(600) },
                Placement::Pane { leader: Some(600) }
            )
        );
        let (racing, after) = racing_and_after(645, &panes);
        assert_eq!(racing, after);
        // An ancestor that stays missing is still gone (910's parent 911 has
        // no entry on any walk).
        assert_eq!(
            place_with(Some(910), &panes, &HIDDEN, Host::WALKABLE),
            Placement::Unverified(UnverifiedReason::AncestorGone)
        );
    }

    #[test]
    fn caller_class_follows_the_endpoint_and_the_pane_kind() {
        let mut panes = PaneProcesses::running([600]);
        panes.pane_ids.insert(600, "7".into());
        let pane = Placement::Pane { leader: Some(600) };
        // An agent pane: an agent on either endpoint, naming its pane.
        for endpoint in [EndpointClass::Client, EndpointClass::Agent] {
            assert_eq!(
                caller_class(endpoint, pane, &panes),
                CallerClass::AgentPane {
                    pane_id: Some("7".into())
                }
            );
        }
        // A person's shell pane: a client on the client endpoint only.
        let mut shells = panes.clone();
        shells.person_shells.insert(600);
        assert_eq!(
            caller_class(EndpointClass::Client, pane, &shells),
            CallerClass::Client
        );
        assert!(caller_class(EndpointClass::Agent, pane, &shells).is_agent());
        // A pane the registry has no record of yet is an agent's.
        assert!(
            caller_class(
                EndpointClass::Client,
                Placement::Pane { leader: None },
                &panes
            )
            .is_agent()
        );
        // A person, or a host the walk cannot work on: a client there.
        assert_eq!(
            caller_class(EndpointClass::Client, Placement::Person, &panes),
            CallerClass::Client
        );
        assert_eq!(
            caller_class(
                EndpointClass::Client,
                Placement::Unsupported(UnsupportedReason::HiddenAncestor),
                &panes
            ),
            CallerClass::Client
        );
        // A walk that could not finish: unverified on the client endpoint,
        // an agent on the agent endpoint, whatever the walk says.
        let unverified = Placement::Unverified(UnverifiedReason::AncestorGone);
        assert_eq!(
            caller_class(EndpointClass::Client, unverified, &panes),
            CallerClass::Unverified {
                why: UnverifiedReason::AncestorGone
            }
        );
        for placement in [Placement::Person, unverified] {
            assert!(caller_class(EndpointClass::Agent, placement, &panes).is_agent());
        }
    }

    const MOUNTINFO_PLAIN: &str = "\
22 1 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:12 - proc proc rw
25 1 0:23 / /sys rw,nosuid shared:7 - sysfs sysfs rw
";

    #[test]
    fn mountinfo_parser_reads_the_proc_mount_options() {
        assert!(!mountinfo_hides_other_users(MOUNTINFO_PLAIN));
        assert!(!mountinfo_hides_other_users(""));
        // hidepid in its numeric and named forms, and subset=pid, in either
        // the per-mount or the superblock options.
        for option in [
            "hidepid=1",
            "hidepid=2",
            "hidepid=invisible",
            "hidepid=noaccess",
            "subset=pid",
        ] {
            let superblock =
                format!("22 1 0:21 / /proc rw,nosuid shared:12 - proc proc rw,{option}\n");
            assert!(mountinfo_hides_other_users(&superblock), "{option}");
            let per_mount = format!("22 1 0:21 / /proc rw,{option} shared:12 - proc proc rw\n");
            assert!(mountinfo_hides_other_users(&per_mount), "{option}");
        }
        // hidepid=0 hides nothing; neither does a proc mounted elsewhere, nor
        // another filesystem at /proc's options.
        assert!(!mountinfo_hides_other_users(
            "22 1 0:21 / /proc rw - proc proc rw,hidepid=0\n"
        ));
        assert!(!mountinfo_hides_other_users(
            "40 30 0:50 / /run/container/proc rw - proc proc rw,hidepid=2\n"
        ));
        assert!(!mountinfo_hides_other_users(
            "22 1 0:21 / /sys rw - sysfs sysfs rw,hidepid=2\n"
        ));
        // The last mount at /proc is the one in effect.
        let remounted = format!("{MOUNTINFO_PLAIN}60 1 0:70 / /proc rw - proc proc rw,hidepid=2\n");
        assert!(mountinfo_hides_other_users(&remounted));
        let unmasked = format!("60 1 0:70 / /proc rw - proc proc rw,hidepid=2\n{MOUNTINFO_PLAIN}");
        assert!(!mountinfo_hides_other_users(&unmasked));
    }
}
