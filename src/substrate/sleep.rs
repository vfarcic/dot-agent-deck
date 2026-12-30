//! PRD #2662 M4: when an agent in Substrate may sleep — the daemon's pure
//! policy, with no link and no clock of its own, so each clause is tested on
//! its own.
//!
//! An agent may sleep ([`may_sleep`]) when it runs with a sleeper (an agent
//! in Substrate, or the e2e build's stand-in), sleep is on, its status is
//! `Idle` or `WaitingForInput`, it has been quiet for the delay, no client
//! shows its pane, nothing is waiting to reach it, and no command it started
//! is still running ([`Baseline`], [`check`]). Anything the daemon cannot
//! tell keeps it awake.
//!
//! **The process check.** At the generation's first idle the daemon asks
//! the host for its process table (`PROCS`) and records a [`Baseline`]: the
//! processes in the agent's own POSIX session that descend from the host
//! (the agent and the helpers it keeps, such as MCP servers), minus the host
//! itself. Sleeping is allowed later only while every live descendant of the
//! host is in that baseline. A command the agent starts runs in a session
//! of its own (Claude Code `setsid`s its Bash tool's children; PRD #386's
//! measurement in [`crate::platform::proc`]), so it is never baselined, and
//! keeps the agent awake for as long as it runs. A helper the agent starts in
//! its own session after its first idle keeps it awake too: when unsure,
//! stay awake.
//!
//! OpenCode 2.x keeps two processes outside its own session: a private
//! server, which the baseline takes with its session, and, from its first
//! shell command on, a daemon that runs its commands
//! ([`OPENCODE_PROCESS_DAEMON`]), which is not counted while what it runs is.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::agent_link::frame::{PeerProc, ProcInfo, ProcsReply};
use crate::opencode_version::opencode_name;
use crate::platform::proc::OPENCODE_PROCESS_DAEMON;
use crate::state::SessionStatus;

/// What [`may_sleep`] decides from, collected by the daemon for one pane.
#[derive(Debug, Clone)]
pub struct Inputs {
    /// The pane's status, as the daemon's state holds it; `None` for a pane
    /// with no session yet.
    pub status: Option<SessionStatus>,
    /// How long ago anything last happened in the pane.
    pub quiet_for: Duration,
    /// The delay before an idle agent sleeps; `None` when sleep is off.
    pub sleep_after: Option<Duration>,
    /// Whether any client shows the pane (or may: an older client that does
    /// not say counts as showing it).
    pub shown: bool,
    /// Inbox mail queued for the pane.
    pub queued_mail: bool,
    /// A typed delivery still open for the pane.
    pub typed_delivery: bool,
    /// Keystrokes the host has not yet written to the agent.
    pub input_outstanding: bool,
    /// A `dot-agent-deck` command from the agent still in flight.
    pub open_connections: bool,
    /// PRD #2662 M5b: its project is being checked out.
    pub checking_out: bool,
}

/// Why an agent stays awake, for logs and tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Awake {
    /// Sleep is off (`sleep_after = "off"`).
    Off,
    /// Its status is not one that may sleep.
    Status(Option<SessionStatus>),
    /// It has not been quiet for the delay yet.
    NotQuiet,
    /// A client shows its pane.
    Shown,
    /// Mail is queued for it.
    QueuedMail,
    /// A typed delivery is open for it.
    TypedDelivery,
    /// The host has not written all its keystrokes yet.
    InputOutstanding,
    /// A command from the agent is in flight.
    OpenConnection,
    /// Its project is being checked out.
    CheckingOut,
    /// A process outside its baseline is alive under the host.
    Processes(Vec<ProcInfo>),
    /// The daemon cannot tell (no answer, a host that cannot say, no agent group).
    Unknown(&'static str),
}

/// Review A5-1: the most processes a table the daemon weighs may list. A
/// host's table is the host's word, and the agent's own sandbox runs far
/// fewer; a longer one is not read, and the agent stays awake.
pub const MAX_PROCS: usize = 4096;

/// Review A5-1: the longest command name a weighed table may carry (the
/// kernel's own is at most 15 bytes).
pub const MAX_COMM_BYTES: usize = 64;

/// Review A5-1: the longest process state a weighed table may carry (the
/// kernel's is one letter).
const MAX_STATE_BYTES: usize = 8;

/// Review A5-2: the most processes one waiter's connection may vouch for:
/// the waiter and the wrappers between it and the agent (Claude Code's is
/// two: `sh -c` and `dot-agent-deck inbox wait`).
pub const MAX_WAITER_CHAIN: usize = 4;

/// PRD #2662 M4: the deck's own inbox waiter on one of the link's open
/// connections, as the host attested who opened it and the daemon admitted
/// it ([`crate::agent_link::remote_pty::RemoteLaunch::deck_waiters`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeckWaiter {
    /// The agent's own process, which the chain ends under.
    pub root: u32,
    /// The opener and each ancestor below `root`, nearest first, each one's
    /// parent the next (the last one's `root`).
    pub procs: Vec<WaiterProc>,
}

/// One process of a [`DeckWaiter`], as the host attested it at the accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaiterProc {
    pub pid: u32,
    pub ppid: u32,
    /// Review A5-2: when it started ([`ProcInfo::start_ticks`]), so a later
    /// process given the same pid is not it.
    pub start_ticks: u64,
}

