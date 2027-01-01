//! PRD #1666 S4: the doorbell — the one line the deck still types into an
//! agent's pane.
//!
//! A message waits in the agent's inbox ([`crate::inbox_hub`]). When no
//! agent-side component is armed to take it, the deck types one line that
//! names a waiting message and the command that fetches it, led by a ring
//! token that ties the agent's prompt to this ring (PRD #1666 part 3, round
//! 5-wake, plan §1.2):
//!
//! ```text
//! (abcdfg) dot-agent-deck: message m-k3xzq2ab-0f3c9a71d2e4b850 waiting, run: /home/me/.local/bin/dot-agent-deck inbox fetch
//! ```
//!
//! The command names the deck the daemon runs from, as an absolute path
//! ([`doorbell_line`], issue #1730). The content itself is never typed.
//!
//! **When it rings** — every condition below, re-checked on each tick:
//!
//! 1. the agent generation has at least one `queued` message (not `fetched`);
//! 2. no waiter is armed for it, and a `Native` announcement's
//!    [`DoorbellConfig::arm_grace`] has passed;
//! 3. its last hook-reported status is **Idle** — never `WaitingForInput`
//!    (dialogs and permission prompts), Blocked, Error, or Unknown (no hook
//!    yet), nor the Idle of a Codex wrapper's fork-time start alone; and never
//!    Thinking, Working or Compacting, unless that busy status has gone past
//!    the busy bound with nothing from the agent ([`QuietClock`], issue
//!    #2385: a turn interrupted with Esc runs no hook that ends it) — and its
//!    session has not declared the pane history-only or view-only;
//! 4. the deck may type into the generation at all: its release is one the
//!    deck has measured ([`crate::doorbell_activation`]), its input mode is
//!    proven raw, it has a way to show that the line was submitted, its
//!    doorbell is not suspended on an earlier attempt, and its first ring has
//!    waited out the settle window ([`crate::doorbell_generation`]); no paste
//!    into the pane is open;
//! 5. the ring is due on the schedule ([`DoorbellConfig::schedule`]).
//!
//! A ring is one transaction ([`crate::doorbell_txn`], driven on the real
//! writer by [`AgentPtyRegistry::ring_doorbell`]): under one hold of the
//! pane's writer it admits the attempt on a Clean frame showing the agent's
//! empty ready composer, types its line, proves the agent echoed exactly that
//! line, and presses Enter only after a synchronous re-check. It ends
//! `Submitted` (the agent's prompt hook reported the token, or the transcript
//! shows the line), `Withdrawn` (the deck deleted its own line under the
//! strict recogniser), `Unresolved` (the generation's doorbell is then
//! suspended until the user's own submit or clear, and the card says so), or
//! with nothing written. An unsent draft the input tracker still remembers
//! does not stop a ring: an empty composer on screen, and the echo, are the
//! proof the draft is gone. No CR is ever sent without that echo, so nothing
//! is flushed or cleaned up afterwards.
//!
//! It is **coalesced per agent**: one ring covers every queued message, and the
//! schedule restarts only once the queue has emptied. An Enter the agent did
//! not take, withdrawn, ends the rings until the agent's next turn.
//!
//! [`decide`] is the pure policy; [`spawn`] runs it against the daemon.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tracing::{debug, info, warn};

use crate::agent_pty::{AgentPtyRegistry, RingOutcome};
use crate::inbox_hub::DoorbellFacts;
use crate::state::SharedState;

/// How often the doorbell re-checks its conditions, in milliseconds.
pub const ENV_TICK_MS: &str = "DOT_AGENT_DECK_DOORBELL_TICK_MS";

/// The re-ring delays, in milliseconds, comma-separated: the first is the wait
/// after the first ring, and the last repeats.
pub const ENV_SCHEDULE_MS: &str = "DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS";

/// How long a component that announced `Native` wake-up is given to arm a
/// waiter before the doorbell rings, in milliseconds.
pub const ENV_ARM_GRACE_MS: &str = "DOT_AGENT_DECK_INBOX_ARM_GRACE_MS";

/// See [`ENV_TICK_MS`].
pub const DEFAULT_TICK: Duration = Duration::from_millis(200);

/// See [`ENV_SCHEDULE_MS`]: 15 s, 30 s, 60 s, then every 120 s.
pub const DEFAULT_SCHEDULE: [Duration; 4] = [
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
];

/// See [`ENV_ARM_GRACE_MS`].
pub const DEFAULT_ARM_GRACE: Duration = Duration::from_secs(10);

/// PR #1735 fifth review (R5): how long, in milliseconds, the oldest message
/// queued for an agent that is not working may wait before both clients show
/// its messages as waiting to wake ([`StallClock`]).
pub const ENV_WAKE_STALL_AFTER_MS: &str = "DOT_AGENT_DECK_INBOX_WAKE_STALL_AFTER_MS";

/// See [`ENV_WAKE_STALL_AFTER_MS`]: past the first two rings of
/// [`DEFAULT_SCHEDULE`] and the native arm grace, so an ordinary wake-up —
/// native, at a turn's end, or by a doorbell the agent answers — never shows.
pub const DEFAULT_WAKE_STALL_AFTER: Duration = Duration::from_secs(120);

/// Issue #2389: how long, in milliseconds, the oldest message queued for an
/// agent whose status reads busy (Thinking, Working or Compacting) may wait
/// with the agent sending the deck nothing before both clients show it as not
/// taken ([`QuietClock`], [`crate::inbox_display::WakeHold::NoActivity`]).
pub const ENV_BUSY_STALL_AFTER_MS: &str = "DOT_AGENT_DECK_INBOX_BUSY_STALL_AFTER_MS";

/// See [`ENV_BUSY_STALL_AFTER_MS`]: longer than one foreground command can
/// hold a Claude Code turn with no hook event by default (its Bash tool stops
/// a command at ten minutes), so a long but live turn does not trip it, and
/// shorter than the shortest stall issue #2385 reported (16 minutes).
pub const DEFAULT_BUSY_STALL_AFTER: Duration = Duration::from_secs(15 * 60);

/// Issue #2385: how long, in milliseconds, the oldest message queued for an
/// agent may wait before the doorbell rings for it even though a native
/// component is registered to take it ([`RewakeClock`]).
pub const ENV_REWAKE_AFTER_MS: &str = "DOT_AGENT_DECK_INBOX_REWAKE_AFTER_MS";

/// See [`ENV_REWAKE_AFTER_MS`]. A registered component hands a message over
/// within seconds, or within one ack-wait (60 s) when a turn has just started
/// (issue #2133), so mail still queued beside one after five minutes is not
/// on its way. Long enough that a slow hand-over never meets a ring, short
/// enough that an orchestrator waits minutes, not hours, for its report.
pub const DEFAULT_REWAKE_AFTER: Duration = Duration::from_secs(5 * 60);

/// The fixed line, before its id.
pub const LINE_PREFIX: &str = " dot-agent-deck: message ";

/// The fixed line, between its id and the command word that names the deck.
pub const LINE_WAITING: &str = " waiting, run: ";

/// The fixed line, after the command word: the subcommand the agent runs.
pub const LINE_FETCH: &str = " inbox fetch";

/// The doorbell line naming message `id`, telling the agent to run `inbox
/// fetch` with the deck this daemon runs from
/// ([`crate::platform::paths::binary_name`]).
///
/// Issue #1730: a bare `dot-agent-deck` here was resolved by the agent's own
/// tool shell, whose `$PATH` can reach a different (older) copy than the one
/// the daemon runs — one without `inbox fetch` at all, so the message stayed
/// waiting and the deck kept ringing. The footers, orchestrator context and
/// inbox instructions already name the deck by the same word.
pub fn doorbell_line(id: &str) -> String {
    doorbell_line_naming(id, &crate::platform::paths::binary_name())
}

/// The doorbell line naming message `id`, with `command` as the command word.
/// [`doorbell_line`] passes the running deck's; a deck before issue #1730
/// typed the bare `dot-agent-deck`, which every recogniser still accepts.
pub fn doorbell_line_naming(id: &str, command: &str) -> String {
    format!("{LINE_PREFIX}{id}{LINE_WAITING}{command}{LINE_FETCH}")
}

/// A regular expression, in the syntax both Rust's `regex` and JavaScript
/// share, matching one POSIX shell word as
/// [`crate::platform::paths::binary_name`] spells it: unquoted characters
/// other than whitespace, `'` and `\`, single-quoted runs, and
/// backslash-escaped characters, so `/opt/deck/dot-agent-deck`,
/// `'/Users/me/My Apps/dot-agent-deck'` and an older deck's bare
/// `dot-agent-deck` all match, and a run of words does not.
pub const COMMAND_WORD_PATTERN: &str = r"(?:'[^'\r\n]*'|\\.|[^\s'\\])+";

/// A regular-expression fragment matching the doorbell line after its id:
/// [`LINE_WAITING`], one command word ([`COMMAND_WORD_PATTERN`]), then
/// [`LINE_FETCH`]. The command word is whatever deck the line's author named
/// — the absolute path a deck since issue #1730 types, or an older deck's
/// bare name — so a recogniser built on it takes both.
pub fn line_tail_pattern() -> String {
    format!(
        "{}{COMMAND_WORD_PATTERN}{}",
        regex::escape(LINE_WAITING),
        regex::escape(LINE_FETCH)
    )
}

/// The doorbell's timings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoorbellConfig {
    pub tick: Duration,
    /// Never empty.
    pub schedule: Vec<Duration>,
    pub arm_grace: Duration,
    /// See [`ENV_WAKE_STALL_AFTER_MS`].
    pub wake_stall_after: Duration,
    /// See [`ENV_BUSY_STALL_AFTER_MS`].
    pub busy_stall_after: Duration,
    /// See [`ENV_REWAKE_AFTER_MS`].
    pub rewake_after: Duration,
}

impl Default for DoorbellConfig {
    fn default() -> Self {
        Self {
            tick: DEFAULT_TICK,
            schedule: DEFAULT_SCHEDULE.to_vec(),
            arm_grace: DEFAULT_ARM_GRACE,
            wake_stall_after: DEFAULT_WAKE_STALL_AFTER,
            busy_stall_after: DEFAULT_BUSY_STALL_AFTER,
            rewake_after: DEFAULT_REWAKE_AFTER,
        }
    }
}

impl DoorbellConfig {
    /// The defaults, as overridden by the environment.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// [`Self::from_env`] over any lookup. A value that does not parse — or a
    /// zero tick or schedule delay — is ignored with a warning.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let mut config = Self::default();
        if let Some(raw) = lookup(ENV_TICK_MS) {
            match parse_ms(&raw) {
                Some(ms) if !ms.is_zero() => config.tick = ms,
                _ => ignored(ENV_TICK_MS),
            }
        }
        if let Some(raw) = lookup(ENV_SCHEDULE_MS) {
            let parsed: Option<Vec<Duration>> = raw
                .split(',')
                .map(|part| parse_ms(part).filter(|d| !d.is_zero()))
                .collect();
            match parsed {
                Some(schedule) if !schedule.is_empty() => config.schedule = schedule,
                _ => ignored(ENV_SCHEDULE_MS),
            }
        }
        if let Some(raw) = lookup(ENV_ARM_GRACE_MS) {
            match parse_ms(&raw) {
                Some(ms) => config.arm_grace = ms,
                None => ignored(ENV_ARM_GRACE_MS),
            }
        }
        if let Some(raw) = lookup(ENV_WAKE_STALL_AFTER_MS) {
            match parse_ms(&raw) {
                Some(ms) if !ms.is_zero() => config.wake_stall_after = ms,
                _ => ignored(ENV_WAKE_STALL_AFTER_MS),
            }
        }
        if let Some(raw) = lookup(ENV_BUSY_STALL_AFTER_MS) {
            match parse_ms(&raw) {
                Some(ms) if !ms.is_zero() => config.busy_stall_after = ms,
                _ => ignored(ENV_BUSY_STALL_AFTER_MS),
            }
        }
        if let Some(raw) = lookup(ENV_REWAKE_AFTER_MS) {
            match parse_ms(&raw) {
                Some(ms) if !ms.is_zero() => config.rewake_after = ms,
                _ => ignored(ENV_REWAKE_AFTER_MS),
            }
        }
        config
    }

    /// The wait after ring number `rings` (1-based) before the next one.
    pub fn delay_after(&self, rings: u32) -> Duration {
        let index = (rings.max(1) as usize - 1).min(self.schedule.len() - 1);
        self.schedule[index]
    }
}

fn parse_ms(raw: &str) -> Option<Duration> {
    raw.trim().parse::<u64>().ok().map(Duration::from_millis)
}

fn ignored(variable: &str) {
    warn!(
        variable,
        "ignoring a doorbell override that is not a valid number of milliseconds"
    );
}

/// What the doorbell knows about one agent generation on a tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub inbox: DoorbellFacts,
    /// The last hook-reported status is Idle, and the generation is fit to
    /// ring by the session's own rules (plan §1 of PRD #1666 S5).
    pub idle: bool,
    /// Something holds the ring this tick whatever the schedule: a paste is
    /// open, the deck may not type into the generation, its box is touched
    /// and no check can read it, its first ring is settling, its doorbell is
    /// suspended, or the agent did not take the deck's last Enter in this
    /// episode.
    pub held: bool,
    /// Issue #2385: the oldest queued message has waited past
    /// [`DoorbellConfig::rewake_after`] ([`RewakeClock`]), so a registered
    /// native component no longer holds the ring ([`ring_admitted`]).
    pub rewake: bool,
}

/// The doorbell's memory of one agent generation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bell {
    /// Rings since the queue last emptied.
    pub rings: u32,
    /// When the last ring finished.
    pub last_ring: Option<Instant>,
    /// The messages queued when the last ring was decided.
    pub covered: Vec<String>,
}

/// What the doorbell should do for one agent generation now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Ring for the message `id`: one transaction.
    Ring {
        id: String,
    },
}

impl Bell {
    /// Fold this tick's inbox state in: an empty queue restarts the
    /// schedule, and so does a queue none of whose messages the last ring
    /// covered. A ring is confirmed only once the agent has taken it, which
    /// can be after the agent fetched every message it named; mail that
    /// arrived since is not that ring's to re-ring on its schedule.
    pub fn observe(&mut self, facts: &Facts) {
        let queued = &facts.inbox.queued;
        if queued.is_empty() || !self.covered.iter().any(|id| queued.contains(id)) {
            self.rings = 0;
            self.last_ring = None;
            self.covered.clear();
        }
    }

    /// Record a ring that wrote into the pane, decided while `covered` was
    /// queued.
    pub fn rang(&mut self, now: Instant, covered: Vec<String>) {
        self.rings = self.rings.saturating_add(1);
        self.last_ring = Some(now);
        self.covered = covered;
    }

    /// Nothing left to remember: no schedule running.
    pub fn is_idle(&self) -> bool {
        self.rings == 0
    }
}

/// The policy. Call [`Bell::observe`] first.
pub fn decide(bell: &Bell, facts: &Facts, config: &DoorbellConfig, now: Instant) -> Action {
    if !facts.idle || facts.held {
        return Action::Nothing;
    }
    let due = bell
        .last_ring
        .is_none_or(|last| now >= last + config.delay_after(bell.rings));
    match facts.inbox.queued.first() {
        Some(id) if due && ring_admitted(&facts.inbox, config, now, facts.rewake) => {
            Action::Ring { id: id.clone() }
        }
        _ => Action::Nothing,
    }
}

/// [`ring_still_admitted`], or, with `rewake` (issue #2385: the oldest queued
/// message has waited past [`DoorbellConfig::rewake_after`]), the same with a
/// registered native component no longer counted. A component that keeps mail
/// queued that long is not taking it, whatever it is: its hand-over failed,
/// or what it handed never started a turn. An incompatible integration still
/// gets no ring, and an announcement or a batch handed to a once-waiter
/// within the arm grace still holds it, so a wake that is on its way is never
/// typed over (issue #2133).
pub fn ring_admitted(
    inbox: &DoorbellFacts,
    config: &DoorbellConfig,
    now: Instant,
    rewake: bool,
) -> bool {
    // Issue #2944: the person just interrupted the agent and may be about to
    // type; the message waits for them, up to the hold's end.
    if interrupt_holds(inbox, now) {
        return false;
    }
    if !rewake {
        return ring_still_admitted(inbox, config, now);
    }
    !inbox.blocked
        && inbox
            .native_announced_at
            .is_none_or(|at| now >= at + config.arm_grace)
}

