//! PRD #2662 M4: the daemon's sleep monitor. Every [`tick`] it looks at each
//! pane whose agent runs on a host that can sleep, gathers what
//! [`super::sleep::may_sleep`] decides from, and asks the link to put the host
//! to sleep when that and the process check ([`super::sleep::check`]) agree.
//!
//! PRD #2662 M9i: each process answer also says what the sandbox uses
//! ([`RemoteLaunch::procs`]), so an agent the sleep check asked nothing is
//! asked once in the same look. The agents are looked at all at once, so one
//! whose sandbox does not answer holds up no other.
//!
//! The link does the suspend itself, between pumps ([`RemoteLaunch::try_sleep`]),
//! so this module never acts on the cluster. Waking is not done here: every
//! wake trigger (typing, showing the pane, mail, a typed press, a restart)
//! calls [`RemoteLaunch::wake`] where it happens.
//!
//! **The timer is in-process.** A daemon that is not running puts nothing to
//! sleep. Stopping or restarting the daemon deletes its Substrate agents'
//! actors, sleeping ones as running ones (design D7): a sleeping agent is
//! not kept across a daemon restart.
//!
//! **A decision is not acted on stale** (review R5-2, A5-3). The monitor
//! takes the link's activity count ([`RemoteLaunch::activity_mark`]) before
//! it reads anything, gathers every input again once the process check's
//! round trip has returned, and asks the link to sleep only for that count
//! ([`RemoteLaunch::try_sleep_since`]): a wake, a shown pane, mail, a hook or
//! output since the count refuses the sleep, or cancels it before the
//! suspend, and a changed `sleep_after` keeps the agent awake this tick.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crate::agent_link::frame::ProcsReply;
use crate::agent_link::remote_pty::RemoteLaunch;
use crate::agent_pty::AgentPtyRegistry;
use crate::state::SharedState;

use super::sleep::{self, Awake, Baseline, Inputs};

/// Review A5-4: the most blocking processes one log line names; the rest are
/// counted.
const LOGGED_PROCS: usize = 8;

/// Review A5-4: the most characters of a process's name one log line keeps.
const LOGGED_COMM_CHARS: usize = 32;

/// Review A5-4: the longest a reason the log writes may be, in bytes.
const MAX_REASON_BYTES: usize = 1024;

/// Review A5-4: the least time between two `info` lines about one agent
/// staying awake; a reason that changes sooner is logged at `debug`.
const REASON_LOG_INTERVAL: Duration = Duration::from_secs(60);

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

/// Qodo finding 14: the longest a look waits for the settings file.
const SETTINGS_READ_LIMIT: Duration = Duration::from_secs(2);

/// The delay `path` sets. A file that does not read keeps the default, as
/// placement does.
fn load_sleep_after(path: &std::path::Path) -> Option<Duration> {
    match super::settings::load_from(path) {
        Ok(settings) => super::settings::sleep_after(&settings),
        Err(_) => super::settings::sleep_after(&Default::default()),
    }
}

/// The delay in effect, read from the settings file each tick so `substrate
/// set sleep_after` takes effect without a restart.
///
/// Qodo finding 14: the file is read on the blocking pool, not on the
/// daemon's async workers, and each read waits at most
/// [`SETTINGS_READ_LIMIT`] for it. A read that has not answered by then is
/// kept, and the next look waits on it rather than starting another, so a
/// stalled mount holds one blocking thread at most. Until it answers, the
/// delay is not known and every agent stays awake.
#[derive(Debug)]
struct SettingsRead {
    path: std::path::PathBuf,
    /// A read that outlived its look.
    stuck: Option<tokio::task::JoinHandle<Option<Duration>>>,
}

impl Default for SettingsRead {
    fn default() -> Self {
        Self {
            path: super::settings::settings_path(),
            stuck: None,
        }
    }
}

