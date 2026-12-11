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

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::agent_link::frame::{ProcInfo, ProcsReply};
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
    /// A process outside its baseline is alive under the host.
    Processes(Vec<ProcInfo>),
    /// The daemon cannot tell (no answer, an older host, no agent group).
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
    /// `(pid, ppid)` of the opener and of each ancestor below `root`,
    /// nearest first, each one's parent the next (the last one's `root`).
    pub procs: Vec<(u32, u32)>,
}

impl DeckWaiter {
    /// A waiter from the host's word on who opened its connection: the
    /// opener and its ancestors below `root`. `None` when the word ties it
    /// to no agent, the chain does not reach `root`, breaks (a parent that
    /// is not the next entry), or is longer than [`MAX_WAITER_CHAIN`]: then
    /// nothing is vouched for, and the connection counts as a command.
    pub fn from_chain(root: Option<u32>, chain: &[(u32, u32)]) -> Option<Self> {
        let root = root?;
        let at = chain
            .iter()
            .take(MAX_WAITER_CHAIN + 1)
            .position(|&(pid, _)| pid == root)?;
        if at == 0 || at > MAX_WAITER_CHAIN {
            return None;
        }
        let procs = chain[..at].to_vec();
        let continuous = procs
            .iter()
            .zip(chain[1..=at].iter())
            .all(|(&(_, ppid), &(up, _))| ppid == up);
        continuous.then_some(Self { root, procs })
    }

    /// The pids this waiter vouches for.
    pub fn pids(&self) -> impl Iterator<Item = u32> + '_ {
        self.procs.iter().map(|&(pid, _)| pid)
    }
}

/// Review A5-1: whether `reply` is a table the daemon weighs: at most
/// [`MAX_PROCS`] processes, each pid once, and names and states of a size a
/// real table has. Anything else is the host's word the daemon does not
/// read, and the agent stays awake.
fn well_formed(reply: &ProcsReply) -> bool {
    if reply.procs.len() > MAX_PROCS {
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
    Ok(())
}

/// The processes that were the agent itself at its first idle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    host_pid: u32,
    members: HashSet<(u32, u64)>,
}

impl Baseline {
    /// How many processes it holds.
    pub fn len(&self) -> usize {
        self.members.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }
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
/// answer cannot give one: an older host (no `host_pid`), no agent running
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
    let sid = leader.sid;
    let members = descendants(reply, host_pid)
        .into_iter()
        .filter(|p| p.sid == sid)
        .map(|p| (p.pid, p.start_ticks))
        .collect();
    Some(Baseline { host_pid, members })
}

/// The live descendants of the host in `reply` that are not in `baseline`:
/// what keeps the agent awake. A zombie is not live.
pub fn blocking(baseline: &Baseline, reply: &ProcsReply) -> Vec<ProcInfo> {
    blocking_except(baseline, reply, &[])
}

/// [`blocking`], not counting the processes `deck_waiters` vouch for: the
/// deck's own inbox waiter for the pane and the processes between it and
/// the agent, which wait for the agent's mail rather than do its work.
fn blocking_except(
    baseline: &Baseline,
    reply: &ProcsReply,
    deck_waiters: &[DeckWaiter],
) -> Vec<ProcInfo> {
    let exempt = vouched_for(reply, deck_waiters);
    descendants(reply, baseline.host_pid)
        .into_iter()
        .filter(|p| p.state != "Z")
        .filter(|p| !baseline.members.contains(&(p.pid, p.start_ticks)))
        .filter(|p| !exempt.contains(&p.pid))
        .cloned()
        .collect()
}

/// Review A5-2: the pids `deck_waiters` vouch for that this table bears
/// out: a waiter counts only when it ends under the running agent's own
/// process (the group leader `reply` names), is no longer than
/// [`MAX_WAITER_CHAIN`], and every process it names is in the table with
/// the parent it was attested with. A waiter the table does not bear out
/// vouches for nothing.
fn vouched_for(reply: &ProcsReply, deck_waiters: &[DeckWaiter]) -> HashSet<u32> {
    let Some(leader) = reply.agent_pgid.and_then(|g| u32::try_from(g).ok()) else {
        return HashSet::new();
    };
    let parent: HashMap<u32, u32> = reply.procs.iter().map(|p| (p.pid, p.ppid)).collect();
    deck_waiters
        .iter()
        .filter(|w| w.root == leader && !w.procs.is_empty() && w.procs.len() <= MAX_WAITER_CHAIN)
        .filter(|w| {
            let continuous = w
                .procs
                .iter()
                .zip(w.procs.iter().skip(1).map(|&(pid, _)| pid).chain([w.root]))
                .all(|(&(_, ppid), up)| ppid == up);
            continuous
                && w.procs
                    .iter()
                    .all(|&(pid, ppid)| parent.get(&pid) == Some(&ppid))
        })
        .flat_map(DeckWaiter::pids)
        .collect()
}