impl DeckWaiter {
    /// A waiter from the host's word on who opened its connection: the
    /// opener and its ancestors below `root`. `None` when the word ties it
    /// to no agent, the chain does not reach `root`, breaks (a parent that
    /// is not the next entry), is longer than [`MAX_WAITER_CHAIN`], or
    /// (review A5-2) does not say when each process started, as an older
    /// host does not: then nothing is vouched for, and the connection
    /// counts as a command.
    pub fn from_chain(root: Option<u32>, chain: &[PeerProc]) -> Option<Self> {
        let root = root?;
        let at = chain
            .iter()
            .take(MAX_WAITER_CHAIN + 1)
            .position(|p| p.pid == root)?;
        if at == 0 || at > MAX_WAITER_CHAIN {
            return None;
        }
        let continuous = chain[..at]
            .iter()
            .zip(chain[1..=at].iter())
            .all(|(below, up)| below.ppid == up.pid);
        if !continuous {
            return None;
        }
        let procs = chain[..at]
            .iter()
            .map(|p| {
                Some(WaiterProc {
                    pid: p.pid,
                    ppid: p.ppid,
                    start_ticks: p.start_ticks?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { root, procs })
    }

    /// The pids this waiter vouches for.
    #[cfg(test)]
    pub fn pids(&self) -> impl Iterator<Item = u32> + '_ {
        self.procs.iter().map(|p| p.pid)
    }
}

/// Review A5-1: whether `reply` is a table the daemon weighs: at most
/// [`MAX_PROCS`] processes, each pid once, names and states of a size a
/// real table has, and (review R7-1) at most [`MAX_PROCS`] deck pids, which
/// on a real host are a subset of the table. Anything else is the host's
/// word the daemon does not read, and the agent stays awake.
fn well_formed(reply: &ProcsReply) -> bool {
    if reply.procs.len() > MAX_PROCS
        || reply
            .deck_pids
            .as_deref()
            .is_some_and(|d| d.len() > MAX_PROCS)
    {
        return false;
    }
    let mut seen = HashSet::with_capacity(reply.procs.len());
    reply.procs.iter().all(|p| {
        p.comm.len() <= MAX_COMM_BYTES && p.state.len() <= MAX_STATE_BYTES && seen.insert(p.pid)
    })
}

/// Whether the statuses alone let an agent sleep: `Idle`, and
/// `WaitingForInput` (a prompt waiting for a person costs nothing asleep).
/// `Waiting` has a command from its turn still running; `Blocked` may clear
/// on a provider's timer; `Error` should be seen live.
pub fn status_may_sleep(status: Option<&SessionStatus>) -> bool {
    matches!(
        status,
        Some(SessionStatus::Idle | SessionStatus::WaitingForInput)
    )
}

/// Whether the agent may sleep now, by everything but its processes, which
/// [`check`] decides once this passes (it costs a link round trip).
pub fn may_sleep(inputs: &Inputs) -> Result<(), Awake> {
    let Some(after) = inputs.sleep_after else {
        return Err(Awake::Off);
    };
    if !status_may_sleep(inputs.status.as_ref()) {
        return Err(Awake::Status(inputs.status.clone()));
    }
    if inputs.quiet_for < after {
        return Err(Awake::NotQuiet);
    }
    if inputs.shown {
        return Err(Awake::Shown);
    }
    if inputs.queued_mail {
        return Err(Awake::QueuedMail);
    }
    if inputs.typed_delivery {
        return Err(Awake::TypedDelivery);
    }
    if inputs.input_outstanding {
        return Err(Awake::InputOutstanding);
    }
    if inputs.open_connections {
        return Err(Awake::OpenConnection);
    }
    if inputs.checking_out {
        return Err(Awake::CheckingOut);
    }
    Ok(())
}

/// The processes that were the agent itself at its first idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    host_pid: u32,
    members: HashSet<(u32, u64)>,
}

/// Every process in `reply` that descends from `host_pid` (not the host),
/// in the table's order. Review A5-1: one walk down from the host over a
/// children index, each process visited once, so a deep or cyclic table
/// costs time in its length, not its square.
fn descendants(reply: &ProcsReply, host_pid: u32) -> Vec<&ProcInfo> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::with_capacity(reply.procs.len());
    for p in &reply.procs {
        if p.pid != p.ppid {
            children.entry(p.ppid).or_default().push(p.pid);
        }
    }
    let mut under: HashSet<u32> = HashSet::new();
    let mut next = vec![host_pid];
    while let Some(at) = next.pop() {
        for &child in children.get(&at).map(Vec::as_slice).unwrap_or_default() {
            if child != host_pid && under.insert(child) {
                next.push(child);
            }
        }
    }
    reply
        .procs
        .iter()
        .filter(|p| under.contains(&p.pid))
        .collect()
}