/// Issue #2468: whether a message [`ring_admitted`] keeps from the doorbell is
/// left to an integration that takes it: not one that waits out the person's
/// interrupt, nor one whose integration the deck refuses.
fn integration_takes(inbox: &DoorbellFacts, now: Instant) -> bool {
    !inbox.blocked && !interrupt_holds(inbox, now)
}

/// Issue #2468: whether the agent took the deck's line. One that was typed and
/// withdrawn counts as a ring ([`ring_effect`]), but the agent never had it.
fn agent_took(outcome: RingOutcome) -> bool {
    outcome == RingOutcome::Txn(crate::doorbell_txn::Outcome::Submitted)
}

/// Issue #2468: why the last ring wrote nothing, and why the last check of the
/// box was refused.
type Verdicts = (Option<RingOutcome>, Option<&'static str>);

/// The verdicts behind `shown`, as the log keeps them: a line is due when they
/// differ from the `logged` ones, or when what is shown `changed`. While it has
/// not, a verdict that is missing is a try under way, which is no change.
fn verdicts_to_log(
    shown: Option<crate::inbox_display::WakeHold>,
    refused_try: Option<RingOutcome>,
    check_refused: Option<&'static str>,
    changed: bool,
    logged: Verdicts,
) -> Verdicts {
    use crate::inbox_display::WakeHold;
    let (ring, check) = match shown {
        Some(WakeHold::CannotCheck) => (None, check_refused),
        Some(WakeHold::AwaitingPrompt | WakeHold::NotWoken) => (refused_try, None),
        _ => (None, None),
    };
    if changed {
        (ring, check)
    } else {
        (ring.or(logged.0), check.or(logged.1))
    }
}

/// Issue #2944: whether an interrupt still holds the agent's messages back.
fn interrupt_holds(inbox: &DoorbellFacts, now: Instant) -> bool {
    inbox.interrupt_hold_until.is_some_and(|until| now < until)
}

/// Whether a native component leaves the doorbell to ring for this agent at
/// `now`: none is armed, and none announced `Native` within the last
/// [`DoorbellConfig::arm_grace`]. [`decide`] asks it, and a write asks it
/// again under the writer before each step of a ring, with the ring's own
/// message still queued, so a component that arms or announces, or a fetch
/// of that message, while the ring waits for the writer stops it.
pub fn ring_still_admitted(inbox: &DoorbellFacts, config: &DoorbellConfig, now: Instant) -> bool {
    // PRD #1666 §11: an incompatible integration gets no doorbell; its mail
    // waits queued under the card's notice.
    !inbox.blocked
        && !interrupt_holds(inbox, now)
        && inbox.armed == 0
        && inbox
            .native_announced_at
            .is_none_or(|at| now >= at + config.arm_grace)
}

/// PRD #1666 hardening H3: what a ring re-asks before admission and while
/// its transaction holds the pane's writer. The same admission
/// (`admission`, decided by the tick: nothing happened to the pane since)
/// and, for a ring, still no native component armed or inside the arm grace
/// of an announcement. Part 2 (`inbox/doorbell/031`): and the message the
/// ring names (`selected`) still queued for this generation, from a fresh
/// query each time. Issue #2385: a ring the tick decided past a registered
/// native component (`rewake`) is re-asked by the re-wake's rule
/// ([`ring_admitted`]); any other ring keeps the check that nothing is armed,
/// so a component that arms while it waits for the writer still stops it.
/// A ring decided on the busy admission (`past_busy`, issue #2385) re-asks
/// that admission ([`crate::state::AppState::doorbell_admission_past_busy`]):
/// the agent going idle, or anything else its cards present changing (the
/// busy card's activity included, so a report from a turn that started since
/// stops it), stops it until the next tick decides again.
///
/// Issue #2995: once the ring's first byte is written, an idle admission also
/// stands through changes that came only from the pane's output
/// ([`crate::state::AppState::doorbell_admission_holds_past_output`]): where a
/// Codex's status is read off its output, the echo of the ring's own line is
/// such a change. Only a ring of a wrapped Codex has the exception, whatever
/// an event in the pane says it is; a busy admission has none.
///
/// Part 3, round 5-wake (plan §2.3): the check never waits on the hub's lock.
/// The ring holds the writer, and the hub's holders can themselves wait on
/// other locks, so a blocking read could hold the writer past the
/// transaction's deadline, which bounds only what the check awaits. The hub
/// is read with [`crate::inbox_hub::InboxHub::try_doorbell_facts`]; while it is
/// contended the check sleeps and asks again, the app state included, until
/// it answers or the ring's own deadline gives up on it. No guard is held
/// across an await.
#[allow(clippy::too_many_arguments)]
pub(crate) fn ring_admission_check(
    state: SharedState,
    registry: Arc<AgentPtyRegistry>,
    pane: &str,
    agent: &str,
    config: &DoorbellConfig,
    selected: &str,
    admission: Option<crate::state::DoorbellAdmission>,
    rewake: bool,
    past_busy: bool,
) -> impl Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>> + Send + Sync + use<>
{
    let (pane, agent, selected) = (pane.to_string(), agent.to_string(), selected.to_string());
    let config = config.clone();
    // Taken here, before the ring has the writer: the check itself waits on no
    // registry lock.
    let doorbell = registry.wrapped_codex_doorbell(&pane, &agent);
    move || {
        let doorbell = doorbell.clone();
        let state = Arc::clone(&state);
        let registry = Arc::clone(&registry);
        let (pane, agent, selected) = (pane.clone(), agent.clone(), selected.clone());
        let config = config.clone();
        Box::pin(async move {
            loop {
                let (now, holds) = {
                    let state = state.read().await;
                    let now = if past_busy {
                        state.doorbell_admission_past_busy(&agent, &pane)
                    } else {
                        state.doorbell_admission(&agent, &pane)
                    };
                    let holds = admission.is_some_and(|decided| {
                        now.is_some_and(|now| decided.still_holds(&now))
                            // Read after the state: a change the ring's own
                            // echo made is only there once its byte was.
                            || (!past_busy
                                && doorbell
                                    .as_ref()
                                    .and_then(|doorbell| doorbell.ring_first_byte_at())
                                    .is_some_and(|first_byte| {
                                        state.doorbell_admission_holds_past_output(
                                            &decided, &agent, &pane, first_byte,
                                        )
                                    }))
                    });
                    (now, holds)
                };
                if !holds {
                    debug!(
                        target: "doorbell",
                        pane_id = %pane,
                        agent_id = %agent,
                        decided = ?admission,
                        ?now,
                        "doorbell still admitted? no: the pane's admission moved"
                    );
                    return false;
                }
                if let Some(facts) = registry.inbox().try_doorbell_facts(&pane, &agent) {
                    let queued = facts.queued.contains(&selected);
                    let still = ring_admitted(&facts, &config, Instant::now(), rewake);
                    if !(queued && still) {
                        debug!(
                        target: "doorbell",
                            pane_id = %pane,
                            agent_id = %agent,
                            queued,
                            blocked = facts.blocked,
                            armed = facts.armed,
                            native_announced = facts.native_announced_at.is_some(),
                            "doorbell still admitted? no: the inbox's facts"
                        );
                    }
                    return queued && still;
                }
                tokio::time::sleep(crate::doorbell_txn::SEAM_RETRY).await;
            }
        })
    }
}

/// PR #1735 fifth review (R5): whether an agent generation's waiting
/// messages have waited past [`DoorbellConfig::wake_stall_after`] with
/// nothing waking the agent for them.
///
/// The clock runs while messages are queued, no native component is armed
/// and the agent is not working — idle, in an error, or with no status at all
/// (a start dialog it never got past, an integration that never reported).
/// It starts again whenever the oldest queued message changes (something took
/// it), and stands still while the agent works, answers a question or is
/// blocked, which is waiting the user can already see. It is decided from
/// what the inbox and the agent report, not from why a ring was held, so it
/// covers every wake path: a doorbell that cannot ring (an unrecognised
/// composer, a draft left in the box), one rung and never answered, and a
/// native or turn-end hand-over that never came.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StallClock {
    oldest: Option<String>,
    since: Option<Instant>,
    raised: bool,
}

/// What [`StallClock::observe`] asks the inbox to record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallChange {
    Raise,
    Clear,
    Nothing,
}

impl StallClock {
    /// One tick: `oldest` is the oldest message queued for the agent,
    /// `waiting` whether nothing is working on the agent's side (no armed
    /// component, the agent not working). `overdue` (issue #2389) raises at
    /// once: a [`QuietClock`] already found the message waiting its own bound
    /// behind a busy status nothing refreshed, and `waiting` holds with it.
    pub fn observe(
        &mut self,
        oldest: Option<&str>,
        waiting: bool,
        overdue: bool,
        now: Instant,
        after: Duration,
    ) -> StallChange {
        let Some(oldest) = oldest else {
            let raised = self.raised;
            *self = Self::default();
            return if raised {
                StallChange::Clear
            } else {
                StallChange::Nothing
            };
        };
        let mut change = StallChange::Nothing;
        if self.oldest.as_deref() != Some(oldest) {
            self.oldest = Some(oldest.to_string());
            self.since = None;
            if std::mem::take(&mut self.raised) {
                change = StallChange::Clear;
            }
        }
        if !waiting {
            self.since = None;
            if std::mem::take(&mut self.raised) {
                change = StallChange::Clear;
            }
            return change;
        }
        let since = *self.since.get_or_insert(now);
        if !self.raised && (overdue || now >= since + after) {
            self.raised = true;
            return StallChange::Raise;
        }
        change
    }
}

/// Issue #2389: whether a message has waited past
/// [`DoorbellConfig::busy_stall_after`] for an agent whose status reads busy
/// while the agent sent the deck nothing.
///
/// A busy status explains waiting mail ([`status_explains_waiting`]) only
/// while something keeps it current. A turn whose end the deck never saw
/// (#2347 is one way) leaves it reading busy for good, and the doorbell rings
/// only an idle agent, so without this the mail waits silently. The clock
/// runs while messages are queued, no native component is armed or due, and
/// the status reads busy; it starts again when the oldest queued message
/// changes and whenever the agent's card takes a new frame (`activity`,
/// [`crate::state::CardActivity`]), so an agent that keeps using tools or
/// changing status never trips it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuietClock {
    oldest: Option<String>,
    activity: Option<crate::state::CardActivity>,
    since: Option<Instant>,
}

impl QuietClock {
    /// One tick: `oldest` is the oldest message queued for the agent, `busy`
    /// whether its status reads busy with nothing armed to take the message,
    /// and `activity` the newest frame its card took. Returns whether the
    /// message has waited `after` since the later of its turn as the oldest
    /// and the agent's last frame.
    pub fn observe(
        &mut self,
        oldest: Option<&str>,
        busy: bool,
        activity: Option<crate::state::CardActivity>,
        now: Instant,
        after: Duration,
    ) -> bool {
        let Some(oldest) = oldest.filter(|_| busy) else {
            *self = Self::default();
            return false;
        };
        if self.oldest.as_deref() != Some(oldest) || self.activity != activity {
            self.oldest = Some(oldest.to_string());
            self.activity = activity;
            self.since = Some(now);
        }
        self.since.is_some_and(|since| now >= since + after)
    }
}

/// Issue #2385: whether the oldest message queued for an agent generation has
/// been its oldest for [`DoorbellConfig::rewake_after`].
///
/// The recovery for a wake that never came, whatever its cause. The clock
/// reads only the queue, not the agent's status or what is registered to take
/// the mail: it starts when a message becomes the oldest queued one and starts
/// again when that changes (something took it), so an agent that keeps taking
/// its mail never trips it. What tripping it allows is narrow:
/// [`ring_admitted`] stops counting a registered native component, so the
/// doorbell may ring, and the wake shows as stalled. Every other condition of
/// a ring still applies: the agent reads Idle, nothing holds it, and the
/// transaction proves an empty composer before it types and re-asks that the
/// message is still queued under the writer, so a re-wake types only into an
/// agent the deck reads as idle and only for mail nothing took meanwhile. The
/// line carries no content: it names a message and asks the agent to fetch,
/// and the fetch is handed what the receipt engine still holds for the agent,
/// by the same rules as any other fetch, so a component that takes the mail
/// first leaves the fetch nothing of it to hand over again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RewakeClock {
    oldest: Option<String>,
    since: Option<Instant>,
}

impl RewakeClock {
    /// One tick: `oldest` is the oldest message queued for the agent. Returns
    /// whether it has been the oldest for `after`.
    pub fn observe(&mut self, oldest: Option<&str>, now: Instant, after: Duration) -> bool {
        let Some(oldest) = oldest else {
            *self = Self::default();
            return false;
        };
        if self.oldest.as_deref() != Some(oldest) {
            self.oldest = Some(oldest.to_string());
            self.since = Some(now);
        }
        self.since.is_some_and(|since| now >= since + after)
    }
}

/// PRD #1666 part 3, round 5-wake (plan §5.1): what the doorbell's hold reason
/// for one agent generation is decided from on a tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HoldFacts {
    /// Messages are queued for the generation.
    pub queued: bool,
    /// A native component is armed or inside its arm grace, or an
    /// integration notice owns the card ([`ring_still_admitted`] says no).
    pub receiver: bool,
    /// The agent reports a status other than Idle and waiting for input:
    /// working, compacting, blocked, an error, or none yet.
    pub working: bool,
    /// The generation's first ring waits out its settle window (plan §4.4).
    pub settling: bool,
    /// The agent reports it waits for input (a dialog, a permission prompt).
    pub waiting_for_input: bool,
    /// A paste into the pane has not finished.
    pub paste_open: bool,
    /// PRD #1666 part 3 (Q35-21): the pane's box is touched and the deck
    /// checks it: a check is on its way, or the last one read it non-empty.
    pub draft: bool,
    /// PRD #1666 part 3 (Q35-21): the pane's box is touched and the deck
    /// can't check it now, with the reason that says what still delivers
    /// the message (`cannot_type`, `needs_fetch`) or that no check can run
    /// (`cannot_check`). Also `needs_fetch` for an agent that runs without
    /// the deck's hooks, which a ring alone does not hand it.
    pub unchecked: Option<crate::inbox_display::WakeHold>,
    /// The deck may not type into the generation: its activation, its
    /// input-mode evidence, its spent attempt numbers or a missing submit
    /// route says no, or, for the deck's own line alone, a Codex key binding
    /// or a line that can't go in as a paste, with this clause.
    pub cannot_type: Option<&'static str>,
    /// The doorbell's last try found no screen it could type into (its
    /// composer not shown empty and ready, a dialog, a layout edge), or the
    /// pane's screen is not Clean.
    pub unrecognised: bool,
    /// The agent did not take the deck's last Enter in this episode.
    pub not_taken: bool,
    /// How many of the agent's turns have ended in the pane.
    pub turns: u64,
    /// Issue #2389: the agent's status reads busy, and the oldest message has
    /// waited past the busy bound with the agent sending nothing
    /// ([`QuietClock`]).
    pub silent: bool,
    /// Issue #2385: the doorbell passes over a registered native component,
    /// its mail queued past the re-wake bound ([`RewakeClock`]). The wake
    /// shows as stalled at once, so the reason in front of the doorbell does
    /// too, rather than after a further stall window.
    pub passed_over: bool,
}

/// What a hold does to its episode's clock ([`HoldEpisode`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldClock {
    /// Nothing is queued: the episode ends.
    Reset,
    /// Something the user can already see explains the wait.
    Paused,
    Runs,
}