/// The process check: `reply` (or no answer) against `baseline`.
pub fn check(baseline: Option<&Baseline>, reply: Option<&ProcsReply>) -> Result<(), Awake> {
    check_except(baseline, reply, &[])
}

/// [`check`], not counting the deck's own inbox waiter for the pane
/// (`deck_waiters`: what the host attested for each admitted waiter's
/// connection, [`crate::agent_link::remote_pty::RemoteLaunch::deck_waiters`],
/// as far as this table bears it out). Claude Code runs its waiter as a hook
/// command after every turn, so without this every idle Claude would hold a
/// process the baseline does not know.
pub fn check_except(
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
    let blocking = blocking_except(baseline, reply, deck_waiters);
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
        assert_eq!(base.len(), 2, "the agent and its MCP server: {base:?}");
        assert_eq!(
            check(Some(&base), Some(&table(vec![]))),
            Ok(()),
            "nothing beyond the agent itself"
        );
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&first_idle)) else {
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
            check(Some(&base), Some(&later)),
            Err(Awake::Processes(_))
        ));
        // An orphan that reparented to the host.
        let orphan = table(vec![proc(40, 1, 40, 40, "S", "server")]);
        assert!(matches!(
            check(Some(&base), Some(&orphan)),
            Err(Awake::Processes(_))
        ));
        // A zombie does not.
        let zombie = table(vec![proc(50, 10, 50, 50, "Z", "done")]);
        assert_eq!(check(Some(&base), Some(&zombie)), Ok(()));
        // A pid the baseline holds, reused by another process (another start
        // time), is not the baselined one.
        let mut reused = table(vec![]);
        reused.procs[2].start_ticks += 1;
        assert!(matches!(
            check(Some(&base), Some(&reused)),
            Err(Awake::Processes(_))
        ));

        // Anything unknown keeps it awake.
        assert!(matches!(check(Some(&base), None), Err(Awake::Unknown(_))));
        assert!(matches!(check(None, Some(&later)), Err(Awake::Unknown(_))));
        let mut no_pid = table(vec![]);
        no_pid.host_pid = None;
        assert!(
            baseline(&no_pid).is_none(),
            "an older host gives no baseline"
        );
        assert!(matches!(
            check(Some(&base), Some(&no_pid)),
            Err(Awake::Unknown(_))
        ));
        let mut no_group = table(vec![]);
        no_group.agent_pgid = None;
        assert!(baseline(&no_group).is_none());
        assert!(matches!(
            check(Some(&base), Some(&no_group)),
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
        let idle = table(vec![wrapper.clone(), waiter.clone()]);
        let named = [
            DeckWaiter::from_chain(Some(10), &[(61, 60), (60, 10), (10, 1)])
                .expect("the waiter ends under the agent"),
        ];
        assert!(
            matches!(check(Some(&base), Some(&idle)), Err(Awake::Processes(_))),
            "unnamed, the waiter keeps it awake"
        );
        assert_eq!(check_except(Some(&base), Some(&idle), &named), Ok(()));
        // A command beside it, in its own session.
        let command = proc(70, 10, 70, 70, "S", "npm");
        let busy = table(vec![wrapper.clone(), waiter.clone(), command]);
        let Err(Awake::Processes(found)) = check_except(Some(&base), Some(&busy), &named) else {
            panic!("the command keeps it awake");
        };
        assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![70]);
        // A command the wrapper itself started is not the waiter.
        let sibling = proc(62, 60, 62, 62, "S", "server");
        let shared = table(vec![wrapper, waiter, sibling]);
        let Err(Awake::Processes(found)) = check_except(Some(&base), Some(&shared), &named) else {
            panic!("the wrapper's other child keeps it awake");
        };
        assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![62]);
        // Naming does not stand in for an answer.
        assert!(matches!(
            check_except(Some(&base), None, &named),
            Err(Awake::Unknown(_))
        ));
    }

    /// Scenario: The daemon is handed process tables it should not trust: one too long, one listing a pid twice, one with an over-long name, and a deep chain and a cycle of parents. It keeps the agent awake for each malformed one, walks the deep and cyclic ones once rather than once per process, and still finds the command at the bottom of the deep one.
    #[spec("substrate/sleep/019")]
    #[test]
    fn sleep_019_a_table_the_deck_does_not_read_keeps_the_agent_awake() {
        let base = baseline(&table(vec![])).expect("a baseline");
        let unknown = |reply: &ProcsReply| {
            matches!(check(Some(&base), Some(reply)), Err(Awake::Unknown(_)))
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
        let Err(Awake::Processes(found)) = check(Some(&base), Some(&table(deep))) else {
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
        assert_eq!(check(Some(&base), Some(&cycle)), Ok(()));
    }

    /// Scenario: The daemon weighs an idle agent whose admitted inbox waiter the host vouched for, against process tables that do and do not bear that word out. The waiter is not counted only while the table shows each process it names with the parent it was named with, under the running agent; a chain too long, broken, tied to another process, or contradicted by the table vouches for nothing, and the waiter keeps the agent awake.
    #[spec("substrate/sleep/020")]
    #[test]
    fn sleep_020_a_waiter_vouches_only_for_what_the_table_bears_out() {
        let base = baseline(&table(vec![])).expect("a baseline");
        let wrapper = proc(60, 10, 10, 10, "S", "sh");
        let waiter = proc(61, 60, 10, 10, "S", "dot-agent-deck");
        let idle = table(vec![wrapper.clone(), waiter.clone()]);
        let good = DeckWaiter::from_chain(Some(10), &[(61, 60), (60, 10), (10, 1)])
            .expect("a waiter under the agent");
        assert_eq!(good.pids().collect::<Vec<_>>(), vec![61, 60]);
        assert_eq!(
            check_except(Some(&base), Some(&idle), std::slice::from_ref(&good)),
            Ok(())
        );

        // What the host's word may not claim.
        assert_eq!(
            DeckWaiter::from_chain(None, &[(61, 60), (60, 10)]),
            None,
            "no agent"
        );
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &[(61, 60), (60, 1)]),
            None,
            "not under the agent"
        );
        assert_eq!(
            DeckWaiter::from_chain(Some(10), &[(61, 59), (60, 10), (10, 1)]),
            None,
            "a broken chain"
        );
        let long: Vec<(u32, u32)> = (0..=MAX_WAITER_CHAIN as u32)
            .map(|i| (100 + i, 101 + i))
            .chain([(100 + MAX_WAITER_CHAIN as u32 + 1, 10), (10, 1)])
            .collect();
        assert_eq!(DeckWaiter::from_chain(Some(10), &long), None, "too long");

        // A waiter the table contradicts vouches for nothing.
        let awake = |named: DeckWaiter, reply: &ProcsReply| {
            matches!(
                check_except(Some(&base), Some(reply), &[named]),
                Err(Awake::Processes(_))
            )
        };
        let other_agent = DeckWaiter {
            root: 11,
            procs: vec![(61, 60), (60, 11)],
        };
        assert!(
            awake(other_agent, &idle),
            "tied to a process that is not the agent"
        );
        let reparented = table(vec![proc(60, 1, 60, 60, "S", "sh"), waiter.clone()]);
        assert!(
            awake(good.clone(), &reparented),
            "a parent the table does not show"
        );
        let forged = DeckWaiter {
            root: 10,
            procs: vec![(61, 60), (60, 10), (62, 61), (63, 62), (64, 63)],
        };
        assert!(awake(forged, &idle), "longer than a waiter's chain");
        let mut no_agent = idle.clone();
        no_agent.agent_pgid = Some(-1);
        assert!(matches!(
            check_except(Some(&base), Some(&no_agent), &[good]),
            Err(Awake::Processes(_) | Awake::Unknown(_))
        ));
    }
}