/// The baseline a generation's first idle records, or `None` when the
/// answer cannot give one: no `host_pid`, no agent running
/// (no `agent_pgid`), or the agent's group leader missing from the table.
pub fn baseline(reply: &ProcsReply) -> Option<Baseline> {
    if !well_formed(reply) {
        return None;
    }
    let host_pid = reply.host_pid?;
    let pgid = reply.agent_pgid?;
    let leader = reply
        .procs
        .iter()
        .find(|p| i64::from(p.pid) == i64::from(pgid))?;
    let below = descendants(reply, host_pid);
    let opencode = || below.iter().filter(|p| opencode_name(&p.comm));
    let clients: HashSet<u32> = opencode()
        .filter(|p| p.sid == leader.sid)
        .map(|p| p.pid)
        .collect();
    // OpenCode's private server: its child, leading a session of its own.
    let mut sids: HashSet<i32> = opencode()
        .filter(|p| clients.contains(&p.ppid) && i64::from(p.pid) == i64::from(p.sid))
        .map(|p| p.sid)
        .collect();
    sids.insert(leader.sid);
    let members = below
        .iter()
        .filter(|p| sids.contains(&p.sid))
        .map(|p| (p.pid, p.start_ticks))
        .collect();
    Some(Baseline { host_pid, members })
}

/// The live descendants of the host in `reply` that are not in `baseline`:
/// what keeps the agent awake. A zombie is not live. The processes
/// `deck_waiters` vouch for do not count: the deck's own inbox waiter for the
/// pane and the processes between it and the agent, which wait for the
/// agent's mail rather than do its work. Nor does the daemon OpenCode runs its
/// commands under, which stays once it ran one; the commands do.
fn blocking(baseline: &Baseline, reply: &ProcsReply, deck_waiters: &[DeckWaiter]) -> Vec<ProcInfo> {
    let exempt = vouched_for(reply, deck_waiters);
    let own: HashSet<u32> = baseline.members.iter().map(|(pid, _)| *pid).collect();
    descendants(reply, baseline.host_pid)
        .into_iter()
        .filter(|p| p.state != "Z")
        .filter(|p| !baseline.members.contains(&(p.pid, p.start_ticks)))
        .filter(|p| !exempt.contains(&p.pid))
        .filter(|p| p.comm != OPENCODE_PROCESS_DAEMON || !own.contains(&p.ppid))
        .cloned()
        .collect()
}

