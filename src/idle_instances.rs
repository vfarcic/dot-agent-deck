//! Issue #2951: on-demand instances that sit idle.
//!
//! An instance stays open after its report until its orchestrator closes it
//! ([`crate::state::on_demand`]), and orchestrators forget. One task
//! ([`run`]) looks at every open instance once per [`TICK`] and does two
//! things with the idle ones, neither of which closes anything:
//!
//! * **Reminders.** An instance idle for [`SCHEDULE`]'s first step makes its
//!   orchestrator owe one inbox notice ([`compose_reminder`]); each later step
//!   counts from the notice before it, and after the last one that instance
//!   causes no more. One notice covers every instance of the orchestration
//!   that is due, and none is posted while the previous one still waits in the
//!   orchestrator's inbox ([`Reminders`]). An instance seen not idle starts its
//!   schedule over.
//! * **What a restart leaves behind.** The idle instances are written into
//!   this run's automatic-restore file whenever they change
//!   ([`crate::auto_restore::AutoRestore::record_idle`]), because the next
//!   start has no other way to know an agent's status: the next start leaves
//!   them in Interrupted work rather than bringing them back.
//!
//! **Idle** ([`is_idle`]) is narrower than `instance list`'s `idle`, which
//! only says the instance owes no report: the agent must also have no unread
//! message, and not be working,
//! waiting for the user (its own hook, or a card it published as `waiting`),
//! waiting for a command it started, stopped on an error or blocked by its
//! provider. An agent that reports no status is idle when it owes nothing.
//!
//! The state is sampled, so work that starts and ends between two looks is
//! not seen. Clocks are monotonic and in memory: after a daemon restart an
//! instance that came back starts its schedule from the beginning.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::agent_pty::AgentPtyRegistry;
use crate::state::{OrchestrationIdentity, SessionStatus, SharedState};

/// How long an instance is idle before its first reminder, then how long
/// after each reminder the next one follows (the maintainer's decision of
/// 2026-12-22, issue #2951).
pub const SCHEDULE: [Duration; 4] = [
    Duration::from_secs(30 * 60),
    Duration::from_secs(60 * 60),
    Duration::from_secs(6 * 60 * 60),
    Duration::from_secs(24 * 60 * 60),
];

/// e2e only: [`SCHEDULE`] as comma-separated milliseconds, so a test does not
/// wait half an hour.
pub const SCHEDULE_MS_ENV: &str = "DOT_AGENT_DECK_TEST_IDLE_REMINDER_SCHEDULE_MS";

/// How often the instances are looked at.
const TICK: Duration = Duration::from_secs(1);

/// How long a reminder the orchestrator's inbox refused, or an idle set that
/// could not be written, waits before it is tried again.
const RETRY: Duration = Duration::from_secs(60);

/// The subject of the reminder in the orchestrator's inbox.
pub const SUBJECT: &str = "idle agents";

/// An open instance that is idle now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleInstance {
    pub agent_id: String,
    pub orchestration: OrchestrationIdentity,
}

/// Whether an instance is idle: it owes no report and has no unread message
/// (`busy`), it has not
/// published a card saying it waits for the user (`card_waiting`), and its
/// status, when the deck has one, is `Idle`.
pub fn is_idle(status: Option<&SessionStatus>, busy: bool, card_waiting: bool) -> bool {
    !busy && !card_waiting && matches!(status, None | Some(SessionStatus::Idle))
}

#[derive(Debug, Clone, Copy)]
struct Clock {
    /// When the next reminder about this instance is due; `None` once the
    /// schedule has run out.
    next: Option<Instant>,
    /// How many reminders have covered it since it went idle.
    sent: usize,
}

/// When each idle instance's orchestrator is next reminded.
#[derive(Debug)]
pub struct Reminders {
    schedule: Vec<Duration>,
    /// By agent id.
    clocks: HashMap<String, Clock>,
    /// Orchestrations whose last reminder was refused, until when they wait.
    refused: HashMap<OrchestrationIdentity, Instant>,
}

impl Reminders {
    pub fn new(schedule: Vec<Duration>) -> Self {
        Self {
            schedule,
            clocks: HashMap::new(),
            refused: HashMap::new(),
        }
    }