impl SettingsRead {
    /// The delay in effect; `Ok(None)` is off.
    async fn sleep_after(&mut self) -> Result<Option<Duration>, Awake> {
        if let Some(delay) = millis_env(E2E_SLEEP_AFTER_ENV) {
            return Ok(Some(delay));
        }
        let mut read = match self.stuck.take() {
            Some(read) => read,
            None => {
                let path = self.path.clone();
                tokio::task::spawn_blocking(move || load_sleep_after(&path))
            }
        };
        match tokio::time::timeout(SETTINGS_READ_LIMIT, &mut read).await {
            Ok(Ok(delay)) => Ok(delay),
            Ok(Err(_)) => Err(Awake::Unknown("the settings file could not be read")),
            Err(_) => {
                self.stuck = Some(read);
                Err(Awake::Unknown("the settings file did not read in time"))
            }
        }
    }
}

/// What the monitor remembers between ticks: each generation's baseline of
/// the processes that are the agent itself, keyed by registry agent id (a
/// restart is a new id, so it takes a new baseline).
#[derive(Debug, Default)]
pub struct Monitor {
    baselines: HashMap<String, Baseline>,
    /// The last reason each agent stayed awake, and when an `info` line
    /// last named one, so the log names a reason once when it changes
    /// rather than every tick, and no more than once a
    /// [`REASON_LOG_INTERVAL`] (review A5-4).
    reasons: HashMap<String, (String, Option<std::time::Instant>)>,
    settings: tokio::sync::Mutex<SettingsRead>,
}

struct Candidate {
    pane_id: String,
    agent_id: String,
    launch: Arc<RemoteLaunch>,
    baseline: Option<Baseline>,
    /// Whether this look asked its host for its processes.
    asked: bool,
}

impl Candidate {
    async fn procs(&mut self) -> Option<ProcsReply> {
        self.asked = true;
        self.launch.procs().await
    }
}

impl Monitor {
    /// One look at every pane. Returns what it decided per agent, for tests
    /// and the debug log.
    pub async fn tick(
        &mut self,
        registry: &Arc<AgentPtyRegistry>,
        state: &SharedState,
    ) -> Vec<(String, Result<(), Awake>)> {
        let agents: Vec<Candidate> = registry
            .live_pane_agents()
            .into_iter()
            .filter_map(|(pane_id, agent_id)| {
                let launch = registry.remote_launch_of(&agent_id)?;
                Some(Candidate {
                    pane_id,
                    baseline: self.baselines.remove(&agent_id),
                    agent_id,
                    launch,
                    asked: false,
                })
            })
            .collect();
        // Those of agents that are gone.
        self.baselines.clear();
        self.reasons
            .retain(|agent, _| agents.iter().any(|a| &a.agent_id == agent));
        if agents.is_empty() {
            return Vec::new();
        }
        let after = self.settings.lock().await.sleep_after().await;
        let queued = registry.inbox().panes_with_queued();
        let settings = &self.settings;
        let looks = agents.into_iter().map(|mut agent| {
            let (after, queued) = (after.clone(), &queued);
            async move {
                let outcome = match after {
                    _ if !agent.launch.can_sleep() => None,
                    Ok(after) => {
                        Some(consider(settings, registry, state, &mut agent, after, queued).await)
                    }
                    Err(why) => Some(Err(why)),
                };
                if !agent.asked {
                    agent.procs().await;
                }
                (agent, outcome)
            }
        });
        let looked = futures_util::future::join_all(looks).await;
        let mut decided = Vec::new();
        for (agent, outcome) in looked {
            if let Some(outcome) = outcome {
                self.log_outcome(&agent, &outcome);
                decided.push((agent.agent_id.clone(), outcome));
            }
            if let Some(baseline) = agent.baseline {
                self.baselines.insert(agent.agent_id, baseline);
            }
        }
        decided
    }

    /// Log why an agent stays awake when the reason changes, at `info`, so a
    /// person reading the deck's log can tell which clause keeps an idle
    /// agent awake (and, for the process check, which processes) without a
    /// debug build or a line every tick.
    fn log_outcome(&mut self, candidate: &Candidate, outcome: &Result<(), Awake>) {
        let reason = match outcome {
            Ok(()) => {
                self.reasons.remove(&candidate.agent_id);
                tracing::info!(
                    pane = %candidate.pane_id,
                    agent = %candidate.agent_id,
                    "sleep: putting the agent to sleep"
                );
                return;
            }
            Err(why) => describe(why),
        };
        let now = std::time::Instant::now();
        let last_info = match self.reasons.get(&candidate.agent_id) {
            Some((same, _)) if *same == reason => return,
            Some((_, at)) => *at,
            None => None,
        };
        let info = last_info.is_none_or(|at| now.duration_since(at) >= REASON_LOG_INTERVAL);
        if info {
            tracing::info!(
                pane = %candidate.pane_id,
                agent = %candidate.agent_id,
                why = %reason,
                "sleep: the agent stays awake"
            );
        } else {
            tracing::debug!(
                pane = %candidate.pane_id,
                agent = %candidate.agent_id,
                why = %reason,
                "sleep: the agent stays awake"
            );
        }
        let logged = if info { Some(now) } else { last_info };
        self.reasons
            .insert(candidate.agent_id.clone(), (reason, logged));
    }
}