/// PRD #1666 part 3, round 5-wake (plan §5.1): the obstacle in front of the
/// doorbell, as the reason a card would show and what it does to the
/// episode's clock. The first row that holds wins: nothing queued; the agent
/// reading busy with nothing from it past the busy bound (`no_activity`, issue
/// #2389, shown at once with the clock stopped); a native
/// component armed or due, or an integration notice on the card; the agent
/// working; the first ring settling, unless the box was touched and can't be
/// checked, since the settle window may then never end; the agent waiting for input
/// (`awaiting_prompt`); an open paste (`paste_open`); a touched box the deck
/// checks and has not read empty (`possible_draft`), or one it can't check
/// (its reason: `cannot_type`, `needs_fetch` or `cannot_check`); a generation
/// the deck may not type into (`cannot_type`); the last try finding no screen to type into, or a screen
/// that is not Clean (`awaiting_prompt`); an Enter the agent did not take
/// (`not_taken`); otherwise no reason, the clock running. A suspended
/// doorbell's reason (`uncertain_input`, `dialog_during_ring`) is the
/// publisher's, from the generation's latch cell, and shows over this one.
pub fn obstacle(facts: &HoldFacts) -> (Option<crate::inbox_display::WakeHold>, HoldClock) {
    use crate::inbox_display::WakeHold;
    if !facts.queued {
        (None, HoldClock::Reset)
    } else if facts.silent {
        // Issue #2389: shown at once, its own bound already passed; the
        // agent reads busy, so the episode's clock stands still.
        (Some(WakeHold::NoActivity), HoldClock::Paused)
    } else if facts.receiver || facts.working || (facts.settling && facts.unchecked.is_none()) {
        (None, HoldClock::Paused)
    } else if facts.waiting_for_input {
        (Some(WakeHold::AwaitingPrompt), HoldClock::Runs)
    } else if facts.paste_open {
        (Some(WakeHold::PasteOpen), HoldClock::Runs)
    } else if facts.draft {
        (Some(WakeHold::PossibleDraft), HoldClock::Runs)
    } else if let Some(hold) = facts.unchecked {
        (Some(hold), HoldClock::Runs)
    } else if facts.cannot_type.is_some() {
        (Some(WakeHold::CannotType), HoldClock::Runs)
    } else if facts.unrecognised {
        (Some(WakeHold::AwaitingPrompt), HoldClock::Runs)
    } else if facts.not_taken {
        (Some(WakeHold::NotTaken), HoldClock::Runs)
    } else {
        (None, HoldClock::Runs)
    }
}

/// PRD #1666 part 3, round 5-wake (plan §5.1): one hold episode of an agent
/// generation, and the reason it last published. An episode ends when the
/// queue empties or one of the agent's turns ends; a new generation has its
/// own. Its clock counts only the time the obstacle lets it run, so busy time
/// is excluded, and a reason is published once that passes the stall window;
/// a reason that changes inside the episode replaces the published one
/// without restarting the clock, and taking one of several queued messages
/// leaves the episode running.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldEpisode {
    turns: Option<u64>,
    ran: Duration,
    running_since: Option<Instant>,
    published: Option<crate::inbox_display::WakeHold>,
}

impl HoldEpisode {
    /// One tick. Returns the reason to publish when it differs from the one
    /// published last (`Some(None)` clears it).
    pub fn observe(
        &mut self,
        facts: &HoldFacts,
        now: Instant,
        after: Duration,
    ) -> Option<Option<crate::inbox_display::WakeHold>> {
        let (reason, clock) = obstacle(facts);
        if clock == HoldClock::Reset || self.turns.is_some_and(|turns| turns != facts.turns) {
            self.ran = Duration::ZERO;
            self.running_since = None;
        }
        self.turns = Some(facts.turns);
        if clock == HoldClock::Runs {
            self.running_since.get_or_insert(now);
        } else if let Some(since) = self.running_since.take() {
            self.ran += now.saturating_duration_since(since);
        }
        let elapsed = self.ran
            + self
                .running_since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since));
        let shown = if facts.silent || facts.passed_over || elapsed >= after {
            reason
        } else {
            None
        };
        if shown == self.published {
            return None;
        }
        self.published = shown;
        Some(shown)
    }
}

/// PRD #1666 part 3, round 5-wake: whether the doorbell's last try found no
/// screen it could type into, after a ring that ended in `outcome`: a try
/// whose admission frame showed no empty ready composer, a dialog or a layout
/// edge, or that found an agent it must paste to without bracketed paste on,
/// holds as `awaiting_prompt` until a ring writes, and one that wrote
/// nothing for another reason leaves it as it was (`before`).
fn unrecognised_after(outcome: RingOutcome, before: bool) -> bool {
    use crate::doorbell_txn::{NotTyped, Outcome};
    match outcome {
        RingOutcome::Txn(Outcome::NothingWritten(
            NotTyped::AwaitingPrompt
            | NotTyped::Dialog(_)
            | NotTyped::Layout
            | NotTyped::PasteModeOff,
        )) => true,
        RingOutcome::Txn(
            Outcome::Submitted | Outcome::Withdrawn | Outcome::Unresolved(_) | Outcome::Retired,
        ) => false,
        RingOutcome::Txn(Outcome::NothingWritten(_))
        | RingOutcome::NotOwner
        | RingOutcome::NotReading
        | RingOutcome::Suspended => before,
    }
}

/// Issue #2468: the screen a ring that ended in `outcome` refused, for the
/// outcomes [`unrecognised_after`] holds on.
fn screen_refused(outcome: RingOutcome) -> Option<crate::inbox_display::HoldCause> {
    use crate::doorbell_txn::{NotTyped, Outcome};
    use crate::inbox_display::HoldCause;
    let RingOutcome::Txn(Outcome::NothingWritten(why)) = outcome else {
        return None;
    };
    match why {
        NotTyped::AwaitingPrompt => Some(HoldCause::ScreenNotReady),
        NotTyped::Dialog(_) => Some(HoldCause::ScreenDialog),
        NotTyped::Layout => Some(HoldCause::ScreenChanged),
        NotTyped::PasteModeOff => Some(HoldCause::PasteModeOff),
        _ => None,
    }
}

/// Issue #2468: what a tick found in front of an agent generation's waiting
/// messages, from which [`WhyHeld::cause`] names the cause shown beside a
/// hold. Decides nothing about a ring.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WhyHeld {
    /// PRD #2662: the deck can't reach the agent's sandbox now
    /// ([`AgentPtyRegistry::sandbox_hold`]).
    sandbox: Option<crate::inbox_display::HoldCause>,
    /// The clause the deck may not type into the generation for
    /// ([`HoldFacts::cannot_type`]).
    clause: Option<&'static str>,
    /// The agent itself reports that it waits for input.
    waiting_for_input: bool,
    /// The screen the last try refused.
    screen: Option<crate::inbox_display::HoldCause>,
    /// The deck could not start a check of the input box.
    check_refused: bool,
    /// The last check of the input box failed.
    check_failing: bool,
    /// The deck reads a status for the agent.
    has_status: bool,
    /// That status is an error.
    errored: bool,
    /// The pane takes live input.
    live: bool,
    /// A message the user sent from the deck is still to be typed.
    behind_press: bool,
    after_dialog: bool,
    settling: bool,
    /// The agent has shown that it takes input.
    ready: bool,
    /// The agent's own integration is to take the message.
    receiver: bool,
    /// The last try typed nothing.
    try_failed: bool,
    /// The agent took the deck's line for a message that is still queued.
    rang: bool,
}

impl WhyHeld {
    /// The cause to show beside `hold`, or `None` when the hold's own words
    /// say all the deck knows.
    fn cause(
        &self,
        hold: crate::inbox_display::WakeHold,
    ) -> Option<crate::inbox_display::HoldCause> {
        use crate::inbox_display::{HoldCause, WakeHold};
        match hold {
            WakeHold::CannotType => match self.clause {
                Some(clause) => HoldCause::of_clause(clause),
                // No clause: the box was touched and no check can read it.
                None => Some(HoldCause::BoxNotChecked),
            },
            WakeHold::AwaitingPrompt if self.waiting_for_input => None,
            WakeHold::AwaitingPrompt => Some(self.screen.unwrap_or(HoldCause::ScreenChanged)),
            // A refusal is forgotten once a check is written, so one still
            // held came after the last check that ran.
            WakeHold::CannotCheck if self.check_refused => Some(HoldCause::CheckRefused),
            WakeHold::CannotCheck if self.check_failing => Some(HoldCause::CheckFailing),
            WakeHold::NotWoken if self.sandbox.is_some() => self.sandbox,
            WakeHold::NotWoken => [
                (self.errored, HoldCause::AgentError),
                (!self.live, HoldCause::NoLiveTerminal),
                (self.behind_press, HoldCause::PressFirst),
                (self.after_dialog, HoldCause::AfterDialog),
                (self.settling, HoldCause::Settling),
                (!self.has_status || !self.ready, HoldCause::NotReported),
                (self.receiver, HoldCause::IntegrationWaiting),
                (self.try_failed, HoldCause::TryFailed),
                (self.rang, HoldCause::Unanswered),
            ]
            .into_iter()
            .find_map(|(holds, cause)| holds.then_some(cause)),
            _ => None,
        }
    }
}

/// The shortest time a settle window must hold before it is named as why
/// nothing woke the agent: far longer than any window lasts once the deck has
/// seen the agent's empty box, and it has no end while the deck never does.
const SETTLE_STUCK: Duration = Duration::from_secs(30);

/// Whether a stalled wake with no hold in front of it is shown as
/// [`crate::inbox_display::WakeHold::NotWoken`]. A settle window pauses the
/// hold clock, so inside an ordinary one nothing is shown.
fn not_woken(stalled: bool, settling_for: Option<Duration>, stall_after: Duration) -> bool {
    stalled && settling_for.is_none_or(|held| held >= stall_after.max(SETTLE_STUCK))
}

/// The hold told to the inbox: the episode's (`published`), or for a wake that
/// stalled with none in front of it (`not_woken`)
/// [`crate::inbox_display::WakeHold::NotWoken`]. PRD #2662: while the deck
/// can't reach the agent's sandbox, `NotWoken` with that as its cause takes the
/// place of either, and waits for the same window (`stalled`): what the deck
/// last read of the agent's terminal explains nothing then, and no prompt
/// reaches the agent before it is back.
fn shown_hold(
    published: Option<crate::inbox_display::WakeHold>,
    out_of_reach: bool,
    stalled: bool,
    not_woken: bool,
) -> Option<crate::inbox_display::WakeHold> {
    use crate::inbox_display::WakeHold;
    if out_of_reach {
        return (published.is_some() || stalled).then_some(WakeHold::NotWoken);
    }
    published.or(not_woken.then_some(WakeHold::NotWoken))
}

/// How long after each Enter the agent did not take the doorbell may ring
/// again. An empty box does not prove that the agent did not submit the line,
/// and a Codex on a loaded machine reported one 9 s after its ring (measured
/// on Windows, 2026-12-27), so the first wait is well above that. A second
/// notice of a message hands nothing over twice: only a fetch does.
const NOT_TAKEN_RETRIES: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(120)];

/// An Enter of the deck's that the agent did not take, the line withdrawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NotTaken {
    /// The agent's turn count then: its next turn ends the hold.
    turns: u64,
    at: Instant,
    /// How many rings have been let through since the first one.
    retries: usize,
}

impl NotTaken {
    /// The one that follows `before` in the same hold, or the first.
    fn after(before: Option<NotTaken>, turns: u64, at: Instant) -> Self {
        NotTaken {
            turns,
            at,
            retries: before.map_or(0, |before| before.retries + 1),
        }
    }

    /// Whether it still keeps the doorbell from ringing at `now`: for good
    /// once [`NOT_TAKEN_RETRIES`] is spent.
    fn holds(&self, now: Instant) -> bool {
        NOT_TAKEN_RETRIES
            .get(self.retries)
            .is_none_or(|wait| now < self.at + *wait)
    }
}

/// What a ring's report does to its generation's bell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RingEffect {
    /// It wrote into the pane: the schedule moves on, and the ring counts.
    pub(crate) rang: bool,
    /// The agent did not take its Enter ([`NotTaken`]).
    pub(crate) not_taken: bool,
}

/// What a ring that ended in `outcome` does (plan §5.1): a transaction that
/// wrote counts as a ring, whatever it ended in; one that wrote nothing,
/// a token draw that found none free included, is no ring and leaves the
/// hold as it was; a withdrawal after an Enter reached the pane is an Enter
/// the agent did not take.
pub(crate) fn ring_effect(outcome: RingOutcome, cr_reached: bool) -> RingEffect {
    use crate::doorbell_txn::Outcome;
    match outcome {
        RingOutcome::Txn(Outcome::Submitted | Outcome::Unresolved(_)) => RingEffect {
            rang: true,
            not_taken: false,
        },
        RingOutcome::Txn(Outcome::Withdrawn) => RingEffect {
            rang: true,
            not_taken: cr_reached,
        },
        RingOutcome::Txn(Outcome::NothingWritten(_) | Outcome::Retired)
        | RingOutcome::NotOwner
        | RingOutcome::NotReading
        | RingOutcome::Suspended => RingEffect {
            rang: false,
            not_taken: false,
        },
    }
}

/// Whether an agent in `status` is doing something the user can already see,
/// so its messages waiting is not a stalled wake: working, compacting,
/// waiting on the user's answer, or blocked by a usage limit. Not Idle, and
/// not Waiting (issue #1757): a Waiting agent's prompt is free as an Idle one's
/// is, so messages sitting unread beside it are a stalled wake.
fn status_explains_waiting(status: Option<&crate::state::SessionStatus>) -> bool {
    use crate::state::SessionStatus;
    matches!(
        status,
        Some(
            SessionStatus::Thinking
                | SessionStatus::Working
                | SessionStatus::Compacting
                | SessionStatus::WaitingForInput
                | SessionStatus::Blocked
        )
    )
}

/// Issue #2389: whether `status` says the agent is in a turn — thinking,
/// working or compacting — the readings a missed turn end can leave behind.
/// Not waiting on the user (WaitingForInput, Blocked), which the card already
/// shows as needing them.
fn status_reads_busy(status: Option<&crate::state::SessionStatus>) -> bool {
    use crate::state::SessionStatus;
    matches!(
        status,
        Some(SessionStatus::Thinking | SessionStatus::Working | SessionStatus::Compacting)
    )
}

/// Issue #2385: the admission a tick rings on, and whether it is the busy
/// one. An idle admission ([`crate::state::AppState::doorbell_admission`])
/// when there is one; otherwise the busy admission
/// ([`crate::state::AppState::doorbell_admission_past_busy`]) once the busy
/// bound has tripped (`silent`, [`QuietClock`]); otherwise none, and the
/// doorbell does not ring.
pub(crate) fn ring_admission(
    idle: Option<crate::state::DoorbellAdmission>,
    busy: Option<crate::state::DoorbellAdmission>,
    silent: bool,
) -> (Option<crate::state::DoorbellAdmission>, bool) {
    match (idle, busy) {
        (Some(idle), _) => (Some(idle), false),
        (None, Some(busy)) if silent => (Some(busy), true),
        _ => (None, false),
    }
}

type AgentKey = (String, String);

