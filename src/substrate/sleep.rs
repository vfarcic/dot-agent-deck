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

/// Every process in `reply` that descends from `host_pid` (not the host).
fn descendants(reply: &ProcsReply, host_pid: u32) -> Vec<&ProcInfo> {
    let parent: HashMap<u32, u32> = reply.procs.iter().map(|p| (p.pid, p.ppid)).collect();
    reply
        .procs
        .iter()
        .filter(|p| p.pid != host_pid)
        .filter(|p| {
            // Walk up the parents; a cycle or a missing parent ends it.
            let mut at = p.ppid;
            for _ in 0..parent.len() {
                if at == host_pid {
                    return true;
                }
                match parent.get(&at) {
                    Some(&up) if up != at => at = up,
                    _ => return false,
                }
            }
            false
        })
        .collect()
}

/// The baseline a generation's first idle records, or `None` when the
/// answer cannot give one: an older host (no `host_pid`), no agent running
/// (no `agent_pgid`), or the agent's group leader missing from the table.
pub fn baseline(reply: &ProcsReply) -> Option<Baseline> {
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

/// [`blocking`], not counting the processes `deck_waiters` names: the
/// deck's own inbox waiter for the pane and the processes between it and
/// the agent, which wait for the agent's mail rather than do its work.
fn blocking_except(baseline: &Baseline, reply: &ProcsReply, deck_waiters: &[u32]) -> Vec<ProcInfo> {
    descendants(reply, baseline.host_pid)
        .into_iter()
        .filter(|p| p.state != "Z")
        .filter(|p| !baseline.members.contains(&(p.pid, p.start_ticks)))
        .filter(|p| !deck_waiters.contains(&p.pid))
        .cloned()
        .collect()
}

/// The process check: `reply` (or no answer) against `baseline`.
pub fn check(baseline: Option<&Baseline>, reply: Option<&ProcsReply>) -> Result<(), Awake> {
    check_except(baseline, reply, &[])
}

/// [`check`], not counting the deck's own inbox waiter for the pane
/// (`deck_waiters`: the pids the host attested for the waiter's connection,
/// [`crate::agent_link::remote_pty::RemoteLaunch::deck_waiter_pids`]). Claude
/// Code runs its waiter as a hook command after every turn, so without this
/// every idle Claude would hold a process the baseline does not know.
pub fn check_except(
    baseline: Option<&Baseline>,
    reply: Option<&ProcsReply>,
    deck_waiters: &[u32],
) -> Result<(), Awake> {
    let Some(reply) = reply else {
        return Err(Awake::Unknown("the agent host did not answer"));
    };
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
        assert!(
            matches!(check(Some(&base), Some(&idle)), Err(Awake::Processes(_))),
            "unnamed, the waiter keeps it awake"
        );
        assert_eq!(check_except(Some(&base), Some(&idle), &[61, 60]), Ok(()));
        // A command beside it, in its own session.
        let command = proc(70, 10, 70, 70, "S", "npm");
        let busy = table(vec![wrapper.clone(), waiter.clone(), command]);
        let Err(Awake::Processes(found)) = check_except(Some(&base), Some(&busy), &[61, 60]) else {
            panic!("the command keeps it awake");
        };
        assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![70]);
        // A command the wrapper itself started is not the waiter.
        let sibling = proc(62, 60, 62, 62, "S", "server");
        let shared = table(vec![wrapper, waiter, sibling]);
        let Err(Awake::Processes(found)) = check_except(Some(&base), Some(&shared), &[61, 60])
        else {
            panic!("the wrapper's other child keeps it awake");
        };
        assert_eq!(found.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![62]);
        // Naming does not stand in for an answer.
        assert!(matches!(
            check_except(Some(&base), None, &[61, 60]),
            Err(Awake::Unknown(_))
        ));
    }
}