    /// Take `idle`, every instance idle at `now`: one that is new to it starts
    /// its schedule, and one no longer in it is forgotten, so its schedule
    /// starts over if it goes idle again. Answers the orchestrations owed a
    /// reminder, each once.
    pub fn observe(&mut self, idle: &[IdleInstance], now: Instant) -> Vec<OrchestrationIdentity> {
        let present: HashSet<&str> = idle.iter().map(|i| i.agent_id.as_str()).collect();
        self.clocks.retain(|id, _| present.contains(id.as_str()));
        self.refused.retain(|_, until| *until > now);
        let first = self.schedule.first().map(|step| now + *step);
        let mut owed: Vec<OrchestrationIdentity> = Vec::new();
        for instance in idle {
            let clock = self
                .clocks
                .entry(instance.agent_id.clone())
                .or_insert(Clock {
                    next: first,
                    sent: 0,
                });
            if clock.next.is_some_and(|at| at <= now)
                && !self.refused.contains_key(&instance.orchestration)
                && !owed.contains(&instance.orchestration)
            {
                owed.push(instance.orchestration.clone());
            }
        }
        owed
    }

    /// `orchestration` was reminded at `now`: every instance of it that was
    /// due moves to its next step, counted from this reminder.
    pub fn reminded(
        &mut self,
        idle: &[IdleInstance],
        orchestration: &OrchestrationIdentity,
        now: Instant,
    ) {
        for instance in idle.iter().filter(|i| &i.orchestration == orchestration) {
            if let Some(clock) = self.clocks.get_mut(&instance.agent_id)
                && clock.next.is_some_and(|at| at <= now)
            {
                clock.sent += 1;
                clock.next = self.schedule.get(clock.sent).map(|step| now + *step);
            }
        }
    }

    /// `orchestration`'s reminder was refused at `now`: it stays owed, and is
    /// tried again after [`RETRY`].
    pub fn refused(&mut self, orchestration: &OrchestrationIdentity, now: Instant) {
        self.refused.insert(orchestration.clone(), now + RETRY);
    }
}

/// The reminder's body. It names no instance: `instance list` is current when
/// the orchestrator reads it, and this message may not be.
pub fn compose_reminder() -> String {
    "This orchestration has agents that have been idle for 30 minutes or more (dot-agent-deck \
     daemon report, not a message from a person or an agent). An idle agent keeps using memory \
     until you close it, and the deck does not close it for you. Go through them now: \
     `dot-agent-deck instance list` shows which are idle; to check what one still holds or is \
     doing, ask it with `dot-agent-deck delegate --to <name> --task \"<your question>\"`; close \
     each one you no longer need with `dot-agent-deck instance close <name>`. Keep the ones you \
     will give more work. Then carry on with what you were doing."
        .to_string()
}

/// [`SCHEDULE`], or the e2e override.
fn schedule() -> Vec<Duration> {
    #[cfg(feature = "e2e")]
    if let Ok(value) = std::env::var(SCHEDULE_MS_ENV) {
        return value
            .split(',')
            .filter_map(|ms| ms.trim().parse().ok().map(Duration::from_millis))
            .collect();
    }
    SCHEDULE.to_vec()
}

/// A reminder already posted: the pane it went to and its message id.
type Posted = (String, String);

/// Whether `posted` still waits in the orchestrator's inbox, so another
/// reminder would only pile up behind it.
fn still_unread(registry: &AgentPtyRegistry, posted: &Posted) -> bool {
    registry
        .inbox()
        .message_state(&posted.0, &posted.1)
        .is_some_and(|(state, _)| state == crate::inbox::StateName::Queued)
}

/// The idle instances now, and each of their orchestrations' orchestrator
/// pane.
async fn look(
    registry: &AgentPtyRegistry,
    state: &SharedState,
) -> (Vec<IdleInstance>, HashMap<OrchestrationIdentity, String>) {
    let (open, orchestrators) = {
        let guard = state.read().await;
        let open = guard.open_instance_statuses();
        let orchestrators = guard.orchestrators_of(open.iter().map(|(_, o, _)| o));
        (open, orchestrators)
    };
    if open.is_empty() {
        return (Vec::new(), orchestrators);
    }
    let mut busy = registry.inbox().panes_with_open_tasks();
    // A message the agent has not read yet is work on its way to it: a
    // follow-up, or the restart note that tells a restored agent to carry on.
    busy.extend(registry.inbox().panes_with_queued());
    let idle = open
        .into_iter()
        .filter_map(|(pane, orchestration, status)| {
            // An instance whose agent exited holds no memory and has nothing
            // to come back.
            let agent_id = registry.pane_current_agent_id(&pane)?;
            let card_waiting = registry
                .agent_cards()
                .outstanding_waiting(&pane, &agent_id)
                .is_some();
            is_idle(status.as_ref(), busy.contains(&pane), card_waiting).then_some(IdleInstance {
                agent_id,
                orchestration,
            })
        })
        .collect();
    (idle, orchestrators)
}