/// Whether `candidate` may sleep, and if so, put it to sleep.
async fn consider(
    settings: &tokio::sync::Mutex<SettingsRead>,
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    candidate: &mut Candidate,
    after: Option<Duration>,
    queued: &[String],
) -> Result<(), Awake> {
    let launch = Arc::clone(&candidate.launch);
    if launch.sleeping() {
        return Err(Awake::Unknown("already asleep or falling asleep"));
    }
    // Taken before anything is read: whatever happens for the agent from
    // here on refuses the sleep this look decides.
    let Some(mark) = launch.activity_mark() else {
        return Err(Awake::Unknown("the link is not running"));
    };
    let status = state.read().await.pane_status_of(&candidate.pane_id);
    if !sleep::status_may_sleep(status.as_ref()) {
        return Err(Awake::Status(status));
    }
    // The first idle of this generation: what runs now is the agent
    // itself.
    if candidate.baseline.is_none() {
        let reply = candidate.procs().await;
        candidate.baseline = reply.as_ref().and_then(sleep::baseline);
        if candidate.baseline.is_none() {
            return Err(Awake::Unknown("no baseline of the agent's processes"));
        }
    }
    let decided = gather(
        registry,
        candidate,
        status,
        after,
        queued.contains(&candidate.pane_id),
    )?;
    sleep::may_sleep(&decided)?;
    let reply = candidate.procs().await;
    // Review R5-2, A5-3: the round trip took time. Everything is read
    // again, and the setting too, before the answer is acted on.
    let status = state.read().await.pane_status_of(&candidate.pane_id);
    let queued_now = registry
        .inbox()
        .panes_with_queued()
        .contains(&candidate.pane_id);
    let after_now = settings.lock().await.sleep_after().await?;
    let now = gather(registry, candidate, status, after_now, queued_now)?;
    recheck(&decided, &now)?;
    // Read after the answer: a waiter that connected meanwhile is in the
    // table, and its connection says it is the deck's.
    let deck_waiters = launch.deck_waiters();
    let checked = sleep::check(candidate.baseline.as_ref(), reply.as_ref(), &deck_waiters);
    if let Err(Awake::Unknown("the agent host is not the one baselined")) = &checked {
        // The host was replaced under the same generation (a reattach to
        // a new pod): baseline again at the next look.
        candidate.baseline = None;
    }
    checked?;
    if launch.try_sleep_since(mark) {
        Ok(())
    } else {
        Err(Awake::Unknown(
            "something happened for the agent while the deck decided",
        ))
    }
}

/// What [`sleep::may_sleep`] decides from for `candidate` now, with its
/// `status`, the delay `after` and whether mail is `queued` for it.
fn gather(
    registry: &AgentPtyRegistry,
    candidate: &Candidate,
    status: Option<crate::state::SessionStatus>,
    after: Option<Duration>,
    queued: bool,
) -> Result<Inputs, Awake> {
    let launch = &candidate.launch;
    let Some(link_quiet) = launch.quiet_for() else {
        return Err(Awake::Unknown("the link is not running"));
    };
    let quiet_for = match registry.viewing_changed_ago(&candidate.agent_id) {
        Some(viewing) => link_quiet.min(viewing),
        None => link_quiet,
    };
    Ok(Inputs {
        status,
        quiet_for,
        sleep_after: after,
        shown: registry.shown_by_anyone(&candidate.agent_id),
        queued_mail: queued,
        typed_delivery: registry
            .typed_deliveries()
            .has_open(&candidate.pane_id, &candidate.agent_id),
        // Review R5-9: each in its own clause, so the log names which.
        input_outstanding: launch.input_outstanding(),
        open_connections: launch.commands_open(),
        checking_out: launch.checking_out(),
    })
}

