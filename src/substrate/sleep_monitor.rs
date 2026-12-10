//! PRD #2662 M4: the daemon's sleep monitor. Every [`tick`] it looks at each
//! pane whose agent runs on a host that can sleep, gathers what
//! [`super::sleep::may_sleep`] decides from, and asks the link to put the host
//! to sleep when that and the process check ([`super::sleep::check`]) agree.
//!
//! The link does the suspend itself, between pumps ([`RemoteLaunch::try_sleep`]),
//! so this module never acts on the cluster. Waking is not done here: every
//! wake trigger (typing, showing the pane, mail, a typed press, a restart)
//! calls [`RemoteLaunch::wake`] where it happens.
//!
//! **The timer is in-process.** A daemon that is not running puts nothing to
//! sleep, and an agent asleep when the daemon stops stays asleep until a
//! restarted daemon reattaches and wakes it.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::agent_link::remote_pty::RemoteLaunch;
use crate::agent_pty::AgentPtyRegistry;
use crate::state::SharedState;

use super::sleep::{self, Awake, Baseline, Inputs};

/// How often the monitor looks.
pub const SLEEP_TICK: Duration = Duration::from_secs(15);

/// e2e only: the delay before an idle agent sleeps, in milliseconds,
/// overriding the `sleep_after` setting (which cannot go below a minute).
pub const E2E_SLEEP_AFTER_ENV: &str = "DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS";
/// e2e only: [`SLEEP_TICK`] in milliseconds.
pub const E2E_SLEEP_TICK_ENV: &str = "DOT_AGENT_DECK_E2E_SLEEP_TICK_MS";

fn millis_env(name: &str) -> Option<Duration> {
    if !cfg!(any(test, feature = "e2e")) {
        return None;
    }
    std::env::var(name)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_millis)
}

/// The monitor's period, with the e2e override.
pub fn tick_period() -> Duration {
    millis_env(E2E_SLEEP_TICK_ENV).unwrap_or(SLEEP_TICK)
}

/// The delay in effect, read from the settings file each tick so `substrate
/// set sleep_after` takes effect without a restart. `None` is off.
fn sleep_after() -> Option<Duration> {
    if let Some(delay) = millis_env(E2E_SLEEP_AFTER_ENV) {
        return Some(delay);
    }
    match super::settings::load_from(&super::settings::settings_path()) {
        Ok(settings) => super::settings::sleep_after(&settings),
        // A file that does not read keeps the default, as placement does.
        Err(_) => super::settings::sleep_after(&Default::default()),
    }
}

/// What the monitor remembers between ticks: each generation's baseline of
/// the processes that are the agent itself, keyed by registry agent id (a
/// restart is a new id, so it takes a new baseline).
#[derive(Debug, Default)]
pub struct Monitor {
    baselines: HashMap<String, Baseline>,
}

struct Candidate {
    pane_id: String,
    agent_id: String,
    launch: Arc<RemoteLaunch>,
}

impl Monitor {
    /// One look at every pane. Returns what it decided per agent, for tests
    /// and the debug log.
    pub async fn tick(
        &mut self,
        registry: &Arc<AgentPtyRegistry>,
        state: &SharedState,
    ) -> Vec<(String, Result<(), Awake>)> {
        let candidates: Vec<Candidate> = registry
            .live_pane_agents()
            .into_iter()
            .filter_map(|(pane_id, agent_id)| {
                let launch = registry.remote_launch_of(&agent_id)?;
                launch.can_sleep().then_some(Candidate {
                    pane_id,
                    agent_id,
                    launch,
                })
            })
            .collect();
        self.baselines
            .retain(|agent, _| candidates.iter().any(|c| &c.agent_id == agent));
        if candidates.is_empty() {
            return Vec::new();
        }
        let after = sleep_after();
        let queued = registry.inbox().panes_with_queued();
        let mut decided = Vec::new();
        for candidate in candidates {
            let outcome = self
                .consider(registry, state, &candidate, after, &queued)
                .await;
            match &outcome {
                Ok(()) => tracing::debug!(
                    pane = %candidate.pane_id,
                    agent = %candidate.agent_id,
                    "sleep: putting the agent to sleep"
                ),
                Err(why) => tracing::trace!(
                    pane = %candidate.pane_id,
                    agent = %candidate.agent_id,
                    ?why,
                    "sleep: the agent stays awake"
                ),
            }
            decided.push((candidate.agent_id, outcome));
        }
        decided
    }

    async fn consider(
        &mut self,
        registry: &Arc<AgentPtyRegistry>,
        state: &SharedState,
        candidate: &Candidate,
        after: Option<Duration>,
        queued: &[String],
    ) -> Result<(), Awake> {
        let launch = &candidate.launch;
        if launch.sleeping() {
            return Err(Awake::Unknown("already asleep or falling asleep"));
        }
        let status = state.read().await.pane_status_of(&candidate.pane_id);
        if !sleep::status_may_sleep(status.as_ref()) {
            return Err(Awake::Status(status));
        }
        // The first idle of this generation: what runs now is the agent
        // itself.
        if !self.baselines.contains_key(&candidate.agent_id) {
            let reply = launch.procs().await;
            match reply.as_ref().and_then(sleep::baseline) {
                Some(baseline) => {
                    self.baselines.insert(candidate.agent_id.clone(), baseline);
                }
                None => return Err(Awake::Unknown("no baseline of the agent's processes")),
            }
        }
        let Some(link_quiet) = launch.quiet_for() else {
            return Err(Awake::Unknown("the link is not running"));
        };
        let quiet_for = match registry.viewing_changed_ago(&candidate.agent_id) {
            Some(viewing) => link_quiet.min(viewing),
            None => link_quiet,
        };
        let inputs = Inputs {
            status,
            quiet_for,
            sleep_after: after,
            shown: registry.shown_by_anyone(&candidate.agent_id),
            queued_mail: queued.contains(&candidate.pane_id),
            typed_delivery: registry
                .typed_deliveries()
                .has_open(&candidate.pane_id, &candidate.agent_id),
            input_outstanding: false,
            open_connections: launch.link_busy(),
        };
        sleep::may_sleep(&inputs)?;
        let reply = launch.procs().await;
        let checked = sleep::check(self.baselines.get(&candidate.agent_id), reply.as_ref());
        if let Err(Awake::Unknown("the agent host is not the one baselined")) = &checked {
            // The host was replaced under the same generation (a reattach to
            // a new pod): baseline again at the next look.
            self.baselines.remove(&candidate.agent_id);
        }
        if let Err(Awake::Processes(blocking)) = &checked {
            tracing::debug!(
                pane = %candidate.pane_id,
                blocking = ?blocking
                    .iter()
                    .map(|p| (p.pid, p.comm.clone()))
                    .collect::<Vec<_>>(),
                "sleep: processes outside the agent keep it awake"
            );
        }
        checked?;
        if launch.try_sleep() {
            Ok(())
        } else {
            Err(Awake::Unknown("the link would not sleep"))
        }
    }
}

/// The monitor's loop, spawned by the daemon beside its other monitors.
pub async fn run(registry: Arc<AgentPtyRegistry>, state: SharedState) {
    let mut monitor = Monitor::default();
    let mut ticker = tokio::time::interval(tick_period());
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        monitor.tick(&registry, &state).await;
    }
}