/// E2E interleave fixture, configured below HOME by the isolated harness.
/// Directory checks assume a trusted fixture filesystem, including marker leaves.
/// The caller holds neither the app-state nor inbox-hub lock while parked.
#[cfg(feature = "e2e")]
pub(crate) async fn pause_rering_for_test(pane: &str, phase: &str) {
    // `*` pauses whichever pane gets there first, for a fixture that cannot
    // know its pane's id before the daemon starts.
    if !matches!(
        std::env::var("DOT_AGENT_DECK_TEST_DOORBELL_PAUSE_PANE").as_deref(),
        Ok(paused) if paused == pane || paused == "*"
    ) {
        return;
    }
    let Some(root) = test_control_root() else {
        return;
    };
    if std::fs::remove_file(root.join(format!("{phase}.armed"))).is_err() {
        return;
    }
    std::fs::write(root.join(format!("{phase}.reached")), b"").expect("report ring barrier");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !root.join(format!("{phase}.release")).exists() {
        if tokio::time::Instant::now() >= deadline {
            std::fs::write(root.join(format!("{phase}.timed-out")), b"barrier timeout")
                .expect("report barrier timeout");
            panic!("doorbell test barrier {phase} timed out after 8s for pane {pane}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[cfg(feature = "e2e")]
fn test_control_root() -> Option<std::path::PathBuf> {
    test_control_dir("DOT_AGENT_DECK_TEST_DOORBELL_PAUSE_DIR")
}

/// The test-control directory the environment variable `var` names, one
/// component under HOME, created if missing. Also read by the work-done seams
/// (`crate::task_completion::e2e_seams`).
#[cfg(feature = "e2e")]
pub(crate) fn test_control_dir(var: &str) -> Option<std::path::PathBuf> {
    let root = std::env::var_os(var)?;
    let root = std::path::PathBuf::from(root);
    // Check the configured directory under HOME. The harness supplies a private
    // HOME and trusted marker leaves; this is not a no-follow filesystem boundary.
    if root.components().count() != 1
        || !matches!(
            root.components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return None;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").expect("fixture HOME"));
    control_dir_under(&home, &root)
}

/// `home/name`, created if missing. Split out of [`test_control_dir`] so a
/// test can hand it a directory in the state the umask race leaves.
#[cfg(feature = "e2e")]
fn control_dir_under(home: &std::path::Path, name: &std::path::Path) -> Option<std::path::PathBuf> {
    let root = home.join(name);
    std::fs::create_dir_all(&root).ok()?;
    // A daemon's socket binding can set the process umask to `0o177` for a
    // moment (always before issue #2734, and in `bind_owner_only`'s fallback
    // since), so whichever thread created this directory may have left it at
    // `0o600`, with no search bit. A mode set with chmod is not filtered by
    // the umask, so restate it on every call.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    let canonical = root.canonicalize().ok()?;
    if !canonical.starts_with(home.canonicalize().expect("fixture HOME exists")) {
        return None;
    }
    Some(root)
}

/// Append-only observations, enabled by fixture configuration under HOME.
#[cfg(feature = "e2e")]
pub(crate) fn record_for_test(event: &str) {
    use std::io::Write;
    if let Some(root) = test_control_root() {
        // A seam that cannot record must not take the daemon under test down
        // with it: the test then fails on the observation it waits for, which
        // names the seam, instead of on an attach EOF (#2280).
        let written = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("observations"))
            .and_then(|mut file| writeln!(file, "{event}"));
        if let Err(error) = written {
            tracing::error!(%error, event, "could not record a test observation");
        }
    }
}

#[derive(Default)]
struct Slot {
    bell: Bell,
    /// A ring for this agent is in flight.
    busy: bool,
    /// PR #1735 fifth review (R5).
    stall: StallClock,
    /// Issue #2389.
    quiet: QuietClock,
    /// Issue #2385.
    rewake: RewakeClock,
    /// PRD #1666 part 3, round 5-wake.
    hold: HoldEpisode,
    /// The hold and its detail last told to the inbox ([`WhyHeld`]).
    told: (
        Option<crate::inbox_display::WakeHold>,
        Option<crate::inbox_display::HoldDetail>,
    ),
    /// Since when the start-up or after-dialog window has held, without a
    /// break ([`not_woken`]).
    settling_since: Option<Instant>,
    /// Issue #2468: what the last ring that typed nothing ended in, until one
    /// types or the queue empties.
    refused_try: Option<RingOutcome>,
    /// Issue #2468: the first message the agent took a line of the deck's for,
    /// and when, while it is still queued.
    submitted: Option<(String, Instant)>,
    /// Issue #2468: the last verdicts written to the log beside `told`.
    logged: Verdicts,
    /// Issue #2468: the screen [`Self::unrecognised`] was set for.
    refused_screen: Option<crate::inbox_display::HoldCause>,
    /// The last ring found no screen it could type into, and none has written
    /// since.
    unrecognised: bool,
    /// The agent did not take the deck's Enter: no more rings until a turn
    /// ends or the queue empties (plan §5.1, Q9), but for the few
    /// [`NotTaken::holds`] lets through.
    not_taken: Option<NotTaken>,
    /// The turn count, and the count of layout edges no nudge made, this
    /// episode's evidence-refresh nudge was sent at.
    nudged: Option<(u64, u64)>,
}

// Test-only cancellation cleanup: a seam timeout/panic must not strand a
// logical busy slot, even when it unwinds while holding the pane writer.
#[cfg(feature = "e2e")]
struct TestBusyGuard {
    slots: Arc<Mutex<HashMap<AgentKey, Slot>>>,
    key: Option<AgentKey>,
}

#[cfg(feature = "e2e")]
impl Drop for TestBusyGuard {
    fn drop(&mut self) {
        let Some(key) = self.key.take() else {
            return;
        };
        if let Some(slot) = self
            .slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(&key)
        {
            slot.busy = false;
        }
    }
}

/// Run the doorbell for as long as the returned task lives.
pub fn spawn(
    registry: Arc<AgentPtyRegistry>,
    state: SharedState,
    config: DoorbellConfig,
) -> tokio::task::JoinHandle<()> {
    let slots: Arc<Mutex<HashMap<AgentKey, Slot>>> = Arc::default();
    tokio::spawn(async move {
        #[cfg(feature = "e2e")]
        let clock_origin = Instant::now();
        let mut tick = tokio::time::interval(config.tick);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            #[cfg(feature = "e2e")]
            let now = Instant::now();
            // Advance policy age without sleeping. With e2e enabled, a
            // configured daemon reads this trusted fixture file.
            #[cfg(feature = "e2e")]
            let clock_step = test_control_root().and_then(|root| {
                let ms = std::fs::read_to_string(root.join("clock-ms"))
                    .ok()?
                    .parse::<u64>()
                    .ok()?;
                Some((root, ms))
            });
            #[cfg(feature = "e2e")]
            let now = clock_step
                .as_ref()
                .map_or(now, |(_, ms)| clock_origin + Duration::from_millis(*ms));
            #[cfg(feature = "e2e")]
            run_tick(&registry, &state, &config, &slots, now).await;
            #[cfg(not(feature = "e2e"))]
            run_tick(&registry, &state, &config, &slots).await;
            #[cfg(feature = "e2e")]
            if let Some((root, ms)) = clock_step {
                // Stop scheduling this controlled step while its attempts are
                // in flight. In particular, a writer-only readiness guard may
                // withhold every attempt; let that child finish before acking,
                // including on a one-worker runtime.
                while slots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .any(|slot| slot.busy)
                {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                std::fs::write(root.join("clock-observed"), ms.to_string())
                    .expect("report completed policy tick");
            }
        }
    })
}

async fn run_tick(
    registry: &Arc<AgentPtyRegistry>,
    state: &SharedState,
    config: &DoorbellConfig,
    slots: &Arc<Mutex<HashMap<AgentKey, Slot>>>,
    #[cfg(feature = "e2e")] now: Instant,
) {
    let hub = registry.inbox();
    // Every agent generation with queued messages, every one with a typed
    // press that waits (for its screen only: the press is typed by its own
    // driver), plus every one the doorbell still remembers. Only the pane's
    // LIVE agent counts: a predecessor's messages never ring in its
    // replacement.
    let mut keys: Vec<AgentKey> = Vec::new();
    for pane in hub.panes_with_queued() {
        if let Some(agent) = registry.pane_current_agent_id(&pane) {
            // PRD #2662 M4: work waits for it, so a sleeping agent wakes.
            // Nothing for an agent that is awake or cannot sleep.
            registry.wake_agent_for_delivery(&pane, &agent);
            keys.push((pane, agent));
        }
    }
    for (pane, agent) in registry.typed_deliveries().open_generations() {
        if registry.pane_current_agent_id(&pane).as_deref() == Some(agent.as_str()) {
            registry.wake_agent_for_delivery(&pane, &agent);
        }
    }
    let presses: Vec<AgentKey> = registry.typed_deliveries().awaiting_screen();
    for key in &presses {
        if !keys.contains(key)
            && registry.pane_current_agent_id(&key.0).as_deref() == Some(key.1.as_str())
        {
            keys.push(key.clone());
        }
    }
    {
        let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
        slots.retain(|(pane, agent), slot| {
            slot.busy || registry.pane_current_agent_id(pane).as_deref() == Some(agent.as_str())
        });
        for key in slots.keys() {
            if !keys.contains(key) {
                keys.push(key.clone());
            }
        }
    }
    if keys.is_empty() {
        return;
    }
    // PRD #1666 S5: a pane whose session declared it cannot take input
    // (history-only or view-only) is never rung, whatever its status says —
    // the line would land in no live conversation. Part 2: and whether the
    // generation's own hooks have reported, which says whether its prompt
    // hook reports its prompts (the hook route of plan §1.4).
    type Admission = (
        Option<crate::state::DoorbellAdmission>,
        Option<crate::state::DoorbellAdmission>,
        bool,
        Option<(crate::state::SessionStatus, crate::state::CardActivity)>,
        bool,
        bool,
    );
    let admissions: Vec<Admission> = {
        let state = state.read().await;
        keys.iter()
            .map(|(pane, agent)| {
                let hooked = !matches!(
                    state.doorbell_readiness(agent, pane).0,
                    crate::state::ReadinessLevel::Unproven
                );
                (
                    state.doorbell_admission(agent, pane),
                    // Issue #2385: rung on only past the busy bound.
                    state.doorbell_admission_past_busy(agent, pane),
                    hooked,
                    state.agent_status_and_activity(agent, pane),
                    state.doorbell_hooks_off(agent, pane),
                    // Issue #2468: for the reason shown, not for the ring,
                    // whose admission already asks it.
                    state.pane_writable(pane) == crate::event::Writable::Live,
                )
            })
            .collect()
    };
    #[cfg(not(feature = "e2e"))]
    let now = Instant::now();
    for ((pane, agent), (admission, busy_admission, hooked, live, hooks_off, writable)) in
        keys.into_iter().zip(admissions)
    {
        let (status, activity) = live.map_or((None, None), |(status, at)| (Some(status), Some(at)));
        let explained = status_explains_waiting(status.as_ref());
        let input = registry.pane_input_hold(&pane, &agent);
        let inbox = hub.doorbell_facts(&pane, &agent);
        // Issue #2385: mail queued past the re-wake bound is no longer left to
        // a registered native component.
        let rewake = slots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry((pane.clone(), agent.clone()))
            .or_default()
            .rewake
            .observe(
                inbox.queued.first().map(String::as_str),
                now,
                config.rewake_after,
            );
        let receiver = !ring_admitted(&inbox, config, now, rewake);
        // A registered component the re-wake no longer counts: the mail is
        // queued beside it, so the wake has stalled, and the card says so.
        let passed_over = rewake && inbox.armed > 0 && !receiver;
        let queued = !inbox.queued.is_empty();
        // PR #2918: a typed press that waits needs the same screen a ring
        // does, so the evidence-refresh nudge below is its too.
        let press = presses.iter().any(|(p, a)| *p == pane && *a == agent);
        // Only asked while mail waits and nothing else takes it, or a press
        // waits: each reads the generation's activation and evidence.
        let wanted = (queued && !receiver) || press;
        let refused = wanted
            .then(|| registry.doorbell_refusal(&pane, &agent, hooked))
            .flatten();
        // Issues #2955, #2956: what holds the deck's own line and not a
        // press, so it is kept out of `refused`, which holds both.
        let ring_refused = (queued && !receiver && refused.is_none())
            .then(|| inbox.queued.first())
            .flatten()
            .and_then(|message| registry.doorbell_ring_refusal(&pane, &agent, message));
        // Q28: an agent whose first own hook comes with its first prompt may
        // be rung on its own measured proof before it reports.
        let ready = hooked
            || (wanted && refused.is_none() && registry.doorbell_ready_before_hooks(&pane, &agent));
        let looks = wanted && refused.is_none();
        // PRD #2905: after a Codex dialog the doorbell waits as it does in
        // the settle window, so neither a box check nor a ring is admitted
        // on the composer Codex draws for a moment before its hooks browser.
        // Read on every tick that looks, so each frame it reads is noted.
        let after_dialog = looks && registry.doorbell_after_dialog(&pane, &agent, hooked);
        let settling = looks && (registry.doorbell_settling(&pane, &agent, hooked) || after_dialog);
        let suspended = registry.doorbell_suspended(&agent);
        // What an attempt that gave up left in the box is taken back once the
        // agent shows it, so no part of the deck's line stays there, and the
        // doorbell can ring again.
        if suspended
            && admission.is_some()
            && !input.paste_open
            && registry.doorbell_take_back_due(&pane, &agent, hooked)
        {
            let free = {
                let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
                let slot = slots.entry((pane.clone(), agent.clone())).or_default();
                !std::mem::replace(&mut slot.busy, true)
            };
            if free {
                let registry = Arc::clone(registry);
                let slots = Arc::clone(slots);
                tokio::spawn(async move {
                    registry.take_back_left_line(&pane, &agent, hooked).await;
                    let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(slot) = slots.get_mut(&(pane, agent)) {
                        slot.busy = false;
                    }
                });
            }
            continue;
        }
        let dirty =
            (queued || press) && refused.is_none() && registry.doorbell_evidence_dirty(&agent);
        // PRD #1666 part 3 (Q35-18b, O1): the nudge waits until the agent's
        // own redraw is due by its generation's query-wait estimate. That
        // estimate is real time, so it is read against the real clock even
        // where an e2e build's policy clock runs ahead.
        let due = dirty && registry.doorbell_nudge_due(&agent, Instant::now());
        let outside_edges = registry.doorbell_outside_edges(&agent);
        let (action, nudge, rering, admission, past_busy) = {
            let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
            let slot = slots.entry((pane.clone(), agent.clone())).or_default();
            // Issue #2389: a busy status nothing has refreshed for the busy
            // bound no longer explains the wait.
            let silent = slot.quiet.observe(
                inbox.queued.first().map(String::as_str),
                !receiver && status_reads_busy(status.as_ref()),
                activity,
                now,
                config.busy_stall_after,
            );
            let waiting = (inbox.armed == 0 || passed_over) && (!explained || silent);
            // Issue #2385: a busy status nothing refreshed past the busy
            // bound no longer keeps the doorbell from ringing either; the
            // ring still needs the empty ready composer on screen.
            // A busy card's screen that still shows its turn running is no
            // stale status, however long nothing refreshed it. Read only once
            // the bound has tripped, and only at the tick: a turn that starts
            // after this reports through its hooks, which moves the card's
            // activity and voids the admission before a byte is written.
            let turn_running = silent
                && admission.is_none()
                && busy_admission.is_some()
                && registry.doorbell_turn_running_on_screen(&pane, &agent);
            let (admission, past_busy) =
                ring_admission(admission, busy_admission.filter(|_| !turn_running), silent);
            match slot.stall.observe(
                inbox.queued.first().map(String::as_str),
                waiting,
                silent || passed_over,
                now,
                config.wake_stall_after,
            ) {
                StallChange::Raise => hub.set_wake_stalled(&pane, &agent, true),
                StallChange::Clear => hub.set_wake_stalled(&pane, &agent, false),
                StallChange::Nothing => {}
            }
            // An episode ends when the queue empties or a turn ends: a
            // not-taken Enter and the refresh nudge belong to one. A press
            // that waits keeps the nudge's going as queued mail does. Issue
            // #2940: a layout edge the nudge did not make, such as a real
            // resize, lets the nudge fire again, so a redraw that edge leaves
            // unread is not left waiting for the next turn; the nudge's own
            // edges never do, so it cannot loop on them.
            if !queued || slot.not_taken.is_some_and(|n| n.turns != input.turns) {
                slot.not_taken = None;
            }
            if !(queued || press)
                || slot
                    .nudged
                    .is_some_and(|nudged| nudged != (input.turns, outside_edges))
            {
                slot.nudged = None;
            }
            // Issue #1757: Waiting is not working — its prompt is free, as an
            // Idle agent's is.
            let working = !matches!(
                status,
                Some(
                    crate::state::SessionStatus::Idle
                        | crate::state::SessionStatus::Waiting
                        | crate::state::SessionStatus::WaitingForInput
                )
            );
            // PRD #1666 part 3 (Q35-21, R3 §3.6): a touched box holds the
            // ring until a check reads it empty, so the card says why: a
            // check under way or one that read it non-empty, or, where no
            // check can run, the reason and the route that still delivers.
            // A generation the deck won't type into at all keeps its
            // `cannot_type` clause.
            let unrecognised = slot.unrecognised || dirty;
            let failing = input.draft && registry.composer_probe_failing(&agent);
            let unchecked = if refused.is_some() || ring_refused.is_some() {
                None
            } else if failing {
                Some(crate::inbox_display::WakeHold::CannotCheck)
            } else {
                input
                    .unchecked
                    .map(|permission| registry.doorbell_unchecked_hold(&pane, &agent, permission))
                    // An agent without the deck's hooks
                    // ([`crate::state::AppState::doorbell_hooks_off`]) has to
                    // fetch by itself what the doorbell names, so where it
                    // still waits the card says what gets it there, unless
                    // something on its screen is in the way first. Its settle
                    // window comes first too: that one does end.
                    .or_else(|| {
                        (hooks_off && !settling && !unrecognised && slot.not_taken.is_none())
                            .then_some(crate::inbox_display::WakeHold::NeedsFetch)
                    })
            };
            let hold = HoldFacts {
                queued,
                receiver,
                working,
                settling,
                waiting_for_input: status == Some(crate::state::SessionStatus::WaitingForInput),
                paste_open: input.paste_open,
                draft: input.draft && !failing,
                unchecked,
                cannot_type: refused.or(ring_refused.as_ref().map(|r| r.clause)),
                unrecognised,
                not_taken: slot.not_taken.is_some(),
                turns: input.turns,
                silent,
                passed_over,
            };
            slot.hold.observe(&hold, now, config.wake_stall_after);
            if !queued {
                slot.refused_try = None;
            }
            // Issue #2620: a press the user made goes first; the doorbell
            // rings once the generation's typed queue is empty.
            let behind_press = registry.typed_deliveries().has_open(&pane, &agent);
            // Issue #2468: a wake that stalled with no hold to explain it is
            // a hold of its own, so an idle agent's waiting mail always says
            // what the deck last found.
            slot.settling_since = settling.then(|| slot.settling_since.unwrap_or(now));
            let settled_for = slot.settling_since.map(|since| now - since);
            if slot
                .submitted
                .as_ref()
                .is_some_and(|(id, _)| !inbox.queued.contains(id))
            {
                slot.submitted = None;
            }
            // A ring under way, or one the agent took a moment ago, may still
            // wake it.
            let ringing = slot.busy
                || slot.submitted.as_ref().is_some_and(|(_, at)| {
                    now.saturating_duration_since(*at) < config.wake_stall_after
                });
            let sandbox = queued.then(|| registry.sandbox_hold(&agent)).flatten();
            let shown = shown_hold(
                slot.hold.published,
                sandbox.is_some(),
                slot.stall.raised,
                queued
                    && !ringing
                    && not_woken(slot.stall.raised, settled_for, config.wake_stall_after),
            );
            let check_refused = registry.composer_probe_refused_why(&agent);
            let why = WhyHeld {
                sandbox,
                clause: hold.cannot_type,
                waiting_for_input: hold.waiting_for_input,
                screen: slot.refused_screen.filter(|_| slot.unrecognised),
                check_refused: check_refused.is_some(),
                check_failing: failing,
                has_status: status.is_some(),
                errored: status == Some(crate::state::SessionStatus::Error),
                live: writable,
                behind_press,
                after_dialog,
                settling,
                ready,
                receiver: receiver && integration_takes(&inbox, now),
                try_failed: slot.refused_try.is_some(),
                rang: slot.submitted.is_some(),
            };
            let detail = shown.and_then(|shown| {
                // Q35-27: a box the deck can't check because it refused the
                // agent's export directory says which directory and why; a
                // key binding's detail comes with the refusal.
                let specific = match shown {
                    crate::inbox_display::WakeHold::CannotCheck => {
                        registry.doorbell_hold_detail(&pane, &agent)
                    }
                    crate::inbox_display::WakeHold::CannotType if refused.is_none() => {
                        ring_refused.as_ref().and_then(|r| r.detail.clone())
                    }
                    _ => None,
                };
                specific.or_else(|| {
                    why.cause(shown)
                        .map(|cause| crate::inbox_display::HoldDetail::new(cause, None, None))
                })
            });
            let changed = slot.told != (shown, detail.clone());
            let verdicts =
                verdicts_to_log(shown, slot.refused_try, check_refused, changed, slot.logged);
            if changed || slot.logged != verdicts {
                info!(
                    pane_id = %pane,
                    agent_id = %agent,
                    hold = ?shown,
                    cause = ?detail.as_ref().map(|d| d.cause),
                    refused_try = ?slot.refused_try,
                    ?check_refused,
                    ?hold,
                    "doorbell hold"
                );
                slot.told = (shown, detail.clone());
                slot.logged = verdicts;
            }
            // Every tick a reason stands: the inbox drops a `not_woken` with
            // the message it was about, and does nothing for one it has.
            if changed || shown.is_some() {
                hub.set_wake_hold_with_detail(&pane, &agent, shown, detail);
            }
            if slot.busy {
                continue;
            }
            // What holds a ring whatever the schedule, apart from the user's
            // own presses.
            let held = input.paste_open
                || refused.is_some()
                || ring_refused.as_ref().is_some_and(|r| r.lasting)
                // Q35-21: a touched box no check can read is not typed
                // into; an `Armable` one is still rung for, so the tick can
                // ask its check first.
                || input.unchecked.is_some()
                || settling
                || suspended
                || slot.not_taken.is_some_and(|n| n.holds(now));
            let facts = Facts {
                inbox,
                // `inbox/doorbell/008`: a generation whose own hooks have not
                // reported is never rung on what its card or a predecessor's
                // Idle presents, only, for an agent that reports nothing
                // before its first prompt, on its own measured proof (Q28).
                idle: admission.is_some() && ready,
                held: held || behind_press,
                rewake,
            };
            slot.bell.observe(&facts);
            // Plan §2.2's evidence-refresh nudge: once per episode, between
            // attempts, for a screen that stays Dirty with nothing redrawing
            // it, once the agent's own redraw was due (O1).
            // Issue #2385: past the busy bound a busy card no longer counts
            // as working here either, or a stale screen it left would block
            // the ring with nothing to redraw it.
            // PR #2918: a press that waits is waiting for that screen too,
            // so it asks under the same conditions, and the nudge it spent
            // is the episode's. One being typed, or handed to the agent's
            // integration, asks for none.
            let nudge = due
                && facts.idle
                && !held
                && (press || !behind_press)
                && (!working || past_busy)
                // One per episode and outside layout edge, so each resize while
                // something waits gets its redraw (PR #2918).
                && slot.nudged.is_none();
            if nudge {
                slot.nudged = Some((input.turns, outside_edges));
            }
            let action = decide(&slot.bell, &facts, config, now);
            if action == Action::Nothing {
                if slot.bell.is_idle()
                    && facts.inbox.queued.is_empty()
                    && !press
                    && !registry.doorbell_left_in_box(&agent)
                {
                    slots.remove(&(pane.clone(), agent.clone()));
                }
                (None, nudge, false, admission, past_busy)
            } else {
                slot.busy = true;
                (
                    Some((action, facts.inbox.queued.clone())),
                    nudge,
                    slot.bell.rings > 0,
                    admission,
                    past_busy,
                )
            }
        };
        if nudge {
            debug!(pane_id = %pane, agent_id = %agent, "doorbell evidence-refresh nudge");
            registry.nudge_repaint(&agent);
        }
        // PRD #1666 part 3 (Q35-20, Q35-21): an `Armable` generation whose
        // box was touched is checked first: the tick submits a probe when one
        // is due, and rings nothing while a check is outstanding (its fence
        // would hold the line anyway). A ring follows once a check read the
        // box empty: the epoch then says untouched, and the ring's admission
        // frame reads it. No production generation is `Armable` before
        // activation.
        if matches!(action, Some((Action::Ring { .. }, _)))
            && registry.composer_probe_tick(&pane, &agent)
        {
            let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = slots.get_mut(&(pane.clone(), agent.clone())) {
                slot.busy = false;
            }
            continue;
        }
        let Some((Action::Ring { id }, covered)) = action else {
            continue;
        };
        #[cfg(not(feature = "e2e"))]
        let _ = rering;
        let registry = Arc::clone(registry);
        let slots = Arc::clone(slots);
        let state = Arc::clone(state);
        let config = config.clone();
        tokio::spawn(async move {
            #[cfg(feature = "e2e")]
            let mut _busy_guard = TestBusyGuard {
                slots: Arc::clone(&slots),
                key: Some((pane.clone(), agent.clone())),
            };
            #[cfg(feature = "e2e")]
            if rering {
                pause_rering_for_test(&pane, "decided").await;
            }
            let still_admitted = ring_admission_check(
                Arc::clone(&state),
                Arc::clone(&registry),
                &pane,
                &agent,
                &config,
                &id,
                admission,
                passed_over,
                past_busy,
            );
            let Some(message) = crate::inbox::MessageId::parse(&id) else {
                warn!(pane_id = %pane, agent_id = %agent, message_id = %id, "doorbell: a queued id that does not parse");
                return;
            };
            let report = registry
                .ring_doorbell(&pane, &agent, message, hooked, still_admitted)
                .await;
            // The writer has been released; busy remains set so a completed
            // attempt can be inspected without a later retry changing bytes.
            #[cfg(feature = "e2e")]
            pause_rering_for_test(&pane, "completed").await;
            let mut slots = slots.lock().unwrap_or_else(|e| e.into_inner());
            #[cfg(feature = "e2e")]
            {
                // Normal completion owns the slot lock: disarm before making
                // it available, so Drop cannot clear a newer attempt's busy bit.
                _busy_guard.key = None;
            }
            let Some(slot) = slots.get_mut(&(pane.clone(), agent.clone())) else {
                return;
            };
            slot.busy = false;
            slot.unrecognised = unrecognised_after(report.outcome, slot.unrecognised);
            slot.refused_screen = screen_refused(report.outcome).or(slot.refused_screen);
            let effect = ring_effect(report.outcome, report.cr_reached);
            slot.refused_try = (!effect.rang).then_some(report.outcome);
            if agent_took(report.outcome) && slot.submitted.is_none() {
                slot.submitted = Some((id.to_string(), Instant::now()));
            }
            if effect.rang {
                slot.bell.rang(Instant::now(), covered);
                registry.inbox().note_ring(&pane, &agent);
                if passed_over {
                    // Issue #2385: once per ring that wrote, past a component.
                    info!(
                        pane_id = %pane,
                        agent_id = %agent,
                        message_id = %id,
                        rings = slot.bell.rings,
                        "doorbell re-wake: rang past a registered component the oldest message waited on past the re-wake bound"
                    );
                }
                if past_busy {
                    // Issue #2385: once per ring that wrote, past a busy
                    // status nothing refreshed.
                    info!(
                        pane_id = %pane,
                        agent_id = %agent,
                        message_id = %id,
                        rings = slot.bell.rings,
                        "doorbell past busy: rang an agent whose busy status nothing refreshed past the busy bound"
                    );
                }
            }
            use crate::doorbell_txn::Outcome;
            if report.outcome == RingOutcome::Txn(Outcome::Submitted) {
                slot.not_taken = None;
            } else if effect.not_taken || (effect.rang && slot.not_taken.is_some()) {
                // Q9: the agent did not take the deck's Enter. A later ring
                // that also fails counts as one of the few tries.
                let turns = registry.pane_input_hold(&pane, &agent).turns;
                slot.not_taken = Some(NotTaken::after(slot.not_taken, turns, Instant::now()));
            }
            match report.outcome {
                RingOutcome::Txn(Outcome::Submitted) => {
                    info!(
                        pane_id = %pane,
                        agent_id = %agent,
                        message_id = %id,
                        attempt = report.attempt,
                        rings = slot.bell.rings,
                        "doorbell rang"
                    );
                }
                RingOutcome::Txn(Outcome::Withdrawn) => {
                    info!(
                        pane_id = %pane,
                        agent_id = %agent,
                        message_id = %id,
                        attempt = report.attempt,
                        not_taken = report.cr_reached,
                        "doorbell ring withdrawn"
                    );
                }
                RingOutcome::Txn(Outcome::Unresolved(cause)) => {
                    warn!(
                        pane_id = %pane,
                        agent_id = %agent,
                        message_id = %id,
                        attempt = report.attempt,
                        ?cause,
                        "doorbell ring unresolved; the doorbell is suspended until the user submits or clears, or the deck takes its line back"
                    );
                }
                outcome => {
                    // MEDIUM-2: a ring refused for its frame says which
                    // widths the pane has had (Codex's width witness), read
                    // only when the line is logged (the revcxfix review's
                    // NIT-3: the list walks every width the pane can have).
                    let widths = (tracing::enabled!(tracing::Level::DEBUG)
                        && matches!(
                            outcome,
                            RingOutcome::Txn(Outcome::NothingWritten(
                                crate::doorbell_txn::NotTyped::Layout
                            ))
                        ))
                    .then(|| registry.evidence_widths(&agent))
                    .flatten();
                    debug!(pane_id = %pane, agent_id = %agent, ?outcome, ?widths, "doorbell ring not admitted; nothing typed");
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    // Issue #2091: lane 1's shards select a test that exists only in the `e2e`
    // build by this module's name (`scripts/e2e-shard.sh`, linkage-check rule 19).
    #[cfg(feature = "e2e")]
    mod e2e_only {
        /// Issue #2280: the daemon's socket binding sets the process umask to
        /// `0o177` for a moment, so a control directory another thread creates in
        /// that window has no search bit, and opening `observations` in it failed
        /// with PermissionDenied and took the daemon down. The directory is built
        /// here in exactly that state rather than by racing the umask.
        #[cfg(unix)]
        #[test]
        fn a_control_dir_created_under_the_socket_umask_is_usable() {
            use std::os::unix::fs::PermissionsExt;
            let home = tempfile::tempdir().unwrap();
            let masked = home.path().join("ring-barriers");
            std::fs::create_dir(&masked).unwrap();
            std::fs::set_permissions(&masked, std::fs::Permissions::from_mode(0o600)).unwrap();
            let root = crate::doorbell::control_dir_under(
                home.path(),
                std::path::Path::new("ring-barriers"),
            );
            let opened = root.as_ref().map(|root| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(root.join("observations"))
            });
            let _ = std::fs::set_permissions(&masked, std::fs::Permissions::from_mode(0o700));
            assert!(
                matches!(opened, Some(Ok(_))),
                "a control dir left at 0o600 must still take observations: {opened:?}"
            );
        }
    }

    use super::*;
    use spec::spec;

    /// PR #1735 fifth review (R5): the stall clock raises once, after the
    /// oldest queued message has waited past the window with nothing working
    /// on the agent's side; stands still while the agent works; starts again
    /// when something takes the oldest message; and clears when the queue
    /// empties or the agent starts working.
    #[test]
    fn a_wake_stalls_only_past_its_window_for_an_agent_not_working() {
        let after = Duration::from_secs(120);
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut clock = StallClock::default();
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(0), after),
            StallChange::Nothing
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(119), after),
            StallChange::Nothing
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(120), after),
            StallChange::Raise
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(500), after),
            StallChange::Nothing,
            "raised once"
        );
        assert_eq!(
            clock.observe(Some("m1"), false, false, at(501), after),
            StallChange::Clear,
            "the agent started working"
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(502), after),
            StallChange::Nothing
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(621), after),
            StallChange::Nothing,
            "the window starts again once the agent stops working"
        );
        assert_eq!(
            clock.observe(Some("m1"), true, false, at(622), after),
            StallChange::Raise
        );
        assert_eq!(
            clock.observe(Some("m2"), true, false, at(623), after),
            StallChange::Clear,
            "something took the oldest message"
        );
        assert_eq!(
            clock.observe(Some("m2"), true, false, at(743), after),
            StallChange::Raise
        );
        assert_eq!(
            clock.observe(None, true, false, at(744), after),
            StallChange::Clear
        );
        assert_eq!(
            clock.observe(None, true, false, at(745), after),
            StallChange::Nothing
        );
        let mut working = StallClock::default();
        for s in [0, 200, 400] {
            assert_eq!(
                working.observe(Some("m1"), false, false, at(s), after),
                StallChange::Nothing,
                "an agent at work is never shown as waiting to wake"
            );
        }
    }

    /// Issue #2389: mail behind a busy status trips the quiet clock only once
    /// it has waited the busy bound since the later of its turn as the oldest
    /// and the agent's last frame; a frame, a new oldest message or a status
    /// that is no longer busy starts it again, and the stall raises at once
    /// when it trips.
    #[test]
    fn a_busy_status_nothing_refreshes_stops_explaining_waiting_mail() {
        let after = Duration::from_secs(900);
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let frame = |ms| {
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms).map(|newest_stamp| {
                crate::state::CardActivity {
                    newest_stamp,
                    native_hook_at: None,
                }
            })
        };
        let mut quiet = QuietClock::default();
        assert!(!quiet.observe(Some("m1"), true, frame(1), at(0), after));
        assert!(!quiet.observe(Some("m1"), true, frame(1), at(899), after));
        assert!(
            quiet.observe(Some("m1"), true, frame(1), at(900), after),
            "the bound passed with no frame from the agent"
        );
        assert!(
            !quiet.observe(Some("m1"), true, frame(2), at(901), after),
            "a frame from the agent is work: the clock starts again"
        );
        assert!(!quiet.observe(Some("m1"), true, frame(2), at(1800), after));
        assert!(quiet.observe(Some("m1"), true, frame(2), at(1801), after));
        assert!(
            !quiet.observe(Some("m2"), true, frame(2), at(1802), after),
            "a new oldest message waits the bound itself"
        );
        assert!(
            !quiet.observe(Some("m2"), false, frame(2), at(5000), after),
            "an agent not reading busy is the stall clock's"
        );
        assert!(!quiet.observe(Some("m2"), true, frame(2), at(5001), after));
        assert!(!quiet.observe(None, true, frame(2), at(9000), after));
        // A hook stamped behind the card's newest stamp (a lagging clock)
        // leaves the stamp alone and still counts: it moves the arrival.
        let mut skewed = QuietClock::default();
        let stamp = frame(5).unwrap().newest_stamp;
        let hook = |s| {
            Some(crate::state::CardActivity {
                newest_stamp: stamp,
                native_hook_at: Some(at(s)),
            })
        };
        assert!(!skewed.observe(Some("m1"), true, hook(0), at(0), after));
        assert!(
            !skewed.observe(Some("m1"), true, hook(800), at(1000), after),
            "a hook that left the stamp alone is still activity"
        );
        assert!(!skewed.observe(Some("m1"), true, hook(800), at(1899), after));
        assert!(skewed.observe(Some("m1"), true, hook(800), at(1900), after));
        // An agent that keeps sending frames never trips it.
        let mut working = QuietClock::default();
        for (i, s) in (0..20u64).map(|i| (i, i * 600)) {
            assert!(
                !working.observe(Some("m1"), true, frame(i as i64), at(s), after),
                "frame {i}"
            );
        }
        // The stall raises the tick the quiet clock trips.
        let mut stall = StallClock::default();
        assert_eq!(
            stall.observe(Some("m1"), true, true, at(0), Duration::from_secs(120)),
            StallChange::Raise
        );
        assert_eq!(
            stall.observe(Some("m1"), false, false, at(1), Duration::from_secs(120)),
            StallChange::Clear
        );
        // Only the in-turn readings count as busy.
        use crate::state::SessionStatus;
        for status in [
            SessionStatus::Thinking,
            SessionStatus::Working,
            SessionStatus::Compacting,
        ] {
            assert!(status_reads_busy(Some(&status)), "{status:?}");
        }
        for status in [
            Some(SessionStatus::WaitingForInput),
            Some(SessionStatus::Blocked),
            Some(SessionStatus::Idle),
            Some(SessionStatus::Error),
            None,
        ] {
            assert!(!status_reads_busy(status.as_ref()), "{status:?}");
        }
    }

    /// Issue #2389: a silent busy agent's hold is `no_activity`, shown on
    /// the first tick it holds, ahead of the busy row that would show nothing,
    /// and gone the tick the agent sends anything.
    #[test]
    fn a_silent_busy_agent_holds_as_no_activity_at_once() {
        use crate::inbox_display::WakeHold;
        let after = Duration::from_secs(120);
        let t0 = Instant::now();
        let silent = HoldFacts {
            silent: true,
            working: true,
            ..held(true)
        };
        assert_eq!(
            obstacle(&silent),
            (Some(WakeHold::NoActivity), HoldClock::Paused)
        );
        let mut episode = HoldEpisode::default();
        assert_eq!(
            episode.observe(
                &HoldFacts {
                    silent: false,
                    ..silent
                },
                t0,
                after
            ),
            None
        );
        assert_eq!(
            episode.observe(&silent, t0 + Duration::from_secs(1), after),
            Some(Some(WakeHold::NoActivity))
        );
        assert_eq!(
            episode.observe(
                &HoldFacts {
                    silent: false,
                    ..silent
                },
                t0 + Duration::from_secs(2),
                after
            ),
            Some(None)
        );
        assert_eq!(
            obstacle(&HoldFacts {
                silent: true,
                ..held(false)
            }),
            (None, HoldClock::Reset),
            "nothing queued holds nothing"
        );
    }

    /// Issue #2385: a hold in front of a doorbell that passes over a
    /// registered component is shown on the first tick, as the stalled wake
    /// beside it is, not after a further stall window; with nothing holding
    /// the ring it shows no reason.
    #[test]
    fn a_reason_shows_at_once_when_the_doorbell_passes_over_a_waiter() {
        use crate::inbox_display::WakeHold;
        let after = Duration::from_secs(120);
        let t0 = Instant::now();
        let draft = HoldFacts {
            draft: true,
            ..held(true)
        };
        let mut episode = HoldEpisode::default();
        assert_eq!(
            episode.observe(&draft, t0, after),
            None,
            "inside the window"
        );
        assert_eq!(
            episode.observe(
                &HoldFacts {
                    passed_over: true,
                    ..draft
                },
                t0 + Duration::from_secs(1),
                after
            ),
            Some(Some(WakeHold::PossibleDraft))
        );
        let mut clear = HoldEpisode::default();
        assert_eq!(
            clear.observe(
                &HoldFacts {
                    passed_over: true,
                    ..held(true)
                },
                t0,
                after
            ),
            None,
            "nothing holds the ring: no reason to show"
        );
    }

    fn held(queued: bool) -> HoldFacts {
        HoldFacts {
            queued,
            ..HoldFacts::default()
        }
    }

    /// Issue #2468: the cause beside a hold follows what the tick found: it
    /// is set, changes and clears with the verdict, and a wake that stalled
    /// with no hold in front of it names the first thing that explains it.
    #[test]
    fn the_cause_beside_a_hold_follows_the_verdict() {
        use crate::doorbell_txn::{NotTyped, Outcome};
        use crate::inbox_display::{HoldCause, WakeHold};
        let fit = WhyHeld {
            has_status: true,
            live: true,
            ready: true,
            ..WhyHeld::default()
        };
        let cannot = |clause| WhyHeld { clause, ..fit }.cause(WakeHold::CannotType);
        assert_eq!(
            cannot(Some("scanner_geometry")),
            Some(HoldCause::ScannerGeometry)
        );
        assert_eq!(cannot(Some("turned_off")), Some(HoldCause::TurnedOff));
        assert_eq!(cannot(None), Some(HoldCause::BoxNotChecked));

        // A check that failed, one that could not start, and one that has done
        // neither, whose hold's own words say all there is.
        let check = |check_refused, check_failing| {
            WhyHeld {
                check_refused,
                check_failing,
                ..fit
            }
            .cause(WakeHold::CannotCheck)
        };
        assert_eq!(check(true, true), Some(HoldCause::CheckRefused));
        assert_eq!(check(false, true), Some(HoldCause::CheckFailing));
        assert_eq!(check(true, false), Some(HoldCause::CheckRefused));
        assert_eq!(check(false, false), None);

        // The screen the last try refused; a dialog the agent reports itself
        // needs no cause, and nor do the holds whose words say it all.
        let refused = |why| screen_refused(RingOutcome::Txn(Outcome::NothingWritten(why)));
        for (why, cause) in [
            (NotTyped::AwaitingPrompt, HoldCause::ScreenNotReady),
            (NotTyped::Dialog("trust"), HoldCause::ScreenDialog),
            (NotTyped::Layout, HoldCause::ScreenChanged),
            (NotTyped::PasteModeOff, HoldCause::PasteModeOff),
        ] {
            assert_eq!(refused(why), Some(cause));
            let screen = WhyHeld {
                screen: Some(cause),
                ..fit
            };
            assert_eq!(screen.cause(WakeHold::AwaitingPrompt), Some(cause));
            assert_eq!(screen.cause(WakeHold::PossibleDraft), None);
        }
        assert_eq!(refused(NotTyped::WriteFailed), None);
        let reported = WhyHeld {
            waiting_for_input: true,
            screen: Some(HoldCause::ScreenDialog),
            ..fit
        };
        assert_eq!(reported.cause(WakeHold::AwaitingPrompt), None);

        // Nothing woke an idle agent: the first thing that explains it, and
        // no cause once none does.
        let not_woken = |why: WhyHeld| why.cause(WakeHold::NotWoken);
        let mut why = WhyHeld {
            rang: true,
            try_failed: true,
            settling: true,
            ..fit
        };
        assert_eq!(not_woken(why), Some(HoldCause::Settling));
        why.settling = false;
        assert_eq!(not_woken(why), Some(HoldCause::TryFailed));
        why.try_failed = false;
        assert_eq!(not_woken(why), Some(HoldCause::Unanswered));
        why.rang = false;
        assert_eq!(not_woken(why), None);
        assert_eq!(
            not_woken(WhyHeld {
                has_status: false,
                ..fit
            }),
            Some(HoldCause::NotReported)
        );
    }

    /// PRD #2662: while the deck can't reach an agent's sandbox, that is the
    /// one reason shown, in front of whatever its terminal last read as and
    /// not before the stall window has passed; once it is back, the reason is
    /// its terminal's again.
    #[test]
    fn a_sandbox_out_of_reach_is_the_reason_shown() {
        use crate::inbox_display::{HoldCause, WakeHold};
        let not_woken = Some(WakeHold::NotWoken);
        for terminal in [
            WakeHold::CannotType,
            WakeHold::AwaitingPrompt,
            WakeHold::PossibleDraft,
            WakeHold::NoActivity,
        ] {
            assert_eq!(shown_hold(Some(terminal), true, false, false), not_woken);
            assert_eq!(
                shown_hold(Some(terminal), false, true, true),
                Some(terminal)
            );
        }
        assert_eq!(shown_hold(None, true, true, false), not_woken);
        assert_eq!(shown_hold(None, true, false, false), None, "not at once");
        assert_eq!(shown_hold(None, false, true, true), not_woken);
        assert_eq!(shown_hold(None, false, true, false), None);
        for cause in [
            HoldCause::SandboxStarting,
            HoldCause::SandboxReconnecting,
            HoldCause::SandboxWaking,
            HoldCause::SandboxWakeFailed,
            HoldCause::NoLiveTerminal,
        ] {
            let why = WhyHeld {
                sandbox: Some(cause),
                clause: Some("input_mode_unverified"),
                try_failed: true,
                ..WhyHeld::default()
            };
            assert_eq!(why.cause(WakeHold::NotWoken), Some(cause));
        }
    }

    /// Issue #2468: a stalled wake is shown at once outside a settle window,
    /// not inside an ordinary one, and again once a window has held so long
    /// that it will not end by itself.
    #[test]
    fn a_settle_window_is_named_only_once_it_is_stuck() {
        let stall = Duration::from_millis(150);
        assert!(!not_woken(false, None, stall));
        assert!(not_woken(true, None, stall));
        assert!(!not_woken(true, Some(Duration::from_secs(1)), stall));
        assert!(not_woken(true, Some(SETTLE_STUCK), stall));
        let long = 4 * SETTLE_STUCK;
        assert!(!not_woken(true, Some(SETTLE_STUCK), long));
        assert!(not_woken(true, Some(long), long));
    }

    /// Issue #2468: the log gets a line when the verdict behind a hold
    /// changes, and none for the same one again or for a try under way.
    #[test]
    fn the_log_follows_a_changed_verdict_and_not_a_repeated_one() {
        use crate::inbox_display::WakeHold;
        let check = |why, changed, logged| {
            verdicts_to_log(Some(WakeHold::CannotCheck), None, why, changed, logged)
        };
        let screen = check(Some("the screen"), true, (None, None));
        assert_eq!(screen, (None, Some("the screen")));
        assert_eq!(check(Some("the screen"), false, screen), screen);
        assert_eq!(check(None, false, screen), screen, "a try under way");
        assert_ne!(check(Some("the writer"), false, screen), screen);
        let refused = Some(RingOutcome::NotReading);
        assert_eq!(
            verdicts_to_log(Some(WakeHold::NotWoken), refused, Some("x"), true, screen),
            (refused, None),
            "only what is behind the hold shown"
        );
    }

    /// Issue #2468: a line the deck withdrew is not one the agent ignored.
    #[test]
    fn only_a_submitted_line_was_taken_by_the_agent() {
        use crate::doorbell_txn::Outcome;
        assert!(agent_took(RingOutcome::Txn(Outcome::Submitted)));
        for outcome in [Outcome::Withdrawn, Outcome::Retired] {
            assert!(!agent_took(RingOutcome::Txn(outcome)));
        }
        assert!(!agent_took(RingOutcome::NotReading));
    }

    /// Issue #2468: a message held back after an interrupt, or from an
    /// integration the deck refuses, is not said to wait for an integration.
    #[test]
    fn an_interrupts_hold_is_not_an_integrations() {
        let now = Instant::now();
        let mut inbox = facts(&["m-1"]).inbox;
        assert!(integration_takes(&inbox, now));
        inbox.interrupt_hold_until = Some(now + Duration::from_secs(5));
        assert!(!integration_takes(&inbox, now));
        assert!(integration_takes(&inbox, now + Duration::from_secs(5)));
        inbox.blocked = true;
        assert!(!integration_takes(&inbox, now + Duration::from_secs(5)));
    }

    /// Issue #2468: every clause the deck may refuse to type for has a cause,
    /// so none of them reads as a `cannot_type` without a reason.
    #[test]
    fn every_cannot_type_clause_has_a_cause() {
        use crate::composer_probe::ring_keys::RingKeysHold;
        use crate::doorbell_activation::NoGo;
        use crate::input_mode::ModeClause;
        let mut clauses = vec!["attempt_exhausted", "no_submit_route", "key_binding"];
        clauses.push(RingKeysHold::Unreadable.clause());
        clauses.extend(crate::doorbell_txn::paste_refusal("\u{1b}"));
        clauses.extend(crate::doorbell_txn::paste_refusal(&"x".repeat(5000)));
        clauses.extend(
            [
                NoGo::UnknownAgent,
                NoGo::AgentNotSupported,
                NoGo::TurnedOff,
                NoGo::UnknownRelease,
                NoGo::ReleaseConflict,
                NoGo::ScannerGeometry,
                NoGo::ScannerBudget,
                NoGo::MissingMeasurement("echo"),
                NoGo::UnverifiedMeasurement("echo"),
                NoGo::FirstStageCommits {
                    dialog: "trust".into(),
                    key: b'y',
                },
                NoGo::SettleOverCap,
            ]
            .map(|no_go| no_go.clause()),
        );
        clauses.extend(
            [
                ModeClause::Unverified,
                ModeClause::Cooked,
                ModeClause::PasteAsKeys,
                ModeClause::Stale,
                ModeClause::Conflict,
                ModeClause::ClockNamespace,
                ModeClause::ClockNamespaceUnreadable,
            ]
            .map(ModeClause::as_str),
        );
        for clause in clauses {
            let cause = crate::inbox_display::HoldCause::of_clause(clause);
            assert!(
                cause.is_some_and(|cause| cause.reason_words().is_some()),
                "{clause}: {cause:?}"
            );
        }
    }

    /// Scenario: Walk one agent's hold episode through the doorbell's obstacle table with a 120 s window: a message waits while the agent reports it waits for input, before any ring was tried; the agent then works a while, its draft and an open paste come and go, a second message is taken, a turn ends and the queue empties. The reason appears only once the not-working time passes the window, the working time does not count, a changed reason replaces the shown one without starting the count again, an ended turn and an empty queue start it over, and an armed component or a working agent shows none.
    #[spec("inbox/doorbell/041")]
    #[test]
    fn doorbell_041_a_hold_reason_shows_once_its_episode_passes_the_window() {
        use crate::inbox_display::WakeHold;
        let after = Duration::from_secs(120);
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let mut episode = HoldEpisode::default();
        let waiting = HoldFacts {
            waiting_for_input: true,
            ..held(true)
        };
        // First-ever WaitingForInput, before any ring was tried.
        assert_eq!(episode.observe(&waiting, at(0), after), None);
        assert_eq!(episode.observe(&waiting, at(119), after), None);
        assert_eq!(
            episode.observe(&waiting, at(120), after),
            Some(Some(WakeHold::AwaitingPrompt))
        );
        assert_eq!(
            episode.observe(&waiting, at(121), after),
            None,
            "shown once"
        );
        // Working hides it and stops the clock; idle again with a draft shows
        // the draft at once, the episode's clock already past the window.
        let working = HoldFacts {
            working: true,
            ..held(true)
        };
        assert_eq!(episode.observe(&working, at(130), after), Some(None));
        assert_eq!(episode.observe(&working, at(900), after), None);
        let draft = HoldFacts {
            draft: true,
            ..held(true)
        };
        assert_eq!(
            episode.observe(&draft, at(901), after),
            Some(Some(WakeHold::PossibleDraft))
        );
        // A paste open as well wins over the draft; closing it goes back.
        let paste = HoldFacts {
            paste_open: true,
            ..draft
        };
        assert_eq!(
            episode.observe(&paste, at(902), after),
            Some(Some(WakeHold::PasteOpen))
        );
        assert_eq!(
            episode.observe(&draft, at(903), after),
            Some(Some(WakeHold::PossibleDraft)),
            "a reason flapping inside the episode never restarts its clock"
        );
        // Taking one of two queued messages leaves the episode as it is:
        // `queued` stays true, and nothing is said again.
        assert_eq!(episode.observe(&draft, at(904), after), None);
        // A component arming shows nothing.
        let armed = HoldFacts {
            receiver: true,
            ..draft
        };
        assert_eq!(episode.observe(&armed, at(905), after), Some(None));
        assert_eq!(
            episode.observe(&draft, at(906), after),
            Some(Some(WakeHold::PossibleDraft))
        );
        // An ended turn starts a new episode: nothing until the window passes
        // again.
        let next_turn = HoldFacts { turns: 1, ..draft };
        assert_eq!(episode.observe(&next_turn, at(907), after), Some(None));
        assert_eq!(episode.observe(&next_turn, at(1026), after), None);
        assert_eq!(
            episode.observe(&next_turn, at(1027), after),
            Some(Some(WakeHold::PossibleDraft))
        );
        // The queue empties: the episode ends, and mail arriving later starts
        // a new one from zero.
        let empty = HoldFacts {
            queued: false,
            ..next_turn
        };
        assert_eq!(episode.observe(&empty, at(1028), after), Some(None));
        assert_eq!(episode.observe(&next_turn, at(1029), after), None);
        assert_eq!(episode.observe(&next_turn, at(1148), after), None);
        assert_eq!(
            episode.observe(&next_turn, at(1149), after),
            Some(Some(WakeHold::PossibleDraft))
        );
    }

    /// Scenario: Check the obstacle table row by row: each fact that holds a ring maps to its reason in priority order (waiting for input, an open paste, a touched box the deck checks, a touched box it can't check with that box's own reason, a generation the deck may not type into, no screen to type into, an Enter not taken), an armed component, a working agent and a settling first ring show none with the clock stopped, nothing queued ends the episode, and a pane with nothing in the way runs the clock with no reason. Then check that a try whose admission found no empty ready composer, a dialog or a layout edge holds as awaiting a prompt until a ring writes, and that a try that wrote nothing for another reason leaves that as it was.
    #[spec("inbox/doorbell/041")]
    #[test]
    fn doorbell_041_the_obstacle_table_takes_the_first_row_that_holds() {
        use crate::doorbell_txn::{Cause, NotTyped, Outcome};
        use crate::inbox_display::WakeHold;
        let all = HoldFacts {
            queued: true,
            receiver: true,
            working: true,
            settling: true,
            waiting_for_input: true,
            paste_open: true,
            draft: true,
            unchecked: Some(WakeHold::NeedsFetch),
            cannot_type: Some("agent_not_supported"),
            unrecognised: true,
            not_taken: true,
            turns: 0,
            // Issue #2389's row comes first of all; its own test covers it.
            silent: false,
            passed_over: false,
        };
        assert_eq!(
            obstacle(&HoldFacts {
                queued: false,
                ..all
            }),
            (None, HoldClock::Reset)
        );
        assert_eq!(obstacle(&all), (None, HoldClock::Paused));
        let all = HoldFacts {
            receiver: false,
            ..all
        };
        assert_eq!(obstacle(&all), (None, HoldClock::Paused));
        let all = HoldFacts {
            working: false,
            ..all
        };
        assert_eq!(
            obstacle(&HoldFacts {
                unchecked: None,
                ..all
            }),
            (None, HoldClock::Paused),
            "a settling first ring pauses the clock"
        );
        assert_eq!(
            obstacle(&all).1,
            HoldClock::Runs,
            "but not beside a touched box the deck can't check"
        );
        let all = HoldFacts {
            settling: false,
            ..all
        };
        assert_eq!(
            obstacle(&all),
            (Some(WakeHold::AwaitingPrompt), HoldClock::Runs)
        );
        let all = HoldFacts {
            waiting_for_input: false,
            ..all
        };
        assert_eq!(obstacle(&all), (Some(WakeHold::PasteOpen), HoldClock::Runs));
        let all = HoldFacts {
            paste_open: false,
            ..all
        };
        assert_eq!(
            obstacle(&all),
            (Some(WakeHold::PossibleDraft), HoldClock::Runs)
        );
        let all = HoldFacts {
            draft: false,
            ..all
        };
        // Q35-21: a touched box no check can read shows its own reason.
        assert_eq!(
            obstacle(&all),
            (Some(WakeHold::NeedsFetch), HoldClock::Runs)
        );
        let all = HoldFacts {
            unchecked: None,
            ..all
        };
        assert_eq!(
            obstacle(&all),
            (Some(WakeHold::CannotType), HoldClock::Runs)
        );
        let all = HoldFacts {
            cannot_type: None,
            ..all
        };
        assert_eq!(
            obstacle(&all),
            (Some(WakeHold::AwaitingPrompt), HoldClock::Runs)
        );
        let all = HoldFacts {
            unrecognised: false,
            ..all
        };
        assert_eq!(obstacle(&all), (Some(WakeHold::NotTaken), HoldClock::Runs));
        let all = HoldFacts {
            not_taken: false,
            ..all
        };
        assert_eq!(obstacle(&all), (None, HoldClock::Runs));

        for found_none in [
            NotTyped::AwaitingPrompt,
            NotTyped::Dialog("trust"),
            NotTyped::Layout,
        ] {
            assert!(
                unrecognised_after(RingOutcome::Txn(Outcome::NothingWritten(found_none)), false),
                "{found_none:?}"
            );
        }
        for wrote in [
            Outcome::Submitted,
            Outcome::Withdrawn,
            Outcome::Unresolved(Cause::NoSubmitEvidence),
            Outcome::Retired,
        ] {
            assert!(
                !unrecognised_after(RingOutcome::Txn(wrote), true),
                "{wrote:?}"
            );
        }
        for nothing in [
            RingOutcome::Txn(Outcome::NothingWritten(NotTyped::HumanInput)),
            RingOutcome::Txn(Outcome::NothingWritten(NotTyped::Settling)),
            RingOutcome::NotOwner,
            RingOutcome::NotReading,
            RingOutcome::Suspended,
        ] {
            assert!(unrecognised_after(nothing, true), "{nothing:?}");
            assert!(!unrecognised_after(nothing, false), "{nothing:?}");
        }
    }

    /// Scenario: An agent does not take the deck's Enter, three times over. The doorbell may ring again a minute after the first and two minutes after the second, and after the third not at all until the agent's next turn.
    #[spec("inbox/doorbell/042")]
    #[test]
    fn doorbell_042_an_enter_not_taken_is_tried_again_twice() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let first = NotTaken::after(None, 3, start);
        assert!(first.holds(at(59)));
        assert!(!first.holds(at(60)));
        let second = NotTaken::after(Some(first), 3, at(60));
        assert!(second.holds(at(179)));
        assert!(!second.holds(at(180)));
        let third = NotTaken::after(Some(second), 3, at(180));
        assert!(third.holds(at(100_000)));
    }

    /// Scenario: A person answered an agent's startup question before the agent's first empty box, and the deck can't check that box, so the first ring's settle window never begins to end. The card shows the box's own reason once the stall window has passed, instead of saying nothing for as long as the message waits. While the box can still be checked, or nothing touched it, the settle window keeps the clock stopped as before.
    #[spec("inbox/doorbell/041")]
    #[test]
    fn doorbell_041_a_box_touched_before_the_first_ring_shows_its_reason() {
        use crate::inbox_display::WakeHold;
        let after = Duration::from_secs(120);
        let start = Instant::now();
        let settling = HoldFacts {
            queued: true,
            settling: true,
            ..HoldFacts::default()
        };
        let touched = HoldFacts {
            unchecked: Some(WakeHold::CannotType),
            ..settling
        };
        let mut episode = HoldEpisode::default();
        assert_eq!(episode.observe(&touched, start, after), None);
        assert_eq!(
            episode.observe(&touched, start + after, after),
            Some(Some(WakeHold::CannotType))
        );
        for paused in [
            settling,
            HoldFacts {
                draft: true,
                ..settling
            },
        ] {
            assert_eq!(obstacle(&paused), (None, HoldClock::Paused));
        }
    }

    /// Scenario: Map each way a ring can end onto what it does to the bell: a submitted, unresolved or withdrawn transaction counts as a ring, a withdrawal after an Enter reached the pane is also an Enter not taken, and a ring that wrote nothing (a token draw that found none free, a human operation, a suspended doorbell, a pane gone or not reading) is no ring and leaves the hold as it was.
    #[spec("inbox/doorbell/041")]
    #[test]
    fn doorbell_041_only_a_ring_that_wrote_counts_and_no_token_is_none() {
        use crate::doorbell_txn::{Cause, NotTyped, Outcome};
        let rang = RingEffect {
            rang: true,
            not_taken: false,
        };
        let none = RingEffect {
            rang: false,
            not_taken: false,
        };
        assert_eq!(
            ring_effect(RingOutcome::Txn(Outcome::Submitted), true),
            rang
        );
        assert_eq!(
            ring_effect(
                RingOutcome::Txn(Outcome::Unresolved(Cause::NoSubmitEvidence)),
                true
            ),
            rang
        );
        assert_eq!(
            ring_effect(RingOutcome::Txn(Outcome::Withdrawn), false),
            rang
        );
        assert_eq!(
            ring_effect(RingOutcome::Txn(Outcome::Withdrawn), true),
            RingEffect {
                rang: true,
                not_taken: true,
            }
        );
        for nothing in [
            RingOutcome::Txn(Outcome::NothingWritten(NotTyped::NoToken)),
            RingOutcome::Txn(Outcome::NothingWritten(NotTyped::HumanInput)),
            RingOutcome::Txn(Outcome::Retired),
            RingOutcome::Suspended,
            RingOutcome::NotOwner,
            RingOutcome::NotReading,
        ] {
            assert_eq!(ring_effect(nothing, true), none, "{nothing:?}");
        }
        // No token is no screen fact either: the hold carries on as it was.
        let no_token = RingOutcome::Txn(Outcome::NothingWritten(NotTyped::NoToken));
        assert!(unrecognised_after(no_token, true));
        assert!(!unrecognised_after(no_token, false));
    }

    /// Issue #2944: an interrupt holds the ring, a re-wake's included, until
    /// its hold ends.
    #[test]
    fn an_interrupt_holds_the_ring_until_its_hold_ends() {
        let config = DoorbellConfig::default();
        let bell = Bell::default();
        let now = Instant::now();
        let until = now + Duration::from_secs(60);
        for rewake in [false, true] {
            let mut held = facts(&["m1"]);
            held.rewake = rewake;
            assert_eq!(decide(&bell, &held, &config, now), ring("m1"), "control");
            held.inbox.interrupt_hold_until = Some(until);
            assert_eq!(decide(&bell, &held, &config, now), Action::Nothing);
            assert!(!ring_admitted(&held.inbox, &config, now, rewake));
            assert_eq!(decide(&bell, &held, &config, until), ring("m1"));
        }
    }

    /// A working, compacting, asking or blocked agent explains its waiting
    /// messages; an idle one, one in an error and one with no status do not.
    #[test]
    fn only_a_visible_occupation_explains_waiting_messages() {
        use crate::state::SessionStatus;
        for status in [
            SessionStatus::Thinking,
            SessionStatus::Working,
            SessionStatus::Compacting,
            SessionStatus::WaitingForInput,
            SessionStatus::Blocked,
        ] {
            assert!(status_explains_waiting(Some(&status)), "{status:?}");
        }
        for status in [Some(SessionStatus::Idle), Some(SessionStatus::Error), None] {
            assert!(!status_explains_waiting(status.as_ref()), "{status:?}");
        }
    }

    /// Scenario: Ask the doorbell whether an agent that is Waiting — its turn ended while a command it started still runs — explains the messages queued for it. It does not: a Waiting agent's prompt is free, as an Idle one's is, so messages that sit unread beside it are a stalled wake rather than an agent visibly busy.
    #[spec("status/waiting/005")]
    #[test]
    fn status_waiting_005_waiting_does_not_explain_waiting_messages() {
        use crate::state::SessionStatus;
        // Issue #1757: read through the wire name so this module compiles
        // before the variant exists; `Unknown` until then, which would pass
        // this assertion by accident.
        let waiting: SessionStatus = serde_json::from_value(serde_json::json!("Waiting")).unwrap();
        assert_ne!(
            waiting,
            SessionStatus::Unknown,
            "issue #1757: SessionStatus::Waiting does not exist yet"
        );
        assert!(!status_explains_waiting(Some(&waiting)));
    }

    #[test]
    fn the_wake_stall_window_reads_from_the_environment() {
        let config = DoorbellConfig::from_lookup(|name| {
            (name == ENV_WAKE_STALL_AFTER_MS).then(|| "1500".to_string())
        });
        assert_eq!(config.wake_stall_after, Duration::from_millis(1500));
        let zero = DoorbellConfig::from_lookup(|name| {
            (name == ENV_WAKE_STALL_AFTER_MS).then(|| "0".to_string())
        });
        assert_eq!(zero.wake_stall_after, DEFAULT_WAKE_STALL_AFTER);
    }

    fn facts(queued: &[&str]) -> Facts {
        Facts {
            inbox: DoorbellFacts {
                queued: queued.iter().map(|s| s.to_string()).collect(),
                armed: 0,
                native_announced_at: None,
                blocked: false,
                interrupt_hold_until: None,
            },
            idle: true,
            held: false,
            rewake: false,
        }
    }

    fn ring(id: &str) -> Action {
        Action::Ring { id: id.to_string() }
    }

    fn step(bell: &mut Bell, facts: &Facts, config: &DoorbellConfig, now: Instant) -> Action {
        bell.observe(facts);
        let action = decide(bell, facts, config, now);
        if let Action::Ring { .. } = action {
            bell.rang(now, facts.inbox.queued.clone());
        }
        action
    }

    /// Scenario: Feed the policy an empty inbox, then one queued message under
    /// each guard in turn (not Idle, a generation the deck is holding, an
    /// armed waiter, a Native announcement inside its grace). It must ring
    /// only once every guard passes, and never with an empty queue.
    #[spec("inbox/doorbell/013")]
    #[test]
    fn doorbell_013_rings_only_when_every_guard_passes() {
        let config = DoorbellConfig::default();
        let now = Instant::now();
        let bell = Bell::default();
        assert_eq!(decide(&bell, &facts(&[]), &config, now), Action::Nothing);
        let mut busy = facts(&["m1"]);
        busy.idle = false;
        assert_eq!(decide(&bell, &busy, &config, now), Action::Nothing);
        let mut held = facts(&["m1"]);
        held.held = true;
        assert_eq!(decide(&bell, &held, &config, now), Action::Nothing);
        let mut armed = facts(&["m1"]);
        armed.inbox.armed = 1;
        assert_eq!(decide(&bell, &armed, &config, now), Action::Nothing);
        let mut native = facts(&["m1"]);
        native.inbox.native_announced_at = Some(now);
        assert_eq!(decide(&bell, &native, &config, now), Action::Nothing);
        assert_eq!(
            decide(&bell, &native, &config, now + config.arm_grace),
            ring("m1")
        );
        assert_eq!(decide(&bell, &facts(&["m1"]), &config, now), ring("m1"));
    }

    /// Scenario: Leave two messages queued and step the policy through time.
    /// One ring covers both and names the oldest; it re-rings after each
    /// schedule delay, the last delay repeats, a fetch of the first rings for
    /// the second on the running schedule, and an emptied queue restarts the
    /// schedule for the next message, as does a queue holding none of the
    /// messages the last ring covered.
    #[spec("inbox/doorbell/014")]
    #[test]
    fn doorbell_014_coalesces_and_reschedules() {
        let config = DoorbellConfig {
            schedule: vec![Duration::from_secs(1), Duration::from_secs(2)],
            ..DoorbellConfig::default()
        };
        let t0 = Instant::now();
        let both = facts(&["m1", "m2"]);
        let mut bell = Bell::default();
        assert_eq!(step(&mut bell, &both, &config, t0), ring("m1"));
        let at = |ms| t0 + Duration::from_millis(ms);
        assert_eq!(step(&mut bell, &both, &config, at(999)), Action::Nothing);
        assert_eq!(step(&mut bell, &both, &config, at(1000)), ring("m1"));
        assert_eq!(step(&mut bell, &both, &config, at(2999)), Action::Nothing);
        assert_eq!(step(&mut bell, &both, &config, at(3000)), ring("m1"));
        assert_eq!(step(&mut bell, &both, &config, at(5000)), ring("m1"));
        let rest = facts(&["m2"]);
        assert_eq!(step(&mut bell, &rest, &config, at(5001)), Action::Nothing);
        assert_eq!(step(&mut bell, &rest, &config, at(7000)), ring("m2"));
        let empty = facts(&[]);
        assert_eq!(step(&mut bell, &empty, &config, at(7001)), Action::Nothing);
        assert!(bell.is_idle());
        assert_eq!(
            step(&mut bell, &facts(&["m3"]), &config, at(9001)),
            ring("m3")
        );
        // The agent fetched m3 before the deck confirmed that ring, and m4
        // arrived before a tick saw the queue empty: a ring none of whose
        // messages is still queued starts no schedule for m4.
        assert_eq!(
            step(&mut bell, &facts(&["m4"]), &config, at(9002)),
            ring("m4")
        );
    }

    /// Scenario: Ring once, then let the message be fetched while the agent is idle, busy, holding a draft or with a waiter armed. Nothing follows a ring that went: the policy decides nothing for an emptied queue under any of them, and owes no CR of its own.
    #[spec("inbox/doorbell/015")]
    #[test]
    fn doorbell_015_nothing_follows_a_ring_once_its_message_is_taken() {
        let config = DoorbellConfig::default();
        let now = Instant::now();
        for (why, tweak) in [
            ("idle", (|_: &mut Facts| {}) as fn(&mut Facts)),
            ("busy", |f: &mut Facts| f.idle = false),
            ("held", |f: &mut Facts| f.held = true),
            ("armed", |f: &mut Facts| f.inbox.armed = 1),
        ] {
            let mut bell = Bell::default();
            assert_eq!(step(&mut bell, &facts(&["m1"]), &config, now), ring("m1"));
            let mut taken = facts(&[]);
            tweak(&mut taken);
            assert_eq!(
                step(&mut bell, &taken, &config, now + Duration::from_secs(600)),
                Action::Nothing,
                "{why}"
            );
            assert!(bell.is_idle(), "{why}");
        }
    }

    /// Scenario: Ring for a message, then keep it queued past every schedule delay while the generation is held (the deck may not type into it, it settles, its doorbell is suspended, or the agent did not take the last Enter). The policy rings for none of it while held, and once the hold ends the next due ring goes, naming the message.
    #[spec("inbox/doorbell/017")]
    #[test]
    fn doorbell_017_a_held_generation_is_not_rung_until_the_hold_ends() {
        let config = DoorbellConfig {
            schedule: vec![Duration::from_secs(1)],
            ..DoorbellConfig::default()
        };
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut bell = Bell::default();
        assert_eq!(step(&mut bell, &facts(&["m1"]), &config, t0), ring("m1"));
        let mut held = facts(&["m1"]);
        held.held = true;
        for due in [1000, 5000, 60_000] {
            assert_eq!(step(&mut bell, &held, &config, at(due)), Action::Nothing);
        }
        assert_eq!(
            step(&mut bell, &facts(&["m1"]), &config, at(60_001)),
            ring("m1")
        );
    }

    /// Scenario: Ring for two messages, then fetch the first just as a ring for the second is due, and keep the second queued over several delays. Each due ring names the second message alone, one ring per delay, and the queue emptying ends the rings.
    #[spec("inbox/doorbell/018")]
    #[test]
    fn doorbell_018_a_ring_for_remaining_work_names_it_alone() {
        let config = DoorbellConfig {
            schedule: vec![Duration::from_secs(1)],
            ..DoorbellConfig::default()
        };
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut bell = Bell::default();
        assert_eq!(
            step(&mut bell, &facts(&["m1", "m2"]), &config, t0),
            ring("m1")
        );
        let rest = facts(&["m2"]);
        for due in [1000, 2000, 3000] {
            assert_eq!(step(&mut bell, &rest, &config, at(due)), ring("m2"));
            assert_eq!(
                step(&mut bell, &rest, &config, at(due + 1)),
                Action::Nothing,
                "one ring per due delay"
            );
        }
        let empty = facts(&[]);
        assert_eq!(step(&mut bell, &empty, &config, at(3001)), Action::Nothing);
        assert_eq!(step(&mut bell, &empty, &config, at(9000)), Action::Nothing);
    }

    /// PR #1735 review: a native component that announces while a ring waits
    /// for the writer stops it, as an armed waiter does, until its arm grace
    /// has passed.
    #[test]
    fn a_ring_waiting_for_the_writer_yields_to_a_native_announcement() {
        let config = DoorbellConfig::default();
        let now = Instant::now();
        let mut inbox = facts(&["m1"]).inbox;
        assert!(ring_still_admitted(&inbox, &config, now));
        inbox.native_announced_at = Some(now);
        assert!(!ring_still_admitted(&inbox, &config, now));
        assert!(ring_still_admitted(&inbox, &config, now + config.arm_grace));
        inbox.armed = 1;
        assert!(!ring_still_admitted(
            &inbox,
            &config,
            now + config.arm_grace
        ));
    }

    /// Scenario: Parse the doorbell's environment overrides, including bad
    /// values. Valid values replace the defaults, a schedule keeps its order,
    /// and anything unparsable or zero leaves the default in place.
    #[spec("inbox/doorbell/016")]
    #[test]
    fn doorbell_016_env_overrides() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        let config = DoorbellConfig::from_lookup(env(&[
            (ENV_TICK_MS, "25"),
            (ENV_SCHEDULE_MS, "300, 500,700"),
            (ENV_ARM_GRACE_MS, "0"),
            (ENV_REWAKE_AFTER_MS, "90000"),
        ]));
        assert_eq!(config.tick, Duration::from_millis(25));
        assert_eq!(config.rewake_after, Duration::from_secs(90));
        assert_eq!(config.delay_after(1), Duration::from_millis(300));
        assert_eq!(config.delay_after(3), Duration::from_millis(700));
        assert_eq!(config.delay_after(9), Duration::from_millis(700));
        assert_eq!(config.arm_grace, Duration::ZERO);
        let bad = DoorbellConfig::from_lookup(env(&[
            (ENV_TICK_MS, "0"),
            (ENV_SCHEDULE_MS, "300,,x"),
            (ENV_ARM_GRACE_MS, "soon"),
            (ENV_REWAKE_AFTER_MS, "0"),
        ]));
        assert_eq!(bad, DoorbellConfig::default());
        assert_eq!(
            doorbell_line_naming("m-k3xzq2ab-0f3c9a71d2e4b850", "/opt/deck/dot-agent-deck"),
            " dot-agent-deck: message m-k3xzq2ab-0f3c9a71d2e4b850 waiting, run: /opt/deck/dot-agent-deck inbox fetch"
        );
        // Issue #1730: the line names the deck this daemon runs from, the
        // word every other instruction to an agent uses, never a bare name
        // the agent's own `$PATH` resolves.
        let bin = crate::platform::paths::binary_name();
        assert!(bin.contains('/'), "{bin}");
        assert_eq!(
            doorbell_line("m-k3xzq2ab-0f3c9a71d2e4b850"),
            doorbell_line_naming("m-k3xzq2ab-0f3c9a71d2e4b850", &bin)
        );
    }

    /// Issue #2385: a tick rings on the idle admission when there is one, on
    /// the busy admission only once the busy bound has tripped, and on
    /// neither otherwise; and the busy bound trips only for a busy status
    /// that nothing refreshed, so an agent whose card keeps taking frames is
    /// never rung on it.
    #[test]
    fn a_busy_status_nothing_refreshed_past_the_bound_admits_a_ring() {
        use crate::state::{DoorbellAdmission, ReadinessLevel};
        let idle = DoorbellAdmission::for_test(4, ReadinessLevel::Ready);
        let busy = DoorbellAdmission::for_test(7, ReadinessLevel::Ready);
        assert_eq!(ring_admission(Some(idle), None, false), (Some(idle), false));
        assert_eq!(
            ring_admission(Some(idle), Some(busy), true),
            (Some(idle), false),
            "an idle admission wins"
        );
        assert_eq!(
            ring_admission(None, Some(busy), false),
            (None, false),
            "a busy agent inside the bound is not rung"
        );
        assert_eq!(
            ring_admission(None, Some(busy), true),
            (Some(busy), true),
            "past the bound the busy admission rings"
        );
        assert_eq!(ring_admission(None, None, true), (None, false));

        // The quiet clock behind `silent`: a frame restarts it.
        let after = Duration::from_secs(900);
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let frame = |s: i64| crate::state::CardActivity {
            newest_stamp: chrono::DateTime::<chrono::Utc>::from_timestamp(s, 0).unwrap(),
            native_hook_at: None,
        };
        let mut quiet = QuietClock::default();
        assert!(!quiet.observe(Some("m1"), true, Some(frame(1)), at(0), after));
        assert!(!quiet.observe(Some("m1"), true, Some(frame(2)), at(600), after));
        assert!(
            !quiet.observe(Some("m1"), true, Some(frame(2)), at(1499), after),
            "a frame at 600 s restarted the bound"
        );
        assert!(quiet.observe(Some("m1"), true, Some(frame(2)), at(1500), after));
        // What the policy then decides: an idle fact built from the busy
        // admission rings for the oldest message.
        let config = DoorbellConfig::default();
        assert_eq!(
            decide(&Bell::default(), &facts(&["m1"]), &config, at(1500)),
            ring("m1")
        );
    }

    /// Scenario: Step the re-wake clock (issue #2385) over one queued message
    /// and the policy over an agent whose registered native waiter keeps that
    /// message queued. Before the bound the waiter holds the ring as before;
    /// once the oldest message has been the oldest for the bound, the policy
    /// rings for it, while an incompatible integration, a fresh announcement
    /// or hand-over inside the arm grace, a busy agent and a held generation
    /// still hold it. A new oldest message, or an empty queue, starts the
    /// clock again.
    #[spec("inbox/doorbell/065")]
    #[test]
    fn doorbell_065_mail_left_queued_past_the_bound_rings_past_a_registered_waiter() {
        let after = Duration::from_secs(300);
        let config = DoorbellConfig {
            rewake_after: after,
            ..DoorbellConfig::default()
        };
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);

        let mut clock = RewakeClock::default();
        assert!(!clock.observe(Some("m1"), at(0), after));
        assert!(!clock.observe(Some("m1"), at(299), after));
        assert!(
            clock.observe(Some("m1"), at(300), after),
            "the bound passed"
        );
        assert!(
            clock.observe(Some("m1"), at(900), after),
            "and stays passed"
        );
        assert!(
            !clock.observe(Some("m2"), at(901), after),
            "something took the oldest message: the next one waits the bound itself"
        );
        assert!(clock.observe(Some("m2"), at(1201), after));
        assert!(!clock.observe(None, at(1202), after), "an empty queue");
        assert!(
            !clock.observe(Some("m2"), at(1203), after),
            "mail queued again after an empty queue starts again"
        );

        // A registered waiter holds the ring until the bound passes.
        let bell = Bell::default();
        let mut armed = facts(&["m1"]);
        armed.inbox.armed = 1;
        assert_eq!(decide(&bell, &armed, &config, at(0)), Action::Nothing);
        armed.rewake = true;
        assert_eq!(decide(&bell, &armed, &config, at(300)), ring("m1"));
        assert!(!ring_still_admitted(&armed.inbox, &config, at(300)));
        assert!(ring_admitted(&armed.inbox, &config, at(300), true));

        // What still holds a re-wake.
        let mut blocked = armed.clone();
        blocked.inbox.blocked = true;
        assert_eq!(
            decide(&bell, &blocked, &config, at(300)),
            Action::Nothing,
            "an incompatible integration gets no ring"
        );
        let mut handing = armed.clone();
        handing.inbox.native_announced_at = Some(at(299));
        assert_eq!(
            decide(&bell, &handing, &config, at(300)),
            Action::Nothing,
            "a hand-over or announcement inside the arm grace is on its way"
        );
        assert_eq!(
            decide(&bell, &handing, &config, at(299) + config.arm_grace),
            ring("m1")
        );
        let mut busy = armed.clone();
        busy.idle = false;
        assert_eq!(
            decide(&bell, &busy, &config, at(300)),
            Action::Nothing,
            "a busy agent is never rung"
        );
        let mut held = armed.clone();
        held.held = true;
        assert_eq!(decide(&bell, &held, &config, at(300)), Action::Nothing);
        assert_eq!(
            decide(&bell, &armed.clone(), &config, at(300)),
            ring("m1"),
            "the re-wake rings on the doorbell's own schedule"
        );
        let mut rung = Bell::default();
        rung.rang(at(300), vec!["m1".to_string()]);
        assert_eq!(
            decide(&rung, &armed, &config, at(301)),
            Action::Nothing,
            "and waits the schedule's delay before ringing again"
        );
        assert_eq!(
            decide(&rung, &armed, &config, at(300) + config.delay_after(1)),
            ring("m1")
        );
        assert_eq!(DEFAULT_REWAKE_AFTER, Duration::from_secs(300));
    }
}