/// Review R5-2, A5-3: whether a sleep decided from `decided` still holds by
/// `now`, read once the process check's round trip returned: the
/// `sleep_after` setting unchanged, and every clause of
/// [`sleep::may_sleep`] still met.
pub fn recheck(decided: &Inputs, now: &Inputs) -> Result<(), Awake> {
    if decided.sleep_after != now.sleep_after {
        return Err(Awake::Unknown(
            "the sleep_after setting changed while the deck decided",
        ));
    }
    sleep::may_sleep(now)
}

/// A reason to stay awake as one line: the clause, and for the process check
/// each blocking process's pid, parent, session and command name.
///
/// Review A5-4: the names come from the host, so each is cut to
/// [`LOGGED_COMM_CHARS`] with its control characters escaped, no more than
/// [`LOGGED_PROCS`] are named (the rest counted), and the line is at most
/// [`MAX_REASON_BYTES`].
pub fn describe(why: &Awake) -> String {
    let line = match why {
        Awake::Processes(procs) => {
            let mut listed: Vec<String> = procs
                .iter()
                .take(LOGGED_PROCS)
                .map(|p| {
                    format!(
                        "pid {} ({}, ppid {}, sid {})",
                        p.pid,
                        printable(&p.comm, LOGGED_COMM_CHARS),
                        p.ppid,
                        p.sid
                    )
                })
                .collect();
            if procs.len() > LOGGED_PROCS {
                listed.push(format!("and {} more", procs.len() - LOGGED_PROCS));
            }
            format!("processes outside the agent: {}", listed.join(", "))
        }
        other => printable(&format!("{other:?}"), MAX_REASON_BYTES),
    };
    if line.len() <= MAX_REASON_BYTES {
        return line;
    }
    // Review R6-2: room for the ellipsis inside the bound.
    let mut cut = MAX_REASON_BYTES - '…'.len_utf8();
    while !line.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &line[..cut])
}

