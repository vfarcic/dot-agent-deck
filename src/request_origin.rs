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
//! walk and keeps a [`Origin::Person`] answer only when the second copy adds
//! no pane: a leader is recorded before anything can reap it, so one reaped
//! before the walk read is in the second copy.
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

use std::collections::HashSet;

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
}

impl PaneProcesses {
    /// Running panes only: `pids` is [`Self::live`].
    pub fn running(pids: impl IntoIterator<Item = u32>) -> Self {
        Self {
            live: pids.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Whether every pid `later` names as a pane's, running or ended, this
    /// names too: a walk judged against `self` matched everything `later`
    /// would have, the daemon's descendants aside, which both match.
    fn covers(&self, later: &PaneProcesses) -> bool {
        later.daemon == self.daemon
            && later
                .live
                .iter()
                .chain(&later.ended)
                .all(|pid| self.live.contains(pid) || self.ended.contains(pid))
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
}

/// This platform's process table.
pub const PLATFORM: Lookups = Lookups {
    session_of: crate::platform::proc::session_of,
    parent_of: crate::platform::proc::parent_pid_of,
};

/// How many parents [`classify_with`] follows before answering
/// [`Origin::Unknown`].
const MAX_DEPTH: usize = crate::platform::proc::MAX_ANCESTRY_DEPTH;

/// Classify the sender `peer` (the pid the kernel reported for the socket,
/// `None` when it could not) against `panes`, the processes this daemon runs
/// in its panes.
pub fn classify_with(peer: Option<u32>, panes: &PaneProcesses, lookups: &Lookups) -> Origin {
    let Some(peer) = peer else {
        return Origin::Unknown;
    };
    let mut current = peer;
    for _ in 0..MAX_DEPTH {
        if panes.live.contains(&current) {
            return Origin::Pane;
        }
        // Every pane process is the daemon's child: a sender below the
        // daemon is in a pane, published or not, closing or not.
        if current != peer && panes.daemon == Some(current) {
            return Origin::Pane;
        }
        // A pane's process leads its session, so the session id is that
        // process's pid; a member that left the pane's process tree (its
        // parent exited) still carries it, as does a member that outlived
        // the pane's process.
        let session = (lookups.session_of)(current);
        if session.is_some_and(|sid| panes.is_pane_session(sid)) {
            return Origin::Pane;
        }
        // PRD #1790 (audit B1, round 4): a session led by the daemon's own
        // child is a pane's, recorded or not. The leader keeps the daemon as
        // its parent until the daemon reaps it, exited or not, which covers
        // the fork's return before the registry has its pid.
        if let (Some(daemon), Some(sid)) = (panes.daemon, session)
            && sid != current
            && sid != daemon
            && (lookups.parent_of)(sid) == Some(daemon)
        {
            return Origin::Pane;
        }
        if current <= 1 {
            return Origin::Person;
        }
        let Some(parent) = (lookups.parent_of)(current) else {
            return Origin::Unknown;
        };
        if parent == current {
            return Origin::Person;
        }
        current = parent;
    }
    Origin::Unknown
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
            })
    }
}

/// How many walks [`classify_settled`] runs before it answers
/// [`Origin::Unknown`]. It takes at most one snapshot more than this: the
/// first, then one after each walk that answers [`Origin::Person`].
const SETTLE_ATTEMPTS: usize = 4;

/// PRD #1790 (round-4 re-audit B): [`classify_with`] against `snapshot()`,
/// with an [`Origin::Person`] answer kept only when a snapshot taken after
/// the walk's process-table reads names no pid the one the walk was judged
/// against did not ([`PaneProcesses::covers`]); otherwise the walk runs
/// again against the later one, and after [`SETTLE_ATTEMPTS`] walks, each
/// followed by a snapshot that adds a pid (so up to `SETTLE_ATTEMPTS + 1`
/// snapshots in all), the answer is [`Origin::Unknown`]. That bounds the
/// work and fails closed; it does not promise an answer other than
/// [`Origin::Unknown`] while new panes keep starting.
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
pub fn classify_settled(
    peer: Option<u32>,
    mut snapshot: impl FnMut() -> PaneProcesses,
    lookups: &Lookups,
) -> Origin {
    let mut panes = snapshot();
    for _ in 0..SETTLE_ATTEMPTS {
        let origin = classify_with(peer, &panes, lookups);
        if !origin.is_person() {
            return origin;
        }
        let after = snapshot();
        if panes.covers(&after) {
            return origin;
        }
        panes = after;
    }
    Origin::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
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
        // One that keeps adding a pane: refused.
        let mut n = 0;
        let origin = classify_settled(
            Some(101),
            || {
                n += 1;
                PaneProcesses::running([10_000 + n])
            },
            &LOOKUPS,
        );
        assert_eq!(origin, Origin::Unknown);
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
}