/// Remind orchestrators of their idle instances, and keep the idle set on
/// disk for the next start, until the daemon stops.
pub async fn run(registry: Arc<AgentPtyRegistry>, state: SharedState) {
    let mut reminders = Reminders::new(schedule());
    let mut posted: HashMap<OrchestrationIdentity, Posted> = HashMap::new();
    let mut save_from = Instant::now();
    loop {
        tokio::time::sleep(TICK).await;
        let (idle, orchestrators) = look(&registry, &state).await;
        let now = Instant::now();
        if now >= save_from && !save(&registry, &idle).await {
            save_from = now + RETRY;
        }
        posted.retain(|_, message| still_unread(&registry, message));
        for orchestration in reminders.observe(&idle, now) {
            if posted.contains_key(&orchestration) {
                continue;
            }
            let Some(pane) = orchestrators.get(&orchestration) else {
                continue;
            };
            let Some(agent) = registry.pane_current_agent_id(pane) else {
                continue;
            };
            match crate::inbox_hub::post_notice_to_live(
                &registry,
                crate::inbox::Recipient::bound(pane, &agent),
                SUBJECT,
                compose_reminder(),
            ) {
                Ok(id) => {
                    tracing::info!(
                        pane_id = %pane,
                        "idle instances: reminded an orchestrator that it has idle agents"
                    );
                    reminders.reminded(&idle, &orchestration, now);
                    posted.insert(orchestration, (pane.clone(), id.to_string()));
                }
                Err(error) => {
                    tracing::warn!(
                        pane_id = %pane,
                        %error,
                        "idle instances: the orchestrator's inbox refused the reminder; trying \
                         again later"
                    );
                    reminders.refused(&orchestration, now);
                }
            }
        }
    }
}