/// `text` cut to `chars` characters, each control character escaped, so a
/// name from a host cannot break or forge a log line.
fn printable(text: &str, chars: usize) -> String {
    let mut out = String::new();
    for (i, c) in text.chars().enumerate() {
        if i == chars {
            out.push('…');
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::frame::ProcInfo;
    use crate::state::SessionStatus;
    use spec::spec;

    /// Scenario: The Substrate settings file sits on a mount that stalls (a FIFO nobody writes stands in for it). The monitor's read of `sleep_after` returns within its bound with "keep awake", without holding the thread that runs the daemon's tasks, and a look while that read is still stuck does the same; once the file answers, the delay it sets is read (Qodo finding 14).
    #[cfg(unix)]
    #[test]
    fn a_stalled_settings_file_keeps_agents_awake_and_blocks_no_worker() {
        let dir = crate::test_temp::tempdir().unwrap();
        let path = dir.path().join("substrate.toml");
        let c_path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: `mkfifo(3)` on a NUL-terminated path in a fresh directory.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        // Whatever happens, the stalled read is let go at the end.
        struct Release(std::path::PathBuf);
        impl Drop for Release {
            fn drop(&mut self) {
                if let Ok(mut fifo) = std::fs::OpenOptions::new().write(true).open(&self.0) {
                    let _ = std::io::Write::write_all(&mut fifo, b"sleep_after = \"5m\"\n");
                }
            }
        }
        let release = Release(path.clone());

        let (tx, rx) = std::sync::mpsc::channel();
        let reader_path = path.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let mut read = SettingsRead {
                path: reader_path,
                ..SettingsRead::default()
            };
            let first = runtime.block_on(read.sleep_after());
            let _ = tx.send(("first", first));
            let again = runtime.block_on(read.sleep_after());
            let _ = tx.send(("again", again));
            // Once the file answers, the delay it sets is read.
            loop {
                match runtime.block_on(read.sleep_after()) {
                    Ok(delay) => {
                        let _ = tx.send(("answered", Ok(delay)));
                        return;
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        let bound = SETTINGS_READ_LIMIT + Duration::from_secs(3);
        let stalled = Err(Awake::Unknown("the settings file did not read in time"));
        let first = rx.recv_timeout(bound);
        assert_eq!(
            first.as_ref().ok(),
            Some(&("first", stalled.clone())),
            "a stalled read returns within its bound, keeping the agent awake"
        );
        assert_eq!(
            rx.recv_timeout(bound).ok(),
            Some(("again", stalled)),
            "a look while the read is stuck returns within its bound without starting another read"
        );
        drop(release);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).ok(),
            Some(("answered", Ok(Some(Duration::from_secs(300))))),
        );
    }

    fn quiet() -> Inputs {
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

    fn named(pid: u32, comm: &str) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: 1,
            pgid: pid as i32,
            sid: pid as i32,
            state: "S".into(),
            comm: comm.into(),
            start_ticks: 0,
            cpu_ticks: 0,
        }
    }

    /// Scenario: The daemon decides an idle, unviewed agent may sleep, and then, while it waits for the host's process table, the pane is shown, mail is queued, a key is typed, the agent turns busy, or someone changes `sleep_after`. Read again once the table arrives, each of those keeps the agent awake; with nothing changed it may still sleep. A reason naming a host's processes is logged escaped and cut short, however long or strange the names.
    #[spec("substrate/sleep/022")]
    #[test]
    fn sleep_022_a_decision_is_read_again_after_the_round_trip_and_logged_bounded() {
        let decided = quiet();
        assert_eq!(recheck(&decided, &quiet()), Ok(()));
        let changed: Vec<(Inputs, Awake)> = vec![
            (
                Inputs {
                    shown: true,
                    ..quiet()
                },
                Awake::Shown,
            ),
            (
                Inputs {
                    queued_mail: true,
                    ..quiet()
                },
                Awake::QueuedMail,
            ),
            (
                Inputs {
                    input_outstanding: true,
                    ..quiet()
                },
                Awake::InputOutstanding,
            ),
            (
                Inputs {
                    open_connections: true,
                    ..quiet()
                },
                Awake::OpenConnection,
            ),
            (
                Inputs {
                    status: Some(SessionStatus::Working),
                    ..quiet()
                },
                Awake::Status(Some(SessionStatus::Working)),
            ),
            (
                Inputs {
                    quiet_for: Duration::from_secs(1),
                    ..quiet()
                },
                Awake::NotQuiet,
            ),
        ];
        for (now, why) in changed {
            assert_eq!(recheck(&decided, &now), Err(why), "{now:?}");
        }
        for policy in [None, Some(Duration::from_secs(900))] {
            let now = Inputs {
                sleep_after: policy,
                ..quiet()
            };
            assert!(
                matches!(recheck(&decided, &now), Err(Awake::Unknown(_))),
                "a changed sleep_after keeps it awake: {policy:?}"
            );
        }

        // The log line about a host's processes stays one bounded line.
        let hostile = format!(
            "evil\n2099-01-01 INFO forged\u{1b}[31m{}",
            "x".repeat(10_000)
        );
        let procs: Vec<ProcInfo> = (0..500).map(|i| named(100 + i, &hostile)).collect();
        let line = describe(&Awake::Processes(procs));
        assert!(!line.chars().any(char::is_control), "{line:?}");
        assert!(line.len() <= MAX_REASON_BYTES, "{}", line.len());
        assert!(line.contains("and 492 more"), "{line}");
        // Review R6-2: names that escape long are cut, the ellipsis within
        // the bound.
        let escaped: Vec<ProcInfo> = (0..500)
            .map(|i| named(100 + i, &"\u{1}".repeat(64)))
            .collect();
        let cut = describe(&Awake::Processes(escaped));
        assert!(cut.ends_with('…'), "{cut}");
        assert!(cut.len() <= MAX_REASON_BYTES, "{}", cut.len());
        assert!(
            line.contains("evil\\n2099"),
            "the newline is escaped: {line}"
        );
        let one = describe(&Awake::Processes(vec![named(7, "npm")]));
        assert_eq!(
            one,
            "processes outside the agent: pid 7 (npm, ppid 1, sid 7)"
        );
    }
}