/// Review A5-2: the pids `deck_waiters` vouch for that this table bears
/// out. A waiter counts only when it ends under the running agent's own
/// process (the group leader `reply` names), is no longer than
/// [`MAX_WAITER_CHAIN`], and every process it names is in the table with
/// the parent and the start it was attested with, so a later process given
/// one of its pids is not it. Of a waiter that counts:
///
/// - the opener is not counted only while the host attests that it runs
///   the deck's own binary ([`ProcsReply::deck_pids`]), so one that `exec`s
///   something else in place is counted again, and so is every waiter when
///   the host cannot say (no `/proc`);
/// - an ancestor (a hook's `sh -c` wrapper) is not counted only while every
///   live process under it is one of those not counted, so a wrapper that
///   also runs other work, or whose waiter has a child of its own, is.
///
/// A waiter the table does not bear out vouches for nothing.
fn vouched_for(reply: &ProcsReply, deck_waiters: &[DeckWaiter]) -> HashSet<u32> {
    let mut exempt = HashSet::new();
    let Some(leader) = reply.agent_pgid.and_then(|g| u32::try_from(g).ok()) else {
        return exempt;
    };
    let Some(deck) = reply.deck_pids.as_deref() else {
        return exempt;
    };
    let by_pid: HashMap<u32, &ProcInfo> = reply.procs.iter().map(|p| (p.pid, p)).collect();
    let borne_out: Vec<&DeckWaiter> = deck_waiters
        .iter()
        .filter(|w| w.root == leader && !w.procs.is_empty() && w.procs.len() <= MAX_WAITER_CHAIN)
        .filter(|w| {
            let continuous = w
                .procs
                .iter()
                .zip(w.procs.iter().skip(1).map(|p| p.pid).chain([w.root]))
                .all(|(p, up)| p.ppid == up);
            continuous
                && w.procs.iter().all(|p| {
                    by_pid
                        .get(&p.pid)
                        .is_some_and(|now| now.ppid == p.ppid && now.start_ticks == p.start_ticks)
                })
        })
        .filter(|w| deck.contains(&w.procs[0].pid))
        .collect();
    exempt.extend(borne_out.iter().map(|w| w.procs[0].pid));
    // An ancestor's chain below it is decided before it, nearest first; a
    // wrapper shared by two waiters may need the other's chain decided
    // first, so the passes repeat, at most once per chain position.
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in reply.procs.iter().filter(|p| p.pid != p.ppid) {
        children.entry(p.ppid).or_default().push(p.pid);
    }
    let live_under_exempt = |pid: u32, exempt: &HashSet<u32>| {
        let mut seen = HashSet::new();
        let mut next = vec![pid];
        while let Some(at) = next.pop() {
            for &child in children.get(&at).map(Vec::as_slice).unwrap_or_default() {
                if child == pid || !seen.insert(child) {
                    continue;
                }
                let live = by_pid.get(&child).is_some_and(|p| p.state != "Z");
                if live && !exempt.contains(&child) {
                    return false;
                }
                next.push(child);
            }
        }
        true
    };
    for _ in 0..MAX_WAITER_CHAIN {
        let mut changed = false;
        for w in &borne_out {
            for p in &w.procs[1..] {
                if exempt.contains(&p.pid) {
                    continue;
                }
                if !live_under_exempt(p.pid, &exempt) {
                    break;
                }
                exempt.insert(p.pid);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    exempt
}

/// The process check: `reply` (or no answer) against `baseline`, not
/// counting the deck's own inbox waiter for the pane (`deck_waiters`: what the
/// host attested for each admitted waiter's connection,
/// [`crate::agent_link::remote_pty::RemoteLaunch::deck_waiters`], as far as
/// this table bears it out). Claude Code runs its waiter as a hook command
/// after every turn, so without this every idle Claude would hold a process
/// the baseline does not know.
pub fn check(
    baseline: Option<&Baseline>,
    reply: Option<&ProcsReply>,
    deck_waiters: &[DeckWaiter],
) -> Result<(), Awake> {
    let Some(reply) = reply else {
        return Err(Awake::Unknown("the agent host did not answer"));
    };
    if !well_formed(reply) {
        return Err(Awake::Unknown(
            "the agent host's process table is not one the deck reads",
        ));
    }
    let Some(baseline) = baseline else {
        return Err(Awake::Unknown("no baseline of the agent's processes"));
    };
    match reply.host_pid {
        None => return Err(Awake::Unknown("the agent host does not say its pid")),
        Some(pid) if pid != baseline.host_pid => {
            return Err(Awake::Unknown("the agent host is not the one baselined"));
        }
        Some(_) => {}
    }
    if reply.agent_pgid.is_none() {
        return Err(Awake::Unknown("no agent is running"));
    }
    let blocking = blocking(baseline, reply, deck_waiters);
    if blocking.is_empty() {
        Ok(())
    } else {
        Err(Awake::Processes(blocking))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn quiet_inputs() -> Inputs {
        Inputs {
            status: Some(SessionStatus::Idle),
            quiet_for: Duration::from_secs(600),
            sleep_after: Some(Duration::from_secs(300)),
            shown: false,
            queued_mail: false,
            typed_delivery: false,
            input_outstanding: false,
            open_connections: false,
            checking_out: false,
        }
    }

    fn proc(pid: u32, ppid: u32, pgid: i32, sid: i32, state: &str, comm: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid,
            pgid,
            sid,
            state: state.into(),
            comm: comm.into(),
            start_ticks: u64::from(pid) * 10,
            cpu_ticks: 0,
        }
    }

    /// A host (pid 1, its own session 1), its agent (10, the leader of
    /// session and group 10) and the agent's MCP server (11, session 10).
    /// Pid 500 is an unrelated process on the machine.
    fn table(extra: Vec<ProcInfo>) -> ProcsReply {
        let mut procs = vec![
            proc(1, 0, 1, 1, "S", "dot-agent-deck"),
            proc(10, 1, 10, 10, "S", "claude"),
            proc(11, 10, 10, 10, "S", "mcp-server"),
            proc(500, 0, 500, 500, "S", "systemd-thing"),
        ];
        procs.extend(extra);
        ProcsReply {
            req: 1,
            procs,
            agent_pgid: Some(10),
            host_pid: Some(1),
            deck_pids: Some(vec![]),
            usage: None,
        }
    }

    /// `reply` with the host attesting that `pids` run the deck's binary.
    fn attested(mut reply: ProcsReply, pids: &[u32]) -> ProcsReply {
        reply.deck_pids = Some(pids.to_vec());
        reply
    }

    /// The host's word on a connection's opener and its ancestors, each
    /// started when [`proc`] says.
    fn chain(pids: &[(u32, u32)]) -> Vec<PeerProc> {
        pids.iter()
            .map(|&(pid, ppid)| PeerProc {
                pid,
                ppid,
                exe: None,
                start_ticks: Some(u64::from(pid) * 10),
                opencode_server: false,
            })
            .collect()
    }

    /// A waiter naming `procs` under `root`, each started when [`proc`]
    /// says, whatever a chain would allow.
    fn naming(root: u32, procs: &[(u32, u32)]) -> DeckWaiter {
        DeckWaiter {
            root,
            procs: procs
                .iter()
                .map(|&(pid, ppid)| WaiterProc {
                    pid,
                    ppid,
                    start_ticks: u64::from(pid) * 10,
                })
                .collect(),
        }
    }

    /// Scenario: The daemon weighs an idle agent in Substrate that nobody is looking at and that has been quiet past the delay, and lets it sleep. Changing any one thing — sleep switched off, a busy, blocked or errored status, too little quiet time, a client showing the pane, queued mail, an open typed delivery, unsent keystrokes or a command in flight — keeps it awake and names why.
    #[spec("substrate/sleep/001")]
    #[test]
    fn sleep_001_each_clause_alone_keeps_the_agent_awake() {
        assert_eq!(may_sleep(&quiet_inputs()), Ok(()));
        let waiting = Inputs {
            status: Some(SessionStatus::WaitingForInput),
            ..quiet_inputs()
        };
        assert_eq!(may_sleep(&waiting), Ok(()), "a prompt may sleep (D6)");

        let cases: Vec<(Inputs, Awake)> = vec![
            (
                Inputs {
                    sleep_after: None,
                    ..quiet_inputs()
                },
                Awake::Off,
            ),
            (
                Inputs {
                    quiet_for: Duration::from_secs(299),
                    ..quiet_inputs()
                },
                Awake::NotQuiet,
            ),
            (
                Inputs {
                    shown: true,
                    ..quiet_inputs()
                },
                Awake::Shown,
            ),
            (
                Inputs {
                    queued_mail: true,
                    ..quiet_inputs()
                },
                Awake::QueuedMail,
            ),
            (
                Inputs {
                    typed_delivery: true,
                    ..quiet_inputs()
                },
                Awake::TypedDelivery,
            ),
            (
                Inputs {
                    input_outstanding: true,
                    ..quiet_inputs()
                },
                Awake::InputOutstanding,
            ),
            (
                Inputs {
                    open_connections: true,
                    ..quiet_inputs()
                },
                Awake::OpenConnection,
            ),
            (
                Inputs {
                    checking_out: true,
                    ..quiet_inputs()
                },
                Awake::CheckingOut,
            ),
        ];
        for (inputs, why) in cases {
            assert_eq!(may_sleep(&inputs), Err(why.clone()), "{inputs:?}");
        }
        for status in [
            None,
            Some(SessionStatus::Thinking),
            Some(SessionStatus::Working),
            Some(SessionStatus::Compacting),
            Some(SessionStatus::Waiting),
            Some(SessionStatus::Blocked),
            Some(SessionStatus::Error),
            Some(SessionStatus::Unknown),
        ] {
            let inputs = Inputs {
                status: status.clone(),
                ..quiet_inputs()
            };
            assert_eq!(
                may_sleep(&inputs),
                Err(Awake::Status(status.clone())),
                "{status:?} stays awake"
            );
        }
    }

    /// Scenario: The daemon records which processes were the agent itself at its first idle and later checks the host's process table against that record. Only the agent's own session is recorded, so a command it started in a session of its own, a new process in its own session, or an orphan left under the host each keep it awake, while a zombie or an unrelated process on the machine does not; a missing host pid, agent group or answer keeps it awake too.
    #[spec("substrate/sleep/002")]
    #[test]
    fn sleep_002_the_process_check_baselines_the_agents_session_only() {
        // A setsid'd command already running at the first idle (the first
        // turn left a dev server going) is not baselined.
        let first_idle = table(vec![proc(20, 10, 20, 20, "S", "npm")]);
        let base = baseline(&first_idle).expect("a baseline");
        assert_eq!(
            base.members.len(),
            2,
            "the agent and its MCP server: {base:?}"
        );
        assert_eq!(
            check(Some(&base), Some(&table(vec![])), &[]),
            Ok(()),
            "nothing beyond the agent itself"
        );
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&first_idle), &[]) else {
            panic!("the setsid'd command blocks");
        };
        assert_eq!(
            found.iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![20],
            "only the command, never the unrelated pid 500"
        );

        // A new process in the agent's own session after the baseline.
        let later = table(vec![proc(30, 10, 10, 10, "S", "sleep")]);
        assert!(matches!(
            check(Some(&base), Some(&later), &[]),
            Err(Awake::Processes(_))
        ));
        // An orphan that reparented to the host.
        let orphan = table(vec![proc(40, 1, 40, 40, "S", "server")]);
        assert!(matches!(
            check(Some(&base), Some(&orphan), &[]),
            Err(Awake::Processes(_))
        ));
        // A zombie does not.
        let zombie = table(vec![proc(50, 10, 50, 50, "Z", "done")]);
        assert_eq!(check(Some(&base), Some(&zombie), &[]), Ok(()));
        // A pid the baseline holds, reused by another process (another start
        // time), is not the baselined one.
        let mut reused = table(vec![]);
        reused.procs[2].start_ticks += 1;
        assert!(matches!(
            check(Some(&base), Some(&reused), &[]),
            Err(Awake::Processes(_))
        ));

        // Anything unknown keeps it awake.
        assert!(matches!(
            check(Some(&base), None, &[]),
            Err(Awake::Unknown(_))
        ));
        assert!(matches!(
            check(None, Some(&later), &[]),
            Err(Awake::Unknown(_))
        ));
        let mut no_pid = table(vec![]);
        no_pid.host_pid = None;
        assert!(
            baseline(&no_pid).is_none(),
            "a host that gives no pid gives no baseline"
        );
        assert!(matches!(
            check(Some(&base), Some(&no_pid), &[]),
            Err(Awake::Unknown(_))
        ));
        let mut no_group = table(vec![]);
        no_group.agent_pgid = None;
        assert!(baseline(&no_group).is_none());
        assert!(matches!(
            check(Some(&base), Some(&no_group), &[]),
            Err(Awake::Unknown(_))
        ));
        let mut no_leader = table(vec![]);
        no_leader.procs.retain(|p| p.pid != 10);
        assert!(
            baseline(&no_leader).is_none(),
            "the agent's leader is missing from the table"
        );
    }

    /// Scenario: The daemon checks an idle Claude agent whose native inbox waiter (a hook command, here under a `sh -c` wrapper) is running beside a command the agent started, with the waiter and its wrapper named as the deck's own. The waiter and its wrapper do not keep the agent awake, and once the command has ended it may sleep; the command, even one sharing the wrapper as its parent, still keeps it awake.
    #[spec("substrate/sleep/016")]
    #[test]
    fn sleep_016_the_decks_own_waiter_is_not_counted_but_a_command_is() {
        let base = baseline(&table(vec![])).expect("a baseline");
        // Claude's Stop hook: `sh -c '… inbox wait --agent claude-code'`,
        // started after the baseline, in the agent's own session.
        let wrapper = proc(60, 10, 10, 10, "S", "sh");
        let waiter = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let idle = attested(table(vec![wrapper.clone(), waiter.clone()]), &[61]);
        let named = [
            DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 10), (10, 1)]))
                .expect("the waiter ends under the agent"),
        ];
        assert!(
            matches!(
                check(Some(&base), Some(&idle), &[]),
                Err(Awake::Processes(_))
            ),
            "unnamed, the waiter keeps it awake"
        );
        assert_eq!(check(Some(&base), Some(&idle), &named), Ok(()));
        // A command beside it, in its own session.
        let command = proc(70, 10, 70, 70, "S", "npm");
        let busy = attested(table(vec![wrapper.clone(), waiter.clone(), command]), &[61]);
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&busy), &named) else {
            panic!("the command keeps it awake");
        };
        assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![70]);
        // A command the wrapper itself started is not the waiter, and
        // (review A5-2) a wrapper running other work is not passive.
        let sibling = proc(62, 60, 62, 62, "S", "server");
        let shared = attested(table(vec![wrapper, waiter, sibling]), &[61]);
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&shared), &named) else {
            panic!("the wrapper's other child keeps it awake");
        };
        assert_eq!(
            found.iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![60, 62]
        );
        // Naming does not stand in for an answer.
        assert!(matches!(
            check(Some(&base), None, &named),
            Err(Awake::Unknown(_))
        ));
    }

    /// Scenario: The daemon is handed process tables it should not trust: one too long, one listing a pid twice, one with an over-long name, one naming more of the deck's own processes than a table holds, and a deep chain and a cycle of parents. It keeps the agent awake for each malformed one, walks the deep and cyclic ones once rather than once per process, and still finds the command at the bottom of the deep one.
    #[spec("substrate/sleep/019")]
    #[test]
    fn sleep_019_a_table_the_deck_does_not_read_keeps_the_agent_awake() {
        let base = baseline(&table(vec![])).expect("a baseline");
        let unknown = |reply: &ProcsReply| {
            matches!(check(Some(&base), Some(reply), &[]), Err(Awake::Unknown(_)))
                && baseline(reply).is_none()
        };
        let long = table(
            (0..MAX_PROCS as u32)
                .map(|i| proc(1000 + i, 1, 1, 1, "S", "x"))
                .collect(),
        );
        assert!(unknown(&long), "longer than the deck reads");
        let twice = table(vec![proc(11, 10, 10, 10, "S", "again")]);
        assert!(unknown(&twice), "a pid listed twice");
        let named = table(vec![proc(
            30,
            10,
            30,
            30,
            "S",
            &"n".repeat(MAX_COMM_BYTES + 1),
        )]);
        assert!(unknown(&named), "a name no kernel gives");
        // Review R7-1: the deck's own pids are a subset of the table, so a
        // list of them longer than the deck reads is malformed too.
        let mut many_deck = table(vec![]);
        many_deck.deck_pids = Some((0..=MAX_PROCS as u32).collect());
        assert!(unknown(&many_deck), "more deck pids than the deck reads");

        // A chain 3000 deep under the agent: one walk, and the command at
        // its bottom still keeps the agent awake.
        let mut deep: Vec<ProcInfo> = (0..3000u32)
            .map(|i| {
                proc(
                    2000 + i,
                    if i == 0 { 10 } else { 1999 + i },
                    2000,
                    2000,
                    "S",
                    "d",
                )
            })
            .collect();
        deep.push(proc(9000, 4999, 9000, 9000, "S", "server"));
        let started = std::time::Instant::now();
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&table(deep)), &[]) else {
            panic!("the deep chain's processes keep it awake");
        };
        assert!(found.iter().any(|p| p.pid == 9000));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "walked once: {:?}",
            started.elapsed()
        );
        // A cycle of parents that never reaches the host is not under it.
        let cycle = table(vec![
            proc(80, 81, 80, 80, "S", "a"),
            proc(81, 80, 80, 80, "S", "b"),
        ]);
        assert_eq!(check(Some(&base), Some(&cycle), &[]), Ok(()));
    }

    /// Scenario: The daemon weighs an idle agent whose admitted inbox waiter the host vouched for, against process tables that do and do not bear that word out. The waiter is not counted only while the table shows each process it names with the parent it was named with, under the running agent; a chain too long, broken, tied to another process, or contradicted by the table vouches for nothing, and the waiter keeps the agent awake.
    #[spec("substrate/sleep/020")]
    #[test]
    fn sleep_020_a_waiter_vouches_only_for_what_the_table_bears_out() {
        let base = baseline(&table(vec![])).expect("a baseline");
        let wrapper = proc(60, 10, 10, 10, "S", "sh");
        let waiter = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let idle = attested(table(vec![wrapper.clone(), waiter.clone()]), &[61]);
        let good = DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 10), (10, 1)]))
            .expect("a waiter under the agent");
        assert_eq!(good.pids().collect::<Vec<_>>(), vec![61, 60]);
        assert_eq!(
            check(Some(&base), Some(&idle), std::slice::from_ref(&good)),
            Ok(())
        );

        // What the host's word may not claim.
        assert_eq!(
            DeckWaiter::from_chain(None, &chain(&[(61, 60), (60, 10)])),
            None,
            "no agent"
        );
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 1)])),
            None,
            "not under the agent"
        );
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &chain(&[(61, 59), (60, 10), (10, 1)])),
            None,
            "a broken chain"
        );
        let long: Vec<(u32, u32)> = (0..=MAX_WAITER_CHAIN as u32)
            .map(|i| (100 + i, 101 + i))
            .chain([(100 + MAX_WAITER_CHAIN as u32 + 1, 10), (10, 1)])
            .collect();
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &chain(&long)),
            None,
            "too long"
        );

        // A waiter the table contradicts vouches for nothing.
        let awake = |named: DeckWaiter, reply: &ProcsReply| {
            matches!(
                check(Some(&base), Some(reply), &[named]),
                Err(Awake::Processes(_))
            )
        };
        let other_agent = naming(11, &[(61, 60), (60, 11)]);
        assert!(
            awake(other_agent, &idle),
            "tied to a process that is not the agent"
        );
        let reparented = attested(
            table(vec![proc(60, 1, 60, 60, "S", "sh"), waiter.clone()]),
            &[61],
        );
        assert!(
            awake(good.clone(), &reparented),
            "a parent the table does not show"
        );
        let forged = naming(10, &[(61, 60), (60, 10), (62, 61), (63, 62), (64, 63)]);
        assert!(awake(forged, &idle), "longer than a waiter's chain");
        let mut no_agent = idle.clone();
        no_agent.agent_pgid = Some(-1);
        assert!(matches!(
            check(Some(&base), Some(&no_agent), &[good]),
            Err(Awake::Processes(_) | Awake::Unknown(_))
        ));
    }
    /// The pids of `reply`'s processes that keep the agent awake, with
    /// `named` not counted, or `Ok` when none does.
    fn blocking_pids(reply: &ProcsReply, named: &[DeckWaiter]) -> Result<Vec<u32>, Awake> {
        let base = baseline(&table(vec![])).expect("a baseline");
        match check(Some(&base), Some(reply), named) {
            Ok(()) => Ok(Vec::new()),
            Err(Awake::Processes(found)) => Ok(found.iter().map(|p| p.pid).collect()),
            Err(other) => Err(other),
        }
    }

    /// Scenario: The daemon weighs an idle agent whose admitted inbox waiter (`sh -c` wrapper 60, waiter 61) the host named with when each process started. The waiter is not counted only while the table shows the same processes, started when they were named; a host that does not say when they started names no waiter, and a process now holding the waiter's or the wrapper's pid but started later keeps the agent awake, with the rest of that waiter.
    #[spec("substrate/sleep/025")]
    #[test]
    fn sleep_025_a_waiter_is_bound_to_when_its_processes_started() {
        let wrapper = proc(60, 10, 10, 10, "S", "sh");
        let opener = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let named = [
            DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 10), (10, 1)]))
                .expect("a waiter under the agent"),
        ];
        let idle = attested(table(vec![wrapper.clone(), opener.clone()]), &[61]);
        assert_eq!(blocking_pids(&idle, &named), Ok(vec![]));

        // A host that cannot say when they started: no waiter.
        let mut unstamped = chain(&[(61, 60), (60, 10), (10, 1)]);
        unstamped[1].start_ticks = None;
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &unstamped),
            None,
            "a wrapper with no start names no waiter"
        );
        unstamped = chain(&[(61, 60), (60, 10), (10, 1)]);
        unstamped[0].start_ticks = None;
        assert_eq!(DeckWaiter::from_chain(Some(10), &unstamped), None);
        // The agent's own start is not needed: it is not vouched for.
        let mut root_unstamped = chain(&[(61, 60), (60, 10), (10, 1)]);
        root_unstamped[2].start_ticks = None;
        assert!(DeckWaiter::from_chain(Some(10), &root_unstamped).is_some());

        // A later process given the waiter's pid is not the waiter.
        let reused = ProcInfo {
            start_ticks: opener.start_ticks + 1,
            ..opener.clone()
        };
        let later = attested(table(vec![wrapper.clone(), reused]), &[61]);
        assert_eq!(blocking_pids(&later, &named), Ok(vec![60, 61]));
        // Nor is a later wrapper given the wrapper's pid, and a waiter the
        // table no longer bears out whole vouches for nothing.
        let rewrapped = ProcInfo {
            start_ticks: wrapper.start_ticks + 7,
            ..wrapper.clone()
        };
        let later = attested(table(vec![rewrapped, opener]), &[61]);
        assert_eq!(blocking_pids(&later, &named), Ok(vec![60, 61]));
    }

    /// Scenario: The daemon weighs an idle agent whose admitted inbox waiter is still the same process, against what the host says each process runs now. The waiter is not counted only while the host says it runs the deck's own binary; once it has `exec`ed something else in place, or when the host cannot say (a platform with no `/proc`), it keeps the agent awake, and so does its wrapper.
    #[spec("substrate/sleep/026")]
    #[test]
    fn sleep_026_the_opener_counts_as_a_waiter_only_while_it_runs_the_deck() {
        let wrapper = proc(60, 10, 10, 10, "S", "sh");
        let opener = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let named = [
            DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 10), (10, 1)]))
                .expect("a waiter under the agent"),
        ];
        let procs = table(vec![wrapper, opener]);
        assert_eq!(
            blocking_pids(&attested(procs.clone(), &[61]), &named),
            Ok(vec![])
        );
        // The same process, now running something else.
        assert_eq!(
            blocking_pids(&attested(procs.clone(), &[]), &named),
            Ok(vec![60, 61]),
            "a waiter that exec'd in place"
        );
        // Attesting the wrapper does not stand in for the opener.
        assert_eq!(
            blocking_pids(&attested(procs.clone(), &[60]), &named),
            Ok(vec![60, 61])
        );
        // A host that cannot say.
        let mut unsaid = procs;
        unsaid.deck_pids = None;
        assert_eq!(
            blocking_pids(&unsaid, &named),
            Ok(vec![60, 61]),
            "no word on the binary, no waiter"
        );
    }

    /// Scenario: The daemon weighs an idle agent whose admitted inbox waiter runs under wrappers (`bash` 59, then `sh -c` 60, then the waiter 61). A wrapper is not counted only while everything alive under it is the waiter's chain: one that also runs another command, or whose waiter has a child of its own, keeps the agent awake, while an exited child (a zombie) and a second admitted waiter under the same wrapper do not.
    #[spec("substrate/sleep/027")]
    #[test]
    fn sleep_027_a_wrapper_counts_only_while_it_runs_nothing_but_the_waiter() {
        let outer = proc(59, 10, 10, 10, "S", "bash");
        let wrapper = proc(60, 59, 10, 10, "S", "sh");
        let opener = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let named =
            [
                DeckWaiter::from_chain(Some(10), &chain(&[(61, 60), (60, 59), (59, 10), (10, 1)]))
                    .expect("a waiter under the agent"),
            ];
        let with = |extra: Vec<ProcInfo>, deck: &[u32]| {
            let mut procs = vec![outer.clone(), wrapper.clone(), opener.clone()];
            procs.extend(extra);
            attested(table(procs), deck)
        };
        assert_eq!(blocking_pids(&with(vec![], &[61]), &named), Ok(vec![]));
        // The inner wrapper also runs a server: neither wrapper is passive.
        assert_eq!(
            blocking_pids(
                &with(vec![proc(62, 60, 62, 62, "S", "server")], &[61]),
                &named
            ),
            Ok(vec![59, 60, 62])
        );
        // The outer one does: the inner one still is.
        assert_eq!(
            blocking_pids(
                &with(vec![proc(62, 59, 62, 62, "S", "server")], &[61]),
                &named
            ),
            Ok(vec![59, 62])
        );
        // The waiter has a child of its own.
        assert_eq!(
            blocking_pids(
                &with(vec![proc(63, 61, 10, 10, "S", "helper")], &[61]),
                &named
            ),
            Ok(vec![59, 60, 63])
        );
        // A child that has exited is not alive.
        assert_eq!(
            blocking_pids(
                &with(vec![proc(62, 60, 62, 62, "Z", "done")], &[61]),
                &named
            ),
            Ok(vec![])
        );
        // A second admitted waiter under the same wrapper.
        let second = proc(64, 60, 10, 10, "S", "dot-agent-deck");
        let both = [
            named[0].clone(),
            DeckWaiter::from_chain(Some(10), &chain(&[(64, 60), (60, 59), (59, 10), (10, 1)]))
                .expect("a second waiter"),
        ];
        assert_eq!(
            blocking_pids(&with(vec![second.clone()], &[61, 64]), &both),
            Ok(vec![])
        );
        // ... but not one the daemon did not admit.
        assert_eq!(
            blocking_pids(&with(vec![second], &[61, 64]), &named),
            Ok(vec![59, 60, 64])
        );
    }

    /// Scenario: OpenCode sits idle in Substrate as its real processes do: a private server in a session of its own under the client, with an MCP server beside it, and, from the first shell command on, its process daemon under that server. None of these keeps it awake. A command the process daemon runs does, and so do a program that only carries the daemon's name elsewhere and a server started after the first idle by something else.
    #[spec("substrate/sleep/031")]
    #[test]
    fn sleep_031_opencodes_own_processes_do_not_keep_it_awake() {
        let table = |extra: Vec<ProcInfo>| {
            let mut reply = table(vec![
                proc(20, 10, 20, 20, "S", "opencode.exe"),
                proc(21, 20, 20, 20, "S", "mcp-server"),
            ]);
            reply.procs[1].comm = "opencode".into();
            reply.procs.extend(extra);
            reply
        };
        let base = baseline(&table(vec![])).expect("a baseline");
        assert_eq!(blocked_by(&base, &table(vec![])), Vec::<u32>::new());
        let daemon = proc(30, 20, 30, 30, "S", "opencode-pty");
        let after_a_command = table(vec![daemon.clone()]);
        assert_eq!(blocked_by(&base, &after_a_command), Vec::<u32>::new());
        // The first turn ran one, so it is there at the first idle too.
        let late = baseline(&after_a_command).expect("a baseline");
        assert_eq!(blocked_by(&late, &after_a_command), Vec::<u32>::new());

        let command = proc(40, 30, 40, 40, "S", "npm");
        assert_eq!(blocked_by(&base, &table(vec![daemon, command])), vec![40]);
        let elsewhere = proc(50, 1, 50, 50, "S", "opencode-pty");
        assert_eq!(blocked_by(&base, &table(vec![elsewhere])), vec![50]);
        let another = proc(60, 21, 60, 60, "S", "opencode");
        assert_eq!(blocked_by(&base, &table(vec![another])), vec![60]);
    }

    /// The pids that keep an agent with `base` awake in `reply`.
    fn blocked_by(base: &Baseline, reply: &ProcsReply) -> Vec<u32> {
        blocking(base, reply, &[]).iter().map(|p| p.pid).collect()
    }
}