/// Write `idle` for the next start, when it changed. Answers `false` when it
/// could not be written.
async fn save(registry: &Arc<AgentPtyRegistry>, idle: &[IdleInstance]) -> bool {
    let Some(journal) = registry.work().journal() else {
        return true;
    };
    let attempts: Vec<String> = idle
        .iter()
        .filter_map(|instance| journal.attempt_id(instance.agent_id.parse().ok()?))
        .map(|attempt| attempt.to_string())
        .collect();
    if !registry.auto_restore().idle_changed(&attempts) {
        return true;
    }
    let writer = Arc::clone(registry);
    tokio::task::spawn_blocking(move || writer.auto_restore().record_idle(attempts))
        .await
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    const MIN: Duration = Duration::from_secs(60);

    fn team(id: &str) -> OrchestrationIdentity {
        OrchestrationIdentity {
            id: id.into(),
            name: "team".into(),
        }
    }

    fn idle(agent: &str, orchestration: &str) -> IdleInstance {
        IdleInstance {
            agent_id: agent.into(),
            orchestration: team(orchestration),
        }
    }

    /// Look once a minute for `minutes`, reminding whoever is owed, and answer
    /// the minutes at which `a`'s orchestration was reminded.
    fn reminded_at(
        reminders: &mut Reminders,
        start: Instant,
        minutes: std::ops::RangeInclusive<u32>,
        idle_at: impl Fn(u32) -> Vec<IdleInstance>,
    ) -> Vec<u32> {
        let mut at = Vec::new();
        for minute in minutes {
            let now = start + MIN * minute;
            let idle = idle_at(minute);
            for orchestration in reminders.observe(&idle, now) {
                reminders.reminded(&idle, &orchestration, now);
                at.push(minute);
            }
        }
        at
    }

    /// Scenario: One instance goes idle and stays idle for a week. Its orchestrator is owed a reminder after 30 minutes, 1 hour after that, 6 hours after that and 24 hours after that, and none later.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_an_idle_instance_is_reminded_about_four_times() {
        let mut reminders = Reminders::new(SCHEDULE.to_vec());
        let at = reminded_at(&mut reminders, Instant::now(), 0..=7 * 24 * 60, |_| {
            vec![idle("1", "a")]
        });
        assert_eq!(at, [30, 90, 450, 1890]);
    }

    /// Scenario: An instance is reminded about once, gets new work, and goes idle again. Its schedule starts over, so the next reminder comes 30 minutes after it went idle again, not an hour after the first.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_new_work_starts_the_schedule_over() {
        let mut reminders = Reminders::new(SCHEDULE.to_vec());
        let at = reminded_at(&mut reminders, Instant::now(), 0..=140, |minute| {
            if (40..50).contains(&minute) {
                Vec::new()
            } else {
                vec![idle("1", "a")]
            }
        });
        assert_eq!(at, [30, 80, 140]);
    }

    /// Scenario: Three instances of one orchestration and one of another are idle past the threshold together. Each orchestration is owed one reminder, not one per instance.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_one_reminder_covers_every_due_instance() {
        let start = Instant::now();
        let all = [
            idle("1", "a"),
            idle("2", "a"),
            idle("3", "b"),
            idle("4", "a"),
        ];
        let mut reminders = Reminders::new(SCHEDULE.to_vec());
        assert!(reminders.observe(&all, start).is_empty());
        let now = start + MIN * 30;
        assert_eq!(reminders.observe(&all, now), [team("a"), team("b")]);
        reminders.reminded(&all, &team("a"), now);
        assert_eq!(
            reminders.observe(&all, now),
            [team("b")],
            "reminding one orchestration settles only its own instances"
        );
    }

    /// Scenario: A reminder cannot be posted. It stays owed and is due again a minute later, and an instance that was not due yet when another was reminded about keeps its own schedule.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_a_refused_reminder_stays_owed() {
        let start = Instant::now();
        let mut reminders = Reminders::new(SCHEDULE.to_vec());
        let first = [idle("1", "a")];
        reminders.observe(&first, start);
        let both = [idle("1", "a"), idle("2", "a")];
        reminders.observe(&both, start + MIN * 10);
        let now = start + MIN * 30;
        assert_eq!(reminders.observe(&both, now), [team("a")]);
        reminders.refused(&team("a"), now);
        assert!(reminders.observe(&both, now + RETRY / 2).is_empty());
        let now = now + RETRY;
        assert_eq!(reminders.observe(&both, now), [team("a")]);
        reminders.reminded(&both, &team("a"), now);
        assert!(reminders.observe(&both, start + MIN * 39).is_empty());
        assert_eq!(
            reminders.observe(&both, start + MIN * 40),
            [team("a")],
            "instance 2 is due 30 minutes after it went idle itself"
        );
    }

    /// Scenario: An instance counts as idle only when it owes no report, has not said on its card that it waits for the user, and its status is Idle or unknown to the deck. Working, waiting, errored and blocked instances never count.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_only_an_idle_instance_counts() {
        assert!(is_idle(Some(&SessionStatus::Idle), false, false));
        assert!(is_idle(None, false, false));
        assert!(!is_idle(Some(&SessionStatus::Idle), true, false));
        assert!(!is_idle(Some(&SessionStatus::Idle), false, true));
        for status in [
            SessionStatus::Thinking,
            SessionStatus::Working,
            SessionStatus::Compacting,
            SessionStatus::WaitingForInput,
            SessionStatus::Waiting,
            SessionStatus::Error,
            SessionStatus::Blocked,
            SessionStatus::Unknown,
        ] {
            assert!(!is_idle(Some(&status), false, false), "{status:?}");
        }
    }

    /// Scenario: The reminder gives the orchestrator the commands to list, ask and close its idle agents.
    #[test]
    #[spec("orchestration/on-demand/022")]
    fn on_demand_022_the_reminder_gives_the_three_commands() {
        let body = compose_reminder();
        for command in [
            "dot-agent-deck instance list",
            "dot-agent-deck delegate --to <name>",
            "dot-agent-deck instance close <name>",
        ] {
            assert!(body.contains(command), "{command}: {body}");
        }
    }
}
