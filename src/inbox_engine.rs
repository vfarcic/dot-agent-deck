//! PRD #1666 design v3.2 §13 step 4: the hub's receipt engine — one attempt
//! model (`crate::inbox_attempts`) per agent generation, driving delivery for
//! every receiver: since PRD #1666 part 3 (H5) the receipt policy is the only
//! one.
//!
//! A child of [`super`] (the hub): every function here runs under the hub's
//! lock on its [`HubState`], and none does file IO. Spool IO — the generation
//! directory a registration needs, the exact lookups before a lapse and the
//! removal of reclaimed evidence — runs off the executor and outside the lock,
//! in the hub methods that call in here.
//!
//! **One policy.** A message is handed to a receipt receiver only while its
//! inbox copy is queued for the receiver's agent. The attempt model decides
//! everything after that, and [`sync`] mirrors each of its decisions into the
//! inbox: a settle acknowledges (or claims an offer), rule 3 queues the
//! message again, an undeliverable verdict retires it. (PRD #1666 part 3, H5
//! removed the legacy policy that once owned some assignments instead.)
//!
//! **The adapter floor (§11).** A generation's [`Floor`] holds what the deck
//! knows of its integration: the capability probe's verdict, a registration
//! refused below [`super::ADAPTER_INTEGRATION`], and the readiness deadline.
//! While the integration is incompatible no component of the generation is
//! registered, so nothing is handed to it, and its doorbell stays silent; mail
//! waits queued.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use super::{
    AgentKey, BroadcastMsg, HubState, InboxAttentionItem, InboxCardNotices, LATE_ACK_SUBJECT,
    WaiterSignal, kind_sender_label, render_marked,
};
use crate::agent_pty::{TurnEdge, TurnSeen};
use crate::event::{
    InboxAttemptCaps, InboxAttemptRef, InboxBudget, InboxComponent, InboxCorrectable,
    InboxDelivery, InboxDeliveryAttempt, InboxGrant, InboxIssued, InboxNotice, InboxRebound,
    InboxRegistered, InboxStreamControl, InboxWaitReply,
};
use crate::inbox::{AckHow, Consumer, MessageState, UndeliverableReason};
use crate::inbox_attempts::{
    AttemptModel, CommitTargetRefusal, Effect, HandOverRefusal, LapseCheck, Limits,
    MessageState as Delivery, ResumeAnswer, Rx, Slot, Stage, TurnView, UncertainReason,
    UndeliverableReason as Verdict,
};
use crate::inbox_display::{AttentionKind, IntegrationNotice};
use crate::inbox_receipt::{EvidenceStore, GenerationSpool, RecordScanner};

/// How many lines may wait for one receipt stream's connection task. A line
/// that finds the queue full is dropped ([`flush`]); the stream itself stays
/// open, so a dropped revoke is sent again by the clock
/// ([`AttemptModel::revokes_due`]), and [`dispatch`] issues no hand-out a
/// full queue would drop.
pub(super) const RECEIPT_SIGNAL_CAPACITY: usize = 64;

/// PRD #1666 §11: how long after spawn a generation whose adapter declares
/// the floor may go without a registration before its card says the
/// integration has not connected yet. Its own deadline, not the 10 s native
/// arm grace.
pub const ARM_DEADLINE: Duration = Duration::from_secs(120);

/// Overrides [`ARM_DEADLINE`], in milliseconds.
pub const ENV_ARM_DEADLINE_MS: &str = "DOT_AGENT_DECK_INBOX_ARM_DEADLINE_MS";

/// [`ARM_DEADLINE`] or its override.
pub fn arm_deadline_from_env() -> Duration {
    std::env::var(ENV_ARM_DEADLINE_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(ARM_DEADLINE, crate::inbox::override_millis)
}

/// Overrides [`crate::inbox_attempts::NOT_STARTED_AFTER`], in milliseconds.
pub const ENV_NOT_STARTED_MS: &str = "DOT_AGENT_DECK_INBOX_NOT_STARTED_MS";

/// [`crate::inbox_attempts::NOT_STARTED_AFTER`] or its override.
pub fn not_started_after_from_env() -> Duration {
    std::env::var(ENV_NOT_STARTED_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(
            crate::inbox_attempts::NOT_STARTED_AFTER,
            crate::inbox::override_millis,
        )
}

/// Issue #2944: how long after the person interrupted an agent's turn its
/// waiting messages are held back, unless the person prompts it first. They
/// interrupted it to say something else, and a message handed over at once
/// would start the agent on other work before they could.
pub const INTERRUPT_HOLD: Duration = Duration::from_secs(60);

/// Overrides [`INTERRUPT_HOLD`], in milliseconds.
pub const ENV_INTERRUPT_HOLD_MS: &str = "DOT_AGENT_DECK_INBOX_INTERRUPT_HOLD_MS";

/// [`INTERRUPT_HOLD`] or its override.
pub fn interrupt_hold_from_env() -> Duration {
    std::env::var(ENV_INTERRUPT_HOLD_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(INTERRUPT_HOLD, crate::inbox::override_millis)
}

/// PRD #1666 G3: how many exited generations the turn clocks remember. A
/// turn edge delayed past its generation's exit is refused while that key is
/// still among them; the oldest is forgotten when the ring is full. The
/// registry checks the edge's owner and the daemon hands it here inside one
/// ingest, so the memory only has to outlast that, not hours.
pub(super) const EXITED_TURN_KEYS: usize = 1024;

/// Issue #2133: how long after a turn ends a once-waiter armed before it
/// still waits for the waiter Claude's `Stop` hook arms. That one registered
/// 7 to 35 ms after the turn's Idle in every measured run, under three
/// busy-loop processes per CPU.
pub(super) const STOP_ARM_GRACE: Duration = Duration::from_secs(5);

/// PRD #1666 G3: one generation's turns, as its own hook reports reached the
/// daemon. Kept apart from [`Gen`]: an edge creates no receipt generation,
/// and a registration reads the clock without resetting it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct TurnClock {
    pub(super) busy: bool,
    /// Set only when a turn under way ends.
    pub(super) idle_since: Option<Instant>,
    /// Issue #2133: when the latest turn started, kept after it ends.
    pub(super) started_at: Option<Instant>,
    /// The registry's order of the last edge applied; an older one is
    /// ignored.
    pub(super) seq: u64,
}

/// The receiver slot a component registers in (§4; part 2 §2.1): a stream
/// for OpenCode and Pi, a once-waiter for Claude's `asyncRewake` waiter, a
/// hook for Claude's prompt hook and, since part 3's H4, for Codex's hooks and
/// for a model-run `inbox fetch` in a Codex or other agent's pane, and
/// since PRD #211 for Antigravity's hooks. A
/// hook is registered by its own fetch and is handed what that fetch asked
/// for, once: no component's hook is a native wake.
pub(super) fn slot_for(component: InboxComponent) -> Option<Slot> {
    match component {
        InboxComponent::OpenCodePlugin => Some(Slot::OpencodeTui),
        InboxComponent::OpenCodeMini => Some(Slot::OpencodeServer),
        InboxComponent::PiExtension => Some(Slot::Pi),
        InboxComponent::ClaudeWaiter => Some(Slot::OnceWaiter),
        InboxComponent::ClaudeHooks
        | InboxComponent::CodexHooks
        | InboxComponent::AntigravityHooks
        | InboxComponent::Other => Some(Slot::Hook),
    }
}

/// Whether `component` registers as a one-shot receiver (part 2 §2.4): one
/// batch on one connection, then its stage reports, then it exits.
pub(super) fn one_shot_component(component: InboxComponent) -> bool {
    matches!(slot_for(component), Some(Slot::OnceWaiter | Slot::Hook))
}

fn slot_name(slot: Slot) -> &'static str {
    match slot {
        Slot::OpencodeServer => "opencode_server",
        Slot::OpencodeTui => "opencode_tui",
        Slot::Pi => "pi",
        Slot::OnceWaiter => "once_waiter",
        Slot::Hook => "hook",
    }
}

/// What the deck knows of one generation's integration (§11).
#[derive(Debug, Default)]
pub(super) struct Floor {
    /// The generation's adapter declares the floor: without a registration
    /// by this instant the card says it has not connected yet.
    pub(super) arm_by: Option<Instant>,
    pub(super) registered: bool,
    /// PRD #2050: when the integration last registered, so a check for a
    /// running agent's integration counts a registration from that agent's
    /// current process and not one from before it restarted.
    pub(super) registered_at: Option<Instant>,
    /// The capability probe proved the agent's CLI lacks the flag.
    pub(super) cli_too_old: bool,
    /// A registration declared a missing or lower integration.
    pub(super) adapter_too_old: bool,
    /// Part 2 §2.7: a one-shot receiver (a Claude hook or waiter) declared
    /// no [`super::HOOK_INTEGRATION`], or a lower one: the agent's hooks run
    /// an older dot-agent-deck.
    pub(super) hooks_too_old: bool,
    /// PRD #1666 part 3 (H5): whose hooks [`Self::hooks_too_old`] refused, when
    /// the deck knows: the card names that agent's own `hooks install`, and
    /// none when it does not know the agent.
    pub(super) hooks_too_old_agent: Option<crate::event::AgentType>,
    /// PRD #1666 part 3 (R-3): the agent whose hook lines from this
    /// generation carry no version stamp, so its hooks run a dot-agent-deck
    /// from before the deck's messages, which never asks for them. A notice,
    /// not a block: the doorbell still asks the model to run
    /// `dot-agent-deck inbox fetch`, which hands the mail over without the
    /// hooks. A stamped line from the generation clears it, as does a
    /// registration.
    pub(super) hooks_unstamped: Option<crate::event::AgentType>,
    /// The deck could not rewrite the generation's integration files as it
    /// started (`refresh_for_spawn`), so restarting does not update them:
    /// the notice in that integration's words.
    pub(super) refresh_failed: Option<IntegrationNotice>,
}

impl Floor {
    fn notice(&self, now: Instant) -> Option<IntegrationNotice> {
        if self.cli_too_old {
            Some(IntegrationNotice::CliTooOld)
        } else if let Some(notice) = self.refresh_failed.filter(|_| !self.registered) {
            Some(notice)
        } else if self.hooks_too_old || self.hooks_unstamped.is_some() {
            Some(IntegrationNotice::HooksTooOld)
        } else if self.adapter_too_old {
            Some(IntegrationNotice::AdapterTooOld)
        } else if !self.registered && self.arm_by.is_some_and(|by| now >= by) {
            Some(IntegrationNotice::NotArmed)
        } else {
            None
        }
    }

    /// Incompatible: nothing is handed to the generation and its doorbell is
    /// silent. `not_armed` is readiness, not incompatibility.
    pub(super) fn blocks(&self) -> bool {
        self.cli_too_old || self.adapter_too_old || self.hooks_too_old
    }
}

/// What a receipt receiver's connection is for (part 2 §2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkKind {
    /// A receipt stream: pushed every hand-out its queue has room for.
    Stream,
    /// Claude's once-waiter: pushed exactly one batch, then spent.
    Once { spent: bool },
    /// A hook: issued what its own fetch asked for, never pushed anything.
    Hook,
}

/// One live receipt receiver's connection.
pub(super) struct Link {
    pub(super) conn_id: u64,
    pub(super) tx: mpsc::Sender<WaiterSignal>,
    pub(super) component: InboxComponent,
    pub(super) doorbell_only: bool,
    pub(super) kind: LinkKind,
    /// When it registered (issue #2133, [`Receipts::once_hold_until`]).
    pub(super) registered_at: Instant,
    /// Issue #2133: a once-waiter a compaction's `SessionStart` armed.
    pub(super) compaction: bool,
    /// Issue #2620: the receiver honours the verbatim mark
    /// ([`super::VERBATIM_INTEGRATION`], [`honour_verbatim`]).
    pub(super) verbatim: bool,
}

impl Link {
    /// Whether [`dispatch`] may push a hand-out to it: an unspent once-waiter,
    /// or a stream that takes pushed mail. A hook never.
    fn takes_pushes(&self) -> bool {
        match self.kind {
            LinkKind::Stream => !self.doorbell_only,
            LinkKind::Once { spent } => !spent,
            LinkKind::Hook => false,
        }
    }
}

/// Part 2 §2.4: a once-waiter's batch, issued under the lock and held there
/// until its caps files are written off it. `permit` is the room on the
/// waiter's queue reserved at issue.
pub(super) struct Staged {
    pub(super) key: AgentKey,
    pub(super) rx: Rx,
    pub(super) conn_id: u64,
    pub(super) permit: mpsc::OwnedPermit<WaiterSignal>,
    pub(super) batch: Vec<InboxDelivery>,
    pub(super) spool: Option<Arc<GenerationSpool>>,
}

/// An attempt whose spool files go once the lock is released, with how many
/// times removing them has failed so far.
pub(super) struct Removal {
    pub(super) spool: Arc<GenerationSpool>,
    pub(super) id: String,
    pub(super) a: u32,
    pub(super) e: u32,
    pub(super) failures: u32,
}

/// How many times a removal is tried, on the clock's ticks, before the deck
/// stops and logs it: its files then stay until the generation's whole spool
/// directory goes at exit.
pub(super) const REMOVAL_TRIES: u32 = 3;

/// Queue the spool files of `id`'s attempt `(a, e)` for removal once the
/// lock is released.
fn remove_later(st: &mut HubState, spool: Arc<GenerationSpool>, id: String, a: u32, e: u32) {
    st.receipts.removals.push(Removal {
        spool,
        id,
        a,
        e,
        failures: 0,
    });
}

/// The evidence a generation's attempts publish into its spool.
///
/// U1 (R2-fix3): the store and the scanner have a lock each. The scanner's
/// is held across the spool's file IO, and is taken only off the hub's lock;
/// the store's is held for no spool file IO (in-memory work, and the OS
/// randomness issuing a cap draws), a scan taking it for each admission
/// ([`crate::inbox_receipt::Admit`]), so the hub's lock, which takes the
/// store's, does not wait on a stalled spool read.
pub(super) struct Evidence {
    pub(super) store: Mutex<EvidenceStore>,
    pub(super) scanner: Mutex<Option<RecordScanner>>,
}

impl Evidence {
    pub(super) fn store(&self) -> std::sync::MutexGuard<'_, EvidenceStore> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One agent generation's delivery on receipts.
pub(super) struct Gen {
    pub(super) model: AttemptModel,
    pub(super) spool: Option<Arc<GenerationSpool>>,
    pub(super) evidence: Arc<Evidence>,
    pub(super) links: HashMap<Rx, Link>,
    /// §3: the generation's receipts cannot be recorded; sticky until exit.
    pub(super) degraded: Option<String>,
    /// §7: hand-outs are paused for room in the evidence store.
    pub(super) paused: bool,
    /// Delegated tasks whose orchestrator was told their delivery is
    /// uncertain (§6.6), so a later commit can correct it, at most once, while
    /// the task's delegate watch remains. An id goes when the watch does
    /// ([`forget_uncertain`]): a delegation with `--supersede` that retires it
    /// ends the watch-based route, leaving a later commit only a retained
    /// cancelled-task record to correct through, if the task has one. An id
    /// also goes when that correction is sent ([`delivered_after_all`]).
    /// Issue #1816: an id is added only while its task has a delegate watch
    /// and goes with it, so the set holds at most one id per live watch, not
    /// one per task the generation was ever handed.
    pub(super) uncertain_told: HashSet<String>,
}

/// Every generation's receipt state, held in [`HubState::receipts`].
pub(super) struct Receipts {
    pub(super) limits: Limits,
    pub(super) gens: HashMap<AgentKey, Gen>,
    pub(super) floors: HashMap<AgentKey, Floor>,
    /// The card notices last broadcast per generation.
    pub(super) told: HashMap<AgentKey, InboxCardNotices>,
    /// Reclaimed attempts whose spool files go once the lock is released.
    pub(super) removals: Vec<Removal>,
    /// Removals that failed, tried again on the clock's next tick.
    pub(super) failed_removals: Vec<Removal>,
    /// Part 2 §2.5: revoked one-shot attempts whose revoke markers are
    /// written once the lock is released, with their generation.
    pub(super) markers: Vec<(AgentKey, Arc<GenerationSpool>, String, u32, u32)>,
    /// Part 2 §2.4: once batches waiting for their caps files.
    pub(super) staged: Vec<Staged>,
    pub(super) arm_deadline: Duration,
    /// When the clock last read the spools ([`tick`]).
    pub(super) last_check: Option<Instant>,
    /// PRD #1666 G3: every generation's turn clock ([`note_turn`]).
    pub(super) turns: HashMap<AgentKey, TurnClock>,
    /// Generations that exited, newest last, at most [`EXITED_TURN_KEYS`].
    pub(super) exited_turns: VecDeque<AgentKey>,
    /// Issue #2944: [`INTERRUPT_HOLD`], or its override.
    pub(super) interrupt_hold: Duration,
    /// Issue #2944: when the person last interrupted each generation, while
    /// that still holds its messages back ([`Self::interrupt_hold_until`]).
    pub(super) interrupts: HashMap<AgentKey, Instant>,
    /// TEST knob ([`super::ENV_TEST_PAUSE_WAITER_DELIVERY`]): [`dispatch`]
    /// hands nothing over, whoever calls it, the clock included.
    pub(super) paused: bool,
}

impl Receipts {
    pub(super) fn new(limits: Limits, arm_deadline: Duration) -> Self {
        Receipts {
            limits,
            gens: HashMap::new(),
            floors: HashMap::new(),
            told: HashMap::new(),
            removals: Vec::new(),
            failed_removals: Vec::new(),
            markers: Vec::new(),
            staged: Vec::new(),
            arm_deadline,
            last_check: None,
            turns: HashMap::new(),
            exited_turns: VecDeque::new(),
            interrupt_hold: interrupt_hold_from_env(),
            interrupts: HashMap::new(),
            paused: false,
        }
    }

    /// PRD #1666 G3: what `key`'s turn clock reads now; a generation that
    /// reported no turn reads idle, never seen busy.
    pub(super) fn turn_view(&self, key: &AgentKey) -> TurnView {
        self.turns
            .get(key)
            .map_or_else(TurnView::default, |clock| TurnView {
                busy: clock.busy,
                idle_since: clock.idle_since,
            })
    }

    /// Issue #2133: until when a once-waiter registered at `registered` is
    /// handed nothing, if it is held: it was armed before `key`'s latest turn
    /// started, or, armed by a compaction's `SessionStart` (`compaction`),
    /// before that turn ended. Claude Code takes a wake that lands mid-turn
    /// into the running turn as a queued command: no prompt hook runs for
    /// it, so nothing can confirm it (measured on 2.1.328 and 2.1.329), and
    /// the model may finish the turn it was on without acting on it. A waiter
    /// armed before the turn that exits as the turn ends did not wake Claude
    /// in three of five runs either. So the batch is left to the waiter
    /// Claude's `Stop` hook arms when the turn ends, which supersedes this
    /// one. Any other waiter armed during the turn is not held: the `Stop`
    /// hook's own can reach the deck before that hook's Idle does.
    ///
    /// The hold ends at the earlier of one ack-wait from the turn's start,
    /// for a turn whose end the deck never sees, and [`STOP_ARM_GRACE`] after
    /// the turn ended, for an end no `Stop` hook follows (a prompt another
    /// hook blocked, #2347): the older waiter is then the only one.
    pub(super) fn once_hold_until(
        &self,
        key: &AgentKey,
        registered: Instant,
        compaction: bool,
    ) -> Option<Instant> {
        let clock = self.turns.get(key)?;
        let started = clock.started_at?;
        let cap = started + self.limits.ack_wait;
        let ended = clock
            .idle_since
            .filter(|ended| !clock.busy && *ended >= started);
        let before_end = ended.is_none_or(|ended| registered < ended);
        if !(registered < started || (compaction && before_end)) {
            return None;
        }
        Some(ended.map_or(cap, |ended| (ended + STOP_ARM_GRACE).min(cap)))
    }

    /// Issue #2944: until when `key`'s waiting messages are held back since
    /// the person interrupted its turn, if they are.
    pub(super) fn interrupt_hold_until(&self, key: &AgentKey) -> Option<Instant> {
        self.interrupts
            .get(key)
            .map(|interrupted| *interrupted + self.interrupt_hold)
    }

    /// The generation's floor blocks delivery (§11).
    pub(super) fn blocked(&self, key: &AgentKey) -> bool {
        self.floors.get(key).is_some_and(Floor::blocks)
    }

    /// When the next withheld attempt's staging runs out: the deadline
    /// [`expire_staging`] keeps, which the clock waits for even while a tick
    /// it started is still in spool IO (U1, R2-fix3).
    pub(super) fn staging_due_at(&self) -> Option<Instant> {
        self.gens
            .values()
            .filter_map(|generation| generation.model.staging_due_at())
            .min()
    }

    /// The earliest instant [`tick`] has something to do for.
    pub(super) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let open = self.gens.values().any(|generation| {
            generation.model.ids().iter().any(|id| {
                generation
                    .model
                    .state(id)
                    .is_some_and(|state| !state.is_terminal())
            })
        });
        let step = (self.limits.possess_ttl / 3)
            .min(self.limits.ack_wait / 2)
            .max(Duration::from_millis(20));
        let arm = self
            .floors
            .values()
            .filter(|floor| !floor.registered)
            .filter_map(|floor| floor.arm_by)
            .filter(|by| *by > now)
            .min();
        // §3: an attempt that just lost possession is checked in the spool
        // soon, so its repeat (or its settling receipt) is not left waiting
        // for the next ordinary step; at most once a second while one waits.
        let checking = self.gens.values().any(|generation| {
            !generation.model.lapse_candidates(now).is_empty()
                || !generation.model.verify_candidates(now).is_empty()
        });
        let check = checking.then(|| {
            self.last_check
                .map_or(now, |at| at + step.min(Duration::from_secs(1)))
                .max(now)
        });
        // r8k R8G-04: a revoke still owed an answer is sent again by the
        // clock, also for a terminal message, which `open` does not count.
        let revoke = self
            .gens
            .values()
            .filter_map(|generation| generation.model.revoke_due_at())
            .min()
            .map(|due| due.max(now));
        // C-1, C-4: a fenced one-shot attempt becomes a verify candidate
        // once its approval and, for a once-waiter, the turn clock's
        // possession have run out.
        let verify = self
            .gens
            .values()
            .filter_map(|generation| generation.model.verify_due_at(now))
            .min();
        // R2F-R01: a withheld attempt is released not handed when its
        // staging runs out.
        let staging = self.staging_due_at().map(|due| due.max(now));
        // A removal that failed is tried again on the next tick.
        let retry = (!self.failed_removals.is_empty()).then(|| now + step);
        // C-3: a hook receiver is closed when its hold runs out.
        let hold = self
            .gens
            .values()
            .filter_map(|generation| generation.model.hold_due_at())
            .min()
            .map(|due| due.max(now));
        // Issue #2133: a once-waiter held back since a turn started is
        // handed what waits for it when the hold runs out.
        let once_hold = self
            .gens
            .iter()
            .flat_map(|(key, generation)| {
                generation
                    .links
                    .values()
                    .filter(|link| matches!(link.kind, LinkKind::Once { spent: false }))
                    .filter_map(move |link| {
                        self.once_hold_until(key, link.registered_at, link.compaction)
                    })
            })
            .filter(|until| *until > now)
            .min();
        // Issue #2944: what an interrupt held back is handed over when its
        // hold runs out.
        let interrupt_hold = self
            .interrupts
            .keys()
            .filter_map(|key| self.interrupt_hold_until(key))
            .filter(|until| *until > now)
            .min();
        // PRD #1666 G3: a not-started attention falls due on its own instant.
        let not_started = self
            .gens
            .iter()
            .filter_map(|(key, generation)| {
                generation.model.not_started_due_at(self.turn_view(key))
            })
            .min()
            .map(|due| due.max(now));
        [
            open.then(|| now + step),
            arm,
            check,
            revoke,
            verify,
            hold,
            staging,
            retry,
            not_started,
            once_hold,
            interrupt_hold,
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

/// A line to write to one receipt stream once the lock is released, with the
/// room in that stream's queue it was given under the lock (auditor R9T-A02):
/// a line holding its place cannot be crowded out by another pass's lines
/// before it is written.
pub(super) type Outbox = Vec<(mpsc::OwnedPermit<WaiterSignal>, InboxWaitReply)>;

/// Room for one line on `tx`'s queue, held until the line is written or the
/// room given back; `None` while the queue is full or gone.
fn room(tx: &mpsc::Sender<WaiterSignal>) -> Option<mpsc::OwnedPermit<WaiterSignal>> {
    tx.clone().try_reserve_owned().ok()
}

fn send(out: &mut Outbox, link: &Link, reply: InboxWaitReply) {
    match room(&link.tx) {
        Some(permit) => out.push((permit, reply)),
        None => debug!("inbox: a receipt stream is not taking its lines"),
    }
}

/// The generation for `key`, created with `spool` (or degraded by `spool`'s
/// error) when it does not exist yet.
pub(super) fn generation_mut<'a>(
    st: &'a mut HubState,
    key: &AgentKey,
    spool: Option<Result<Arc<GenerationSpool>, String>>,
) -> &'a mut Gen {
    let limits = st.receipts.limits;
    let turn = st.receipts.turn_view(key);
    let missing = match &st.spool_error {
        Some(error) => format!("the receipt spool could not start: {error}"),
        None => "the deck has no receipt spool".to_string(),
    };
    st.receipts.gens.entry(key.clone()).or_insert_with(|| {
        let (spool, mut degraded) = match spool {
            Some(Ok(spool)) => (Some(spool), None),
            Some(Err(error)) => (None, Some(error)),
            None => (None, Some(missing)),
        };
        // §3: a generation the deck cannot read the receipts of is degraded,
        // and its lapses follow the degraded policy rather than a check.
        let scanner = spool.as_ref().and_then(|spool| match spool.scanner() {
            Ok(scanner) => Some(scanner),
            Err(error) => {
                degraded.get_or_insert_with(|| format!("could not read receipts: {error}"));
                None
            }
        });
        // C-1: a once-waiter attempt's possession reads the turn clock, which
        // may have run before the generation's first registration.
        let mut model = AttemptModel::new(limits, 1);
        model.turn(Instant::now(), turn);
        let evidence = Arc::new(Evidence {
            store: Mutex::new(EvidenceStore::default()),
            scanner: Mutex::new(scanner),
        });
        // PRD #2662 M3 (audit H2): a generation on an agent host checks the
        // records its host relays against this store before writing them.
        if let Some(mirror) = spool.as_ref().and_then(|spool| spool.mirror()) {
            let weak = Arc::downgrade(&evidence);
            mirror.evidence(Arc::new(move |body| match weak.upgrade() {
                Some(evidence) => evidence.store().check(body),
                None => crate::inbox_receipt::Admission::NotIssued,
            }));
        }
        Gen {
            model,
            spool,
            evidence,
            links: HashMap::new(),
            degraded,
            paused: false,
            uncertain_told: HashSet::new(),
        }
    })
}

/// PRD #1666 part 3 (H4): who a receipt registration speaks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Registrant {
    /// The agent's own integration — its stream, waiter or hook — which
    /// proves that integration current, so it clears the floor's verdicts.
    Integration,
    /// A model-run `inbox fetch`: it proves nothing about the agent's hooks
    /// or adapter, so the floor's verdicts and its readiness stand.
    Cli,
}

/// T8: a receipt receiver registers for `key`. For a stream, the slot's
/// previous incarnation is retired and its open attempts wait for this
/// registration's resume answer; a once-waiter supersedes the previous one,
/// and a hook supersedes nothing (C-2, C-3).
#[allow(clippy::too_many_arguments)]
pub(super) fn register(
    st: &mut HubState,
    key: &AgentKey,
    component: InboxComponent,
    registrant: Registrant,
    doorbell_only: bool,
    resumed: bool,
    conn_id: u64,
    tx: mpsc::Sender<WaiterSignal>,
    spool: Option<Result<Arc<GenerationSpool>, String>>,
    now: Instant,
) -> Option<InboxWaitReply> {
    let slot = slot_for(component)?;
    if registrant == Registrant::Integration {
        let floor = st.receipts.floors.entry(key.clone()).or_default();
        floor.registered = true;
        floor.registered_at = Some(now);
        floor.adapter_too_old = false;
        floor.hooks_too_old = false;
        floor.hooks_too_old_agent = None;
        floor.hooks_unstamped = None;
        floor.cli_too_old = false;
        floor.refresh_failed = None;
    }
    let grant_ttl = st.receipts.limits.grant_ttl();
    let generation = generation_mut(st, key, spool);
    let registration = generation.model.register(now, slot, resumed);
    // r8k R8G-03: commit authority only, for the new watcher to publish a
    // late commit its predecessor died with; it strips the cap before the
    // component sees the line. An attempt whose caps the store no longer
    // holds is left out: there is no authority to hand back.
    let correctable: Vec<InboxCorrectable> = {
        let store = generation.evidence.store();
        registration
            .correctable
            .iter()
            .filter_map(|(id, a, e)| {
                let caps = store.caps(id, *a, *e)?;
                Some(InboxCorrectable {
                    id: id.clone(),
                    a: *a,
                    e: *e,
                    commit: Some(caps.commit.hex()),
                })
            })
            .collect()
    };
    let kind = match slot {
        Slot::OnceWaiter => LinkKind::Once { spent: false },
        Slot::Hook => LinkKind::Hook,
        _ => LinkKind::Stream,
    };
    generation.links.insert(
        registration.rx,
        Link {
            conn_id,
            tx,
            component,
            doorbell_only,
            kind,
            registered_at: now,
            compaction: false,
            verbatim: false,
        },
    );
    info!(
        pane_id = %key.0,
        rx = registration.rx.0,
        slot = slot_name(slot),
        resume = registration.resume.len(),
        correctable = correctable.len(),
        "inbox: receipt receiver registered"
    );
    Some(InboxWaitReply {
        registered: Some(InboxRegistered {
            rx: registration.rx.0,
            slot: slot_name(slot).to_string(),
            keepalive_ms: (st.receipts.limits.possess_ttl
                / crate::inbox_attempts::KEEPALIVES_PER_POSSESS_TTL)
                .as_millis() as u64,
            grant_ttl_ms: (kind != LinkKind::Stream).then_some(grant_ttl.as_millis() as u64),
        }),
        resume: registration
            .resume
            .into_iter()
            .map(|(id, a, e)| InboxAttemptRef { id, a, e })
            .collect(),
        correctable,
        ..InboxWaitReply::default()
    })
}

/// A registration below the floor (§11): nothing is registered, the
/// generation's mail waits queued and its card says the integration is out of
/// date.
pub(super) fn refuse_adapter(st: &mut HubState, key: &AgentKey) {
    st.receipts
        .floors
        .entry(key.clone())
        .or_default()
        .adapter_too_old = true;
}

/// Part 2 §2.7: a one-shot receiver declared no [`super::HOOK_INTEGRATION`],
/// or a lower one. Nothing was registered or issued; the generation's mail
/// waits queued, its doorbell stays silent and its card names the command
/// that updates the hooks.
pub(super) fn refuse_hooks(
    st: &mut HubState,
    key: &AgentKey,
    agent: Option<crate::event::AgentType>,
) {
    let floor = st.receipts.floors.entry(key.clone()).or_default();
    floor.hooks_too_old = true;
    floor.hooks_too_old_agent = agent;
}

/// PRD #1666 part 3 (R-3): a hook line of `agent`'s from `key`'s
/// generation, `stamped` when it carries the sending deck's version.
/// Unstamped, the agent's hooks run a dot-agent-deck from before the deck's
/// messages, and its card names the command that updates them; its mail is
/// still offered by the doorbell ([`Floor::hooks_unstamped`]). Answers whether
/// that changed the floor.
pub(super) fn observe_hook_stamp(
    st: &mut HubState,
    key: &AgentKey,
    agent: &crate::event::AgentType,
    stamped: bool,
) -> bool {
    if stamped {
        return st
            .receipts
            .floors
            .get_mut(key)
            .is_some_and(|floor| floor.hooks_unstamped.take().is_some());
    }
    let floor = st.receipts.floors.entry(key.clone()).or_default();
    floor.hooks_unstamped.replace(agent.clone()).as_ref() != Some(agent)
}

/// The stream `rx` of `key` ended. It decides nothing at once (§4: a stream
/// disconnect never requeues): the incarnation stays its slot's until the
/// next registration of that slot retires it and asks it to resume what it
/// still holds, and with no snapshot its attempts lapse when `POSSESS_TTL`
/// runs out, which is §6's marked repeat once the spool is checked. With no
/// registration in its place for a while, the model retires it and fences
/// what it held, so a Cancel can end those attempts and a message no
/// receiver takes is `Uncertain` rather than waiting forever.
///
/// A one-shot receiver's connection ending is final at once (C-2): no
/// control can come for it any more, so its open attempts are fenced.
pub(super) fn closed(st: &mut HubState, key: &AgentKey, rx: Rx, conn_id: u64, now: Instant) {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    if generation
        .links
        .get(&rx)
        .is_some_and(|link| link.conn_id == conn_id)
        && let Some(link) = generation.links.remove(&rx)
    {
        match link.kind {
            LinkKind::Stream => generation.model.stream_closed(now, rx),
            LinkKind::Once { .. } | LinkKind::Hook => generation.model.connection_closed(now, rx),
        }
    }
}

/// Whether `id`'s inbox copy for `key` is one this generation's receipt
/// receiver may be handed now: queued and admitting the agent.
fn takeable(st: &HubState, key: &AgentKey, id: &str) -> bool {
    st.inbox.get(id, &key.0).is_some_and(|m| {
        m.state == MessageState::Queued
            && m.recipient
                .as_ref()
                .is_some_and(|r| r.admits(&key.0, &key.1))
    })
}

/// The messages a hand-out to `key` may carry now, oldest first: scheduled
/// repeats, then queued mail.
pub(super) fn candidates(st: &HubState, key: &AgentKey) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(generation) = st.receipts.gens.get(key) {
        for id in generation.model.ids() {
            let repeat = generation
                .model
                .delivery(&id)
                .is_some_and(|d| d.repeat_scheduled() && !d.state.is_terminal());
            let held = st.inbox.get(&id, &key.0).is_some_and(|m| {
                !m.state.is_terminal()
                    && m.recipient
                        .as_ref()
                        .is_some_and(|r| r.admits(&key.0, &key.1))
            });
            if repeat && held {
                out.push(id);
            }
        }
    }
    for m in st.inbox.list(&key.0) {
        let id = m.id.as_str();
        if takeable(st, key, id) && !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    }
    out
}

/// Issue #2620: receiver `rx` of `key` honours the verbatim mark: a message
/// marked verbatim is handed to it as its body alone ([`issue_to`]).
pub(super) fn honour_verbatim(st: &mut HubState, key: &AgentKey, rx: Rx) {
    if let Some(link) = st
        .receipts
        .gens
        .get_mut(key)
        .and_then(|generation| generation.links.get_mut(&rx))
    {
        link.verbatim = true;
    }
}

/// Issue #2620: whether `key` has a live stream that takes pushed mail and
/// every live stream of it honours the verbatim mark: a message posted
/// verbatim now is handed to the agent as a user message whichever of its
/// streams takes it (a push or a doorbell substitution).
pub(super) fn honours_verbatim(st: &HubState, key: &AgentKey) -> bool {
    verbatim_support(st, key) == super::VerbatimSupport::Honoured
}

/// Issue #2620: whether `key`'s live streams honour the verbatim mark
/// ([`honours_verbatim`]), and when not, whether none that takes pushed mail
/// is connected or one that is predates the mark.
pub(super) fn verbatim_support(st: &HubState, key: &AgentKey) -> super::VerbatimSupport {
    let Some(generation) = st.receipts.gens.get(key) else {
        return super::VerbatimSupport::NotConnected;
    };
    let streams: Vec<&Link> = generation
        .links
        .iter()
        .filter(|(rx, link)| link.kind == LinkKind::Stream && generation.model.live(**rx))
        .map(|(_, link)| link)
        .collect();
    if !streams.iter().any(|link| link.takes_pushes()) {
        super::VerbatimSupport::NotConnected
    } else if streams.iter().all(|link| link.verbatim) {
        super::VerbatimSupport::Honoured
    } else {
        super::VerbatimSupport::Older
    }
}

/// Issue #2620: `message` as handed to receiver `link`: its body alone,
/// marked verbatim, when the hub marked it verbatim, the receiver honours
/// the mark and this is not a marked repeat (a repeat is the ordinary block,
/// which says it may be one); otherwise the ordinary block.
fn render_for(
    st_verbatim: &VecDeque<String>,
    link_verbatim: bool,
    message: &crate::inbox::Message,
    within: Option<InboxBudget>,
    marked: bool,
    attempt: Option<(u32, u32)>,
) -> InboxDelivery {
    if link_verbatim && !marked && st_verbatim.iter().any(|id| id == message.id.as_str()) {
        return InboxDelivery {
            text: message.body.to_string(),
            verbatim: true,
            ..render_marked(message, None, false, None)
        };
    }
    render_marked(message, within, marked, attempt)
}

/// How often a hand-out holding a long message for its copy looks again
/// whether the agent host said the copy is written (review Q9).
const COPY_POLL: Duration = Duration::from_millis(50);

/// T1 for each candidate that fits `budget`, bound to `rx`. Returns the
/// rendered hand-outs, each with its attempt and caps. A `one_shot`
/// receiver's blocks name their attempt in the opener (`delivery A.e`,
/// part 2 §1.1), measured with it before issue. With `hold_copies`, a long
/// message whose copy is still on its way to an agent host waits for it
/// (review Q9); a fetch, which cannot wait, takes it without the copy.
#[allow(clippy::too_many_arguments)]
fn issue_to(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    ids: &[String],
    budget: Option<InboxBudget>,
    consumer: Consumer,
    one_shot: bool,
    hold_copies: bool,
    now: Instant,
) -> Vec<InboxDelivery> {
    let mut out = Vec::new();
    let mut used = 0usize;
    // Each block is printed after its separator, the first one too, so a
    // block is rendered within the budget less that separator: a first block
    // alone over the budget is cut to fit it whole.
    let within = budget.map(|budget| budget.less(super::BLOCK_SEPARATOR));
    let link_verbatim = st
        .receipts
        .gens
        .get(key)
        .and_then(|generation| generation.links.get(&rx))
        .is_some_and(|link| link.verbatim && link.kind == LinkKind::Stream);
    let remote = crate::agent_link::mail::on_agent_host(&key.0, &key.1);
    for id in ids.iter().take(crate::inbox_prompt::MAX_IDS) {
        let Some(mut message) = st.inbox.get(id, &key.0).cloned() else {
            continue;
        };
        // PRD #2662 M3: the file a long body was saved to is on this machine,
        // which an agent on an agent host cannot read. Its host keeps a copy
        // in the agent's own home instead, sent ahead of this hand-over, and
        // the hand-over names that once the host said it wrote it (review
        // Q9); with none, a hand-over too long for its receiver says how much
        // did not fit. A pushed hand-over waits for the host's answer, a
        // short while at most, holding this message and those after it so
        // they keep their order; the ticker hands them out again.
        if remote && message.spill_path.is_some() {
            let text = || match message.body_trust {
                crate::inbox::BodyTrust::Trusted => message.body.to_string(),
                crate::inbox::BodyTrust::Untrusted => {
                    crate::state::frame_untrusted_report_for_file(&message.body)
                }
            };
            use crate::agent_link::mail::CopyName;
            message.spill_path = match crate::agent_link::mail::copy_for(&key.0, &key.1, id, text) {
                CopyName::Written(path) => Some(path),
                CopyName::Pending { until } if hold_copies => {
                    let poll = (now + COPY_POLL).min(until);
                    st.copy_poll_at = Some(st.copy_poll_at.map_or(poll, |at| at.min(poll)));
                    break;
                }
                CopyName::Pending { .. } | CopyName::Unnamed => None,
            };
        }
        let offer = matches!(message.kind, crate::inbox::MessageKind::Offer { .. });
        let Some(generation) = st.receipts.gens.get_mut(key) else {
            return out;
        };
        generation.model.post(id, offer);
        // Issue #2620 (ruling 8): a press posted verbatim may reach the agent
        // as the user's own message, so one that may have is never repeated
        // automatically, whichever receiver it was handed to.
        if st.verbatim.iter().any(|marked| marked == id) {
            generation.model.no_auto_repeat(id);
        }
        // Measured before it is issued: a message that would take the batch
        // past the budget stays waiting for the next hand-out, unissued. The
        // first is always taken, even over the budget on its own.
        let marked = generation
            .model
            .delivery(id)
            .is_some_and(|d| d.repeat_scheduled());
        let next = one_shot
            .then(|| generation.model.next_attempt(id))
            .flatten();
        let len = budget.map(|budget| {
            let text = render_for(&st.verbatim, link_verbatim, &message, within, marked, next).text;
            budget.measure(&text) + budget.measure(super::BLOCK_SEPARATOR)
        });
        if let (Some(budget), Some(len)) = (budget, len)
            && !out.is_empty()
            && used + len > budget.limit()
        {
            break;
        }
        let issued = match generation.model.issue(now, id, rx) {
            Ok(issued) => issued,
            Err(crate::inbox_attempts::IssueRefusal::EvidencePaused) => {
                generation.paused = true;
                break;
            }
            Err(refusal) => {
                debug!(message_id = %id, ?refusal, "inbox: receipt hand-out refused");
                continue;
            }
        };
        generation.paused = false;
        let caps = match generation.evidence.store().issue(id, issued.a, issued.e) {
            Ok(caps) => Some(InboxAttemptCaps {
                handed: caps.handed.hex(),
                commit: caps.commit.hex(),
            }),
            Err(error) => {
                generation
                    .degraded
                    .get_or_insert_with(|| format!("could not mint receipt caps: {error}"));
                None
            }
        };
        if message.state == MessageState::Queued {
            st.inbox
                .take_receipt(now, id, &key.0, &key.1, consumer.clone());
        } else {
            st.inbox.count_receipt_repeat(id, &key.0, &key.1);
        }
        let attempt = one_shot.then_some((issued.a, issued.e));
        let mut delivery = render_for(
            &st.verbatim,
            link_verbatim,
            &message,
            within,
            issued.kind.marked(),
            attempt,
        );
        used += len.unwrap_or(0);
        delivery.attempt = Some(InboxDeliveryAttempt {
            a: issued.a,
            e: issued.e,
            d: issued.d,
            repeat: issued.kind.marked(),
            caps,
        });
        out.push(delivery);
    }
    out
}

/// Hand `key`'s takeable mail and scheduled repeats to its delivery receiver.
///
/// A generation whose floor blocks it (§11) has no receiver to hand to: a
/// refused component never registers, and a valid registration clears the
/// floor's verdicts.
///
/// Part 2 §2.4: a once-waiter is pushed one batch and is then spent. Its
/// batch is not sent from here: it is staged ([`Staged`]) with the room
/// reserved for it, so its caps files are written off the lock before it is
/// released ([`release`]).
pub(super) fn dispatch(st: &mut HubState, key: &AgentKey, now: Instant, out: &mut Outbox) {
    if st.receipts.paused {
        return;
    }
    let Some(generation) = st.receipts.gens.get(key) else {
        return;
    };
    let Some((rx, link)) = generation
        .links
        .iter()
        .filter(|(rx, link)| link.takes_pushes() && generation.model.live(**rx))
        .max_by_key(|(_, link)| link.conn_id)
    else {
        return;
    };
    let (rx, conn_id, budget) = (*rx, link.conn_id, link.component.inline_budget());
    let once = matches!(link.kind, LinkKind::Once { .. });
    let (registered_at, compaction) = (link.registered_at, link.compaction);
    // Issue #2133: nothing goes to a once-waiter armed before the latest
    // turn started, within the hold ([`Receipts::once_hold_until`]): the
    // waiter armed when that turn ends takes it, or the clock hands it over
    // once the hold runs out.
    if once
        && st
            .receipts
            .once_hold_until(key, registered_at, compaction)
            .is_some_and(|until| now < until)
    {
        return;
    }
    // Issue #2944: nor anything within the hold of an interrupt, except what
    // the user pressed themselves (a verbatim message). The clock hands the
    // rest over once the hold runs out.
    let interrupted = st
        .receipts
        .interrupt_hold_until(key)
        .is_some_and(|until| now < until);
    // PR #1735 review 4307236310, auditor R9T-A02: nothing is issued unless
    // the stream's queue gives the hand-out's line its room first, under this
    // lock, since a line that does not fit is dropped after its attempts were
    // issued. The mail stays queued for the next pass: the receiver's next
    // control (a keepalive's snapshot among them) or the clock.
    let Some(permit) = room(&link.tx) else {
        return;
    };
    let mut ids = candidates(st, key);
    if interrupted {
        ids.retain(|id| st.verbatim.contains(id));
    }
    if ids.is_empty() {
        return;
    }
    let consumer = if once {
        Consumer::Waiter { conn_id }
    } else {
        Consumer::Stream { conn_id }
    };
    let batch = issue_to(st, key, rx, &ids, Some(budget), consumer, once, true, now);
    if !batch.is_empty() {
        if once {
            spend(st, key, rx, conn_id, permit, batch, now);
        } else {
            out.push((permit, InboxWaitReply::messages(batch)));
        }
    }
    apply(st, key, now, out);
}

/// A once-waiter was issued `batch`: it is spent, so it no longer counts as
/// armed, and the batch waits for its caps files ([`release`]).
fn spend(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    conn_id: u64,
    permit: mpsc::OwnedPermit<WaiterSignal>,
    batch: Vec<InboxDelivery>,
    now: Instant,
) {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    if let Some(link) = generation.links.get_mut(&rx) {
        link.kind = LinkKind::Once { spent: true };
    }
    for delivery in &batch {
        if let Some(at) = &delivery.attempt {
            generation.model.withhold(now, &delivery.id, at.a, at.e);
        }
    }
    let spool = generation.spool.clone();
    forget_waiter(st, key, conn_id);
    // Issue #2133: its wake is on its way; the doorbell waits it out.
    st.waiter_spent.insert(key.clone(), now);
    st.receipts.staged.push(Staged {
        key: key.clone(),
        rx,
        conn_id,
        permit,
        batch,
        spool,
    });
}

/// Issue #2133: the once-waiter `registered` names was armed by a
/// compaction's `SessionStart` ([`Receipts::once_hold_until`]).
pub(super) fn mark_compaction(
    st: &mut HubState,
    key: &AgentKey,
    registered: Option<&InboxWaitReply>,
) {
    let Some(rx) = registered
        .and_then(|reply| reply.registered.as_ref())
        .map(|r| Rx(r.rx))
    else {
        return;
    };
    if let Some(link) = st
        .receipts
        .gens
        .get_mut(key)
        .and_then(|generation| generation.links.get_mut(&rx))
    {
        link.compaction = true;
    }
}

/// Drop connection `conn_id` from `key`'s armed waiters.
fn forget_waiter(st: &mut HubState, key: &AgentKey, conn_id: u64) {
    if let Some(list) = st.waiters.get_mut(key) {
        list.retain(|w| w.conn_id != conn_id);
        if list.is_empty() {
            st.waiters.remove(key);
        }
    }
}

/// What writing one staged attempt's caps file came to (part 2 §2.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CapsWrite {
    Written,
    /// Not tried: before the write, the batch's generation or its waiter's
    /// link was already gone ([`still_staged`]).
    Skipped,
    Failed(String),
}

/// R2-R02: whether `staged` is still worth its caps files, read under the
/// lock just before they are written: its generation is the one that issued
/// it (the same spool), its waiter's link is still there, and (R2F-R01) one
/// of its attempts is still withheld, so a batch queued behind a stalled
/// write that outran its staging meanwhile writes nothing. A batch that is
/// not is released as not handed with no file written.
pub(super) fn still_staged(st: &HubState, staged: &Staged) -> bool {
    st.receipts.gens.get(&staged.key).is_some_and(|generation| {
        same_spool(&generation.spool, &staged.spool)
            && generation
                .links
                .get(&staged.rx)
                .is_some_and(|link| link.conn_id == staged.conn_id)
            && staged.batch.iter().any(|delivery| {
                delivery
                    .attempt
                    .as_ref()
                    .is_some_and(|at| generation.model.is_withheld(&delivery.id, at.a, at.e))
            })
    })
}

fn same_spool(a: &Option<Arc<GenerationSpool>>, b: &Option<Arc<GenerationSpool>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

/// Part 2 §2.4: release a once batch whose caps files were written off the
/// lock, `written` holding what each attempt's write came to. Each attempt
/// is revalidated under this lock — its link is the one it was issued on and
/// the deck would still approve its hand-over — before it goes. One that
/// fails either check, or whose caps file was not written, is recorded not
/// handed by the deck itself, which is true: no byte of it left the deck
/// (R2-R01: that needs no live receiver). With nothing left to send, the
/// waiter's connection is closed, so it exits with nothing and the doorbell
/// covers the mail. Sending here queues the line; the waiter's connection
/// task writes it afterwards, outside the lock.
///
/// R2-R02: until this runs, or until the clock applies its staging deadline
/// (R2F-R01, [`expire_staging`]), every
/// attempt of the batch is withheld, so no cleanup can reclaim it and remove
/// its files while its caps file is being written. A batch whose generation
/// exited meanwhile has no model left to reclaim it, and an attempt whose
/// staging ran out may have been reclaimed, its removal run, before this
/// write finished: the caps files written for either are queued for removal
/// here, after the write.
pub(super) fn release(
    st: &mut HubState,
    staged: Staged,
    written: &[CapsWrite],
    now: Instant,
    out: &mut Outbox,
) {
    let Staged {
        key,
        rx,
        conn_id,
        permit,
        batch,
        spool,
    } = staged;
    let Some(generation) = st
        .receipts
        .gens
        .get_mut(&key)
        .filter(|generation| same_spool(&generation.spool, &spool))
    else {
        if let Some(spool) = spool {
            for (delivery, write) in batch.iter().zip(written) {
                if let (Some(at), CapsWrite::Written) = (&delivery.attempt, write) {
                    remove_later(st, Arc::clone(&spool), delivery.id.clone(), at.a, at.e);
                }
            }
        }
        return;
    };
    let linked = generation
        .links
        .get(&rx)
        .is_some_and(|link| link.conn_id == conn_id);
    let mut going = Vec::new();
    let mut held_back = Vec::new();
    for (mut delivery, write) in batch.into_iter().zip(written) {
        let Some(attempt) = delivery.attempt.as_mut() else {
            continue;
        };
        let (a, e) = (attempt.a, attempt.e);
        if let CapsWrite::Failed(error) = write {
            generation
                .degraded
                .get_or_insert_with(|| format!("could not write a receipt caps file: {error}"));
        }
        let approved = linked
            && generation
                .model
                .may_hand_over(now, &delivery.id, a, e, rx)
                .is_ok();
        if approved && *write == CapsWrite::Written {
            // The caps stay in the deck and the caps file: the waiter reads
            // its own from there.
            attempt.caps = None;
            going.push(delivery);
        } else {
            held_back.push((delivery.id, a, e, write.clone()));
        }
    }
    for delivery in &going {
        if let Some(at) = &delivery.attempt {
            generation
                .model
                .released(now, &delivery.id, at.a, at.e, true);
        }
    }
    let mut late = Vec::new();
    for (id, a, e, write) in held_back.iter() {
        generation.model.released(now, id, *a, *e, false);
        if *write == CapsWrite::Written && generation.model.is_reclaimed(id, *a, *e) {
            late.push((id.clone(), *a, *e));
        }
    }
    if going.is_empty() {
        permit.send(WaiterSignal::Close);
    } else {
        permit.send(WaiterSignal::Once(Box::new(InboxWaitReply::messages(
            going,
        ))));
    }
    if let Some(spool) = spool.as_ref() {
        for (id, a, e) in late {
            remove_later(st, Arc::clone(spool), id, a, e);
        }
    }
    apply(st, &key, now, out);
    if !held_back.is_empty() {
        // What went back to the queue goes to whichever waiter is armed now.
        dispatch(st, &key, now, out);
    }
}

/// R2-R01: the deck's counted write of a one-shot's batch line to `rx` was
/// accepted no byte up to its newline, so none of `attempts` was handed. The
/// deck records that itself, whether or not `rx` is still live.
pub(super) fn deck_not_handed(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    attempts: &[InboxAttemptRef],
    now: Instant,
    out: &mut Outbox,
) {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    for at in attempts {
        generation
            .model
            .deck_not_handed(now, &at.id, at.a, at.e, rx);
    }
    apply(st, key, now, out);
    dispatch(st, key, now, out);
}

/// Part 2 §2.4: a hook receiver `rx`'s own fetch: the waiting mail that fits
/// `budget` is issued to it, each block naming its attempt, with the caps it
/// publishes its receipts with. With `named`, nothing is issued unless that
/// message is still waiting, decided under the same lock.
#[allow(clippy::too_many_arguments)]
pub(super) fn hook_fetch(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    consumer: Consumer,
    named: Option<&str>,
    budget: Option<InboxBudget>,
    now: Instant,
    out: &mut Outbox,
) -> Vec<InboxDelivery> {
    if !st
        .receipts
        .gens
        .get(key)
        .is_some_and(|generation| generation.model.live(rx))
    {
        return Vec::new();
    }
    let ids = candidates(st, key);
    if let Some(named) = named
        && !ids.iter().any(|id| id == named)
    {
        return Vec::new();
    }
    let batch = issue_to(st, key, rx, &ids, budget, consumer, true, false, now);
    apply(st, key, now, out);
    batch
}

/// R2-A01: the attempts of an `inbox_committed` that may commit at all
/// ([`AttemptModel::commit_admissible`]: released by the deck and not
/// positively not handed), with the generation's evidence to verify each
/// one's commit receipt against, off the lock.
pub(super) fn commit_candidates(
    st: &HubState,
    key: &AgentKey,
    attempts: &[InboxAttemptRef],
) -> Option<(Vec<InboxAttemptRef>, Arc<Evidence>)> {
    let generation = st.receipts.gens.get(key)?;
    let admissible = attempts
        .iter()
        .take(crate::inbox_prompt::MAX_IDS)
        .filter(|at| generation.model.commit_admissible(&at.id, at.a, at.e))
        .cloned()
        .collect();
    Some((admissible, Arc::clone(&generation.evidence)))
}

/// Part 2 §1.3: Claude's prompt hook commits the exact one-shot attempts a
/// submitted prompt carried whole, after publishing their `committed`
/// receipts, on its own admitted connection. `verified` holds the attempts
/// whose receipt the caller found in the spool on the attempt's own cap
/// (R2-A01), or, for a generation the deck cannot read receipts of, every
/// admissible one: that generation is degraded already. Whether the model
/// still lets each one commit ([`AttemptModel::commit_admissible`]) is
/// checked again here, under the lock; the receipt lookup is not repeated
/// (`InboxHub::witnessed_commits` says why). `degraded` is why a receipt
/// could not be published.
pub(super) fn one_shot_committed(
    st: &mut HubState,
    key: &AgentKey,
    verified: &[InboxAttemptRef],
    degraded: Option<&str>,
    now: Instant,
    out: &mut Outbox,
) -> usize {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return 0;
    };
    if let Some(error) = degraded {
        generation
            .degraded
            .get_or_insert_with(|| crate::untrusted_text::display_line(error, 200));
    }
    let mut applied = 0;
    for at in verified.iter().take(crate::inbox_prompt::MAX_IDS) {
        if generation.model.commit_admissible(&at.id, at.a, at.e)
            && matches!(
                generation
                    .model
                    .stage(now, &at.id, at.a, at.e, Stage::Committed, None),
                crate::inbox_attempts::StageOutcome::Applied
                    | crate::inbox_attempts::StageOutcome::Recorded
            )
        {
            applied += 1;
        }
    }
    apply(st, key, now, out);
    dispatch(st, key, now, out);
    applied
}

/// A doorbell substitution by the component holding incarnation `rx` (§4):
/// the waiting mail is issued to `rx`, its caps go to that stream and its
/// bodies to the caller. With `named`, nothing is issued unless that message
/// is still waiting, decided under the same lock.
pub(super) fn doorbell_fetch(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    named: Option<&str>,
    budget: Option<InboxBudget>,
    now: Instant,
    out: &mut Outbox,
) -> Result<Vec<InboxDelivery>, &'static str> {
    let Some(generation) = st.receipts.gens.get(key) else {
        return Err("unknown_receiver");
    };
    if !generation.model.live(rx) {
        return Err("unknown_receiver");
    }
    let Some(link) = generation.links.get(&rx) else {
        return Err("unknown_receiver");
    };
    let conn_id = link.conn_id;
    let ids = candidates(st, key);
    if let Some(named) = named
        && !ids.iter().any(|id| id == named)
    {
        return Ok(Vec::new());
    }
    // Reviewer R9T-02: as for a stream hand-out, nothing is issued unless the
    // line carrying the attempts' caps has its room on the stream first; a
    // fetch that finds the queue full hands nothing over and the mail stays
    // waiting for the next.
    let Some(permit) = room(&link.tx) else {
        return Ok(Vec::new());
    };
    let mut batch = issue_to(
        st,
        key,
        rx,
        &ids,
        budget,
        Consumer::Stream { conn_id },
        false,
        false,
        now,
    );
    // Issue #2620 (review R10): a press handed over verbatim through a
    // doorbell substitution is submitted with no `may` approval, right after
    // this fetch; the turn it starts is the agent's first after `now`, so the
    // one-press-per-turn gate counts from here, under the lock it was issued
    // under, not from the post.
    for delivery in batch.iter().filter(|delivery| delivery.verbatim) {
        st.verbatim_approved.insert(delivery.id.clone(), now);
    }
    let issued: Vec<InboxIssued> = batch
        .iter_mut()
        .filter_map(|delivery| {
            let attempt = delivery.attempt.as_mut()?;
            let caps = attempt.caps.take()?;
            Some(InboxIssued {
                id: delivery.id.clone(),
                a: attempt.a,
                e: attempt.e,
                d: attempt.d,
                caps,
            })
        })
        .collect();
    if !issued.is_empty() {
        out.push((
            permit,
            InboxWaitReply {
                issued,
                ..InboxWaitReply::default()
            },
        ));
    }
    apply(st, key, now, out);
    Ok(batch)
}

fn answer(text: &str) -> ResumeAnswer {
    match text {
        "retained" => ResumeAnswer::Retained,
        "not_handed" => ResumeAnswer::NotHanded,
        _ => ResumeAnswer::Unknown,
    }
}

fn refusal_code(refusal: HandOverRefusal) -> &'static str {
    match refusal {
        HandOverRefusal::Unknown => "unknown",
        HandOverRefusal::WrongReceiver => "wrong_receiver",
        HandOverRefusal::Committed => "committed",
        HandOverRefusal::Revoked => "revoked",
        HandOverRefusal::HeldEarlier => "held_earlier",
    }
}

/// One control line from incarnation `rx`'s stream (§2, §3, §4). Every
/// control but `committed` is honoured only from the attempt's own live
/// incarnation, which the model checks.
pub(super) fn control(
    st: &mut HubState,
    key: &AgentKey,
    rx: Rx,
    control: &InboxStreamControl,
    now: Instant,
    out: &mut Outbox,
) {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    if let Some(error) = control.degraded.as_deref() {
        generation
            .degraded
            .get_or_insert_with(|| crate::untrusted_text::display_line(error, 200));
    }
    if let Some(possess) = &control.possess {
        let held: Vec<(&str, u32, u32)> = possess
            .held
            .iter()
            .map(|h| (h.id.as_str(), h.a, h.e))
            .collect();
        generation
            .model
            .snapshot(now, rx, possess.seq, possess.seen, &held);
    }
    for at in &control.handed {
        generation
            .model
            .stage(now, &at.id, at.a, at.e, Stage::Handed, Some(rx));
    }
    for at in &control.committed {
        generation
            .model
            .stage(now, &at.id, at.a, at.e, Stage::Committed, None);
    }
    for at in control.not_handed.iter().chain(&control.revoked_ack) {
        generation
            .model
            .stage(now, &at.id, at.a, at.e, Stage::NotHanded, Some(rx));
    }
    for at in &control.already_handed {
        generation
            .model
            .stage(now, &at.id, at.a, at.e, Stage::HandedInert, Some(rx));
    }
    let mut rebound = Vec::new();
    for reply in &control.resume_answers {
        let given = answer(&reply.answer);
        generation
            .model
            .resume_answer(now, rx, &reply.id, reply.a, reply.e, given);
        if given == ResumeAnswer::Retained
            && let Some(at) = generation
                .model
                .delivery(&reply.id)
                .and_then(|d| d.attempt(reply.a, reply.e))
            && at.rx == rx
        {
            // §5: the new watcher publishes this attempt's receipts, so it is
            // handed the attempt's caps again; it never passes them on.
            let caps = generation
                .evidence
                .store()
                .caps(&reply.id, reply.a, reply.e)
                .map(|caps| InboxAttemptCaps {
                    handed: caps.handed.hex(),
                    commit: caps.commit.hex(),
                });
            rebound.push(InboxRebound {
                id: reply.id.clone(),
                a: reply.a,
                e: reply.e,
                d: at.d,
                caps,
            });
        }
    }
    let grant = control.may.as_ref().map(|may| {
        match generation
            .model
            .may_hand_over(now, &may.id, may.a, may.e, rx)
        {
            Ok(_) => {
                // Issue #2620 (review R7): a press on the native route is
                // submitted right after this approval, so the turn it starts
                // is the agent's first turn after `now`: the deck's
                // one-press-per-turn gate counts from here, not from the
                // post, which may be long before (a dialog, a busy agent).
                if st.verbatim.iter().any(|id| id == &may.id) {
                    st.verbatim_approved.insert(may.id.clone(), now);
                }
                InboxGrant {
                    q: may.q,
                    ok: true,
                    refusal: None,
                }
            }
            Err(refusal) => InboxGrant {
                q: may.q,
                ok: false,
                refusal: Some(refusal_code(refusal).to_string()),
            },
        }
    });
    if let Some(link) = generation.links.get(&rx)
        && (grant.is_some() || !rebound.is_empty())
    {
        send(
            out,
            link,
            InboxWaitReply {
                grant,
                rebound,
                ..InboxWaitReply::default()
            },
        );
    }
    apply(st, key, now, out);
    dispatch(st, key, now, out);
}

/// What [`explicit_commit`] did with an agent's `ack <id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExplicitCommit {
    /// An attempt of the current assignment was committed.
    Committed,
    /// Every attempt of the current assignment was positively not handed,
    /// so the agent cannot have it: nothing changes (C-5).
    Refused,
    /// The model has no attempt to commit; the caller decides.
    NoAttempt,
}

/// An explicit acknowledgement of a handed-out message (`dot-agent-deck
/// ack <id>`): its agent says it has the message, which settles it — rule 1
/// needs one committed attempt of the current assignment, the newest that
/// may have reached the agent ([`AttemptModel::commit_target`]).
pub(super) fn explicit_commit(
    st: &mut HubState,
    key: &AgentKey,
    id: &str,
    now: Instant,
) -> ExplicitCommit {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return ExplicitCommit::NoAttempt;
    };
    let (a, e) = match generation.model.commit_target(id) {
        Ok(target) => target,
        Err(CommitTargetRefusal::NotHanded) => return ExplicitCommit::Refused,
        Err(CommitTargetRefusal::NoAttempt) => return ExplicitCommit::NoAttempt,
    };
    generation
        .model
        .stage(now, id, a, e, Stage::Committed, None);
    let mut out = Outbox::new();
    apply(st, key, now, &mut out);
    flush(out);
    ExplicitCommit::Committed
}

/// Write `out`'s lines, each on the room [`send`] reserved for it under the
/// hub lock, so nothing here is dropped for want of capacity. A line whose
/// stream had no room was dropped by [`send`] before it reached the outbox,
/// and the stream stays open (a dropped revoke is sent again by the clock,
/// [`AttemptModel::revokes_due`]). A line for a stream that has gone since is
/// discarded, and that stream's connection task notices it is gone.
pub(super) fn flush(out: Outbox) {
    for (permit, reply) in out {
        permit.send(WaiterSignal::Line(Box::new(reply)));
    }
}

/// What one generation's spool IO found, for [`tick`] to apply under the
/// lock.
#[derive(Default)]
pub(super) struct Checked {
    /// Commits the spool holds for issued attempts, whichever they are.
    pub(super) committed: Vec<(String, u32, u32)>,
    /// Lapse candidates a completed check found no receipt for.
    pub(super) cleared: Vec<LapseCheck>,
    /// Verify candidates a completed check found no commit for.
    pub(super) verified: Vec<LapseCheck>,
    /// The deck's own spool error, if the IO met one (§3).
    pub(super) degraded: Option<String>,
}

/// T2/T3, then T4/T8/held_long and G3's not-started attention, for every generation: `checked` holds what
/// each generation's spool IO found. Every commit found is applied first, so
/// a receipt published for any issued attempt settles (or can correct) before
/// a lapse can repeat anything; only the candidates a completed check
/// cleared may then count toward an automatic repeat.
pub(super) fn tick(
    st: &mut HubState,
    now: Instant,
    checked: &HashMap<AgentKey, Checked>,
    out: &mut Outbox,
) {
    st.receipts.last_check = Some(now);
    let keys: Vec<AgentKey> = st.receipts.gens.keys().cloned().collect();
    for key in &keys {
        let turn = st.receipts.turn_view(key);
        if let Some(generation) = st.receipts.gens.get_mut(key) {
            let checked = checked.get(key);
            if let Some(error) = checked.and_then(|c| c.degraded.as_deref()) {
                generation
                    .degraded
                    .get_or_insert_with(|| format!("could not read receipts: {error}"));
            }
            for (id, a, e) in checked.map(|c| c.committed.as_slice()).unwrap_or_default() {
                if generation
                    .model
                    .stage(now, id, *a, *e, Stage::Committed, None)
                    != crate::inbox_attempts::StageOutcome::NoOp
                {
                    info!(message_id = %id, a, e, "inbox: a receipt the stream never reported was found");
                }
            }
            generation
                .model
                .tick_verified(checked.map(|c| c.verified.as_slice()).unwrap_or_default());
            generation.model.tick_turn(
                now,
                checked.map(|c| c.cleared.as_slice()).unwrap_or_default(),
                turn,
            );
        }
        apply(st, key, now, out);
        dispatch(st, key, now, out);
    }
    for key in st.receipts.floors.keys().cloned().collect::<Vec<_>>() {
        broadcast_notices(st, &key, now);
    }
}

/// U1 (R2-fix3): R2F-R01's staging deadline alone, for every generation:
/// each withheld attempt whose staging ran out by `now` is released not
/// handed ([`AttemptModel::expire_staging`]) and its verdict applied. This is
/// the clock's own step, which [`tick`]'s spool IO does not hold up: it does
/// no file IO, and the evidence store's lock it may take under the caller's
/// is held for no spool file IO ([`Evidence`]). It dispatches nothing;
/// issuing is left to the tick. Answers whether anything was released.
pub(super) fn expire_staging(st: &mut HubState, now: Instant, out: &mut Outbox) -> bool {
    let due: Vec<AgentKey> = st
        .receipts
        .gens
        .iter()
        .filter(|(_, generation)| {
            generation
                .model
                .staging_due_at()
                .is_some_and(|due| now >= due)
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in &due {
        if let Some(generation) = st.receipts.gens.get_mut(key) {
            generation.model.expire_staging(now);
        }
        apply(st, key, now, out);
    }
    !due.is_empty()
}

/// Issue #2944: the person interrupted `key`'s turn at `now`. One interrupt
/// can be reported twice (Codex's hook, then its session log), so a report
/// with no turn started since the last one leaves the hold as it is.
pub(super) fn note_interrupt(st: &mut HubState, key: &AgentKey, now: Instant) {
    if st.receipts.exited_turns.contains(key) {
        return;
    }
    let hold = st.receipts.interrupt_hold;
    st.receipts
        .interrupts
        .retain(|_, interrupted| now < *interrupted + hold);
    let started = st
        .receipts
        .turns
        .get(key)
        .and_then(|clock| clock.started_at);
    let repeated = st
        .receipts
        .interrupts
        .get(key)
        .is_some_and(|last| started.is_none_or(|started| started <= *last));
    if !repeated {
        st.receipts.interrupts.insert(key.clone(), now);
    }
}

/// PRD #1666 G3: generation `key` reported a turn edge the registry accepted
/// from its live owner, or kept for its reserved spawn, numbered `seen.seq`.
/// A turn starting makes the clock busy; one under way ending makes it idle
/// from `now`, the only place `idle_since` moves. An edge for an exited
/// generation still remembered in [`EXITED_TURN_KEYS`], or one older than
/// the last applied, changes nothing. Returns
/// whether the clock changed.
pub(super) fn note_turn(st: &mut HubState, key: &AgentKey, seen: TurnSeen, now: Instant) -> bool {
    if st.receipts.exited_turns.contains(key) {
        return false;
    }
    let clock = st.receipts.turns.entry(key.clone()).or_default();
    if seen.seq <= clock.seq {
        return false;
    }
    clock.seq = seen.seq;
    let changed = match seen.edge {
        TurnEdge::Started if !clock.busy => {
            clock.busy = true;
            clock.started_at = Some(now);
            true
        }
        TurnEdge::Ended if clock.busy => {
            clock.busy = false;
            clock.idle_since = Some(now);
            true
        }
        _ => false,
    };
    // C-1: the model reads the same clock for once-waiter possession.
    if changed {
        let turn = st.receipts.turn_view(key);
        if let Some(generation) = st.receipts.gens.get_mut(key) {
            generation.model.turn(now, turn);
        }
    }
    changed
}

/// One generation's spool IO for the clock (§3).
pub(super) struct Check {
    pub(super) key: AgentKey,
    pub(super) evidence: Arc<Evidence>,
    /// PRD #2662 M3: the host's copy of the spool, when the generation runs
    /// on an agent host ([`crate::inbox_receipt::SpoolMirror::covers`]).
    pub(super) mirror: Option<Arc<dyn crate::inbox_receipt::SpoolMirror>>,
    /// The lapse candidates the spool lookup must clear.
    pub(super) candidates: Vec<LapseCheck>,
    /// The ended messages' fenced attempts the lookup must verify.
    pub(super) verify: Vec<LapseCheck>,
}

/// The generations whose spool the clock reads now: those with a lapse
/// candidate to check, or with an attempt whose commit receipt could still
/// turn up.
pub(super) fn lapse_checks(st: &HubState, now: Instant) -> Vec<Check> {
    st.receipts
        .gens
        .iter()
        .filter_map(|(key, generation)| {
            let candidates = generation.model.lapse_candidates(now);
            let verify = generation.model.verify_candidates(now);
            (!candidates.is_empty() || !verify.is_empty() || generation.model.watching_receipts())
                .then(|| Check {
                    key: key.clone(),
                    evidence: Arc::clone(&generation.evidence),
                    mirror: generation
                        .spool
                        .as_ref()
                        .and_then(|spool| spool.mirror().cloned()),
                    candidates,
                    verify,
                })
        })
        .collect()
}

/// PRD #1666 G3: `key`'s turn clock goes, and the key joins the exited
/// generations, so a delayed edge for it is refused while it stays among the
/// [`EXITED_TURN_KEYS`] most recent.
pub(super) fn forget_turns(st: &mut HubState, key: &AgentKey) {
    st.receipts.turns.remove(key);
    st.receipts.interrupts.remove(key);
    if !st.receipts.exited_turns.contains(key) {
        if st.receipts.exited_turns.len() >= EXITED_TURN_KEYS {
            st.receipts.exited_turns.pop_front();
        }
        st.receipts.exited_turns.push_back(key.clone());
    }
}

/// T9 for `key`: its open attempts are fenced and its evidence goes. The
/// inbox's own exit already retired its messages.
pub(super) fn exit(
    st: &mut HubState,
    key: &AgentKey,
    now: Instant,
) -> Option<Arc<GenerationSpool>> {
    st.receipts.floors.remove(key);
    st.admission_refused.remove(key);
    forget_turns(st, key);
    let told = st.receipts.told.remove(key);
    let generation = st.receipts.gens.remove(key);
    if told.is_some_and(|told| told != InboxCardNotices::default()) {
        send_notices(st, key, InboxCardNotices::default());
    }
    let mut generation = generation?;
    generation.model.exit(now);
    generation.model.drain_effects();
    generation.spool
}

/// Apply the model's verdicts for `key` to the inbox, act on its effects, and
/// tell clients when the card's notices changed.
pub(super) fn apply(st: &mut HubState, key: &AgentKey, now: Instant, out: &mut Outbox) {
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    let effects = generation.model.drain_effects();
    let mut returned: HashSet<String> = HashSet::new();
    for effect in effects {
        match effect {
            Effect::Revoke { id, a, e } => {
                let Some(generation) = st.receipts.gens.get(key) else {
                    continue;
                };
                // Part 2 §2.5: a one-shot's fence also reads the attempt's
                // revoke marker, written once the lock is released.
                let one_shot = generation
                    .model
                    .delivery(&id)
                    .and_then(|d| d.attempt(a, e))
                    .is_some_and(|at| matches!(at.slot, Slot::OnceWaiter | Slot::Hook));
                if one_shot && let Some(spool) = generation.spool.clone() {
                    st.receipts
                        .markers
                        .push((key.clone(), spool, id.clone(), a, e));
                }
                let Some(generation) = st.receipts.gens.get(key) else {
                    continue;
                };
                if let Some(link) = generation
                    .model
                    .attempt_rx(&id, a, e)
                    .and_then(|rx| generation.links.get(&rx))
                {
                    send(
                        out,
                        link,
                        InboxWaitReply {
                            revoke: vec![InboxAttemptRef { id, a, e }],
                            ..InboxWaitReply::default()
                        },
                    );
                }
            }
            Effect::DeliveredAfterAll { id, despite_cancel } => {
                delivered_after_all(st, key, &id, despite_cancel);
            }
            Effect::WitnessViolation { id, a, e } => {
                warn!(message_id = %id, a, e, "inbox: a commit contradicted a not-handed witness");
            }
            Effect::StagingLapsed { id, a, e } => {
                warn!(message_id = %id, a, e, "inbox: a caps file write outlasted its staging; the attempt was not handed");
                if let Some(generation) = st.receipts.gens.get_mut(key) {
                    generation.degraded.get_or_insert_with(|| {
                        "a receipt caps file write did not finish within the ack-wait".to_string()
                    });
                }
            }
            Effect::AlsoReachedOldWorker { id, a } => {
                also_reached(st, key, &id, a);
            }
            Effect::ReturnToPool { id, .. } => {
                returned.insert(id);
            }
            Effect::HeldLong { id, revision } => {
                info!(message_id = %id, revision, "inbox: a deck message held for an hour");
            }
            Effect::EvidencePaused { reserved } => {
                if let Some(generation) = st.receipts.gens.get_mut(key) {
                    if !generation.paused {
                        warn!(pane_id = %key.0, reserved, "inbox: hand-outs paused for evidence room");
                    }
                    generation.paused = true;
                }
            }
            Effect::Reclaimed { id, a, e } => {
                let Some(generation) = st.receipts.gens.get(key) else {
                    continue;
                };
                generation.evidence.store().forget(&id, a, e);
                if let Some(spool) = generation.spool.clone() {
                    remove_later(st, spool, id, a, e);
                }
            }
            // C-2/C-3: a superseded once-waiter is told so and its
            // connection closed; an expired hook's is closed. Dropping the
            // link's sender ends its connection task even when the signal
            // finds its queue full.
            Effect::Close { rx } => {
                let link = st
                    .receipts
                    .gens
                    .get_mut(key)
                    .and_then(|generation| generation.links.remove(&rx));
                if let Some(link) = link {
                    let signal = match link.kind {
                        LinkKind::Once { .. } => WaiterSignal::Superseded,
                        LinkKind::Stream | LinkKind::Hook => WaiterSignal::Close,
                    };
                    let _ = link.tx.try_send(signal);
                    forget_waiter(st, key, link.conn_id);
                }
            }
        }
    }
    sync(st, key, now, &returned);
    forget_spent(st, key);
    super::drain_events(st);
    broadcast_notices(st, key, now);
}

/// Issue #1816: drop `key`'s model records that have no use left. A record
/// goes once the model has no further use for it ([`AttemptModel::spent`]:
/// ended, every attempt's evidence reclaimed) and the inbox no longer holds a
/// copy of its message that the pane could read it through: a user action or
/// an `ack <id>` on a copy the inbox still lists finds the record it found
/// before. Runs after [`sync`], so an ended state is mirrored into the inbox
/// before its record can go.
fn forget_spent(st: &mut HubState, key: &AgentKey) {
    let Some(generation) = st.receipts.gens.get(key) else {
        return;
    };
    let spent: Vec<String> = generation
        .model
        .ids()
        .into_iter()
        .filter(|id| generation.model.spent(id))
        .collect();
    if spent.is_empty() {
        return;
    }
    // Every copy `Inbox::get` could answer for the pane, and any other
    // message without a recipient: keeping a record too long is safe.
    let held: HashSet<&str> = st
        .inbox
        .all()
        .iter()
        .filter(|m| m.recipient.as_ref().is_none_or(|r| r.pane_id == key.0))
        .map(|m| m.id.as_str())
        .collect();
    let gone: Vec<String> = spent
        .into_iter()
        .filter(|id| !held.contains(id.as_str()))
        .collect();
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    for id in &gone {
        generation.model.forget(id);
    }
}

/// Whether `key`'s receipts came through a receiver on `slot`.
fn generation_on(st: &HubState, key: &AgentKey, slot: Slot) -> bool {
    st.receipts
        .gens
        .get(key)
        .is_some_and(|generation| generation.model.has_slot(slot))
}

/// Mirror each of `key`'s model states into its inbox copy.
fn sync(st: &mut HubState, key: &AgentKey, now: Instant, returned: &HashSet<String>) {
    let Some(generation) = st.receipts.gens.get(key) else {
        return;
    };
    let states: Vec<(String, Delivery)> = generation
        .model
        .ids()
        .into_iter()
        .filter_map(|id| generation.model.state(&id).map(|state| (id, state)))
        .collect();
    for (id, state) in states {
        let Some(message) = st.inbox.get(&id, &key.0) else {
            continue;
        };
        // Reviewer R9T-03: a copy out of attempts follows its model when a
        // commit settled it after all, as the late ack it is.
        let late = matches!(
            (&message.state, &state),
            (
                MessageState::Undeliverable {
                    reason: UndeliverableReason::MaxDeliver,
                    ..
                },
                Delivery::Settled
            )
        );
        if message.state.is_terminal() && !late {
            continue;
        }
        let fetched = matches!(message.state, MessageState::Fetched { .. });
        let admits = message
            .recipient
            .as_ref()
            .is_some_and(|r| r.admits(&key.0, &key.1));
        if !admits {
            continue;
        }
        if returned.contains(&id) {
            st.inbox.requeue_receipt(now, &id, &key.0);
            continue;
        }
        match state {
            Delivery::Settled => {
                // G9: a Pi extension's commit is confirmed as an extension's.
                let how = if generation_on(st, key, Slot::Pi) {
                    AckHow::ExtensionConfirmed
                } else {
                    AckHow::PluginConfirmed
                };
                st.inbox.ack(now, &id, &key.0, &key.1, how);
            }
            Delivery::Queued if fetched => {
                st.inbox.requeue_receipt(now, &id, &key.0);
            }
            Delivery::Undeliverable(Verdict::MaxDeliver) => {
                st.inbox
                    .retire(now, &id, &key.0, UndeliverableReason::MaxDeliver);
            }
            Delivery::Undeliverable(Verdict::Cancelled) => {
                let handed = st
                    .receipts
                    .gens
                    .get(key)
                    .and_then(|generation| generation.model.delivery(&id))
                    .is_some_and(|d| {
                        d.attempts
                            .iter()
                            .any(|at| at.a == d.a && at.stage != Stage::NotHanded)
                    });
                if handed {
                    st.cancelled_handed.insert(id.clone());
                }
                st.inbox
                    .retire(now, &id, &key.0, UndeliverableReason::Cancelled);
            }
            Delivery::Uncertain(_) => uncertain_notice(st, key, &id),
            _ => {}
        }
    }
}

/// §6.6: a delegated task whose delivery became uncertain tells its
/// orchestrator once.
fn uncertain_notice(st: &mut HubState, key: &AgentKey, id: &str) {
    let Some(watch) = st.delegates.get(id) else {
        return;
    };
    let Some(to) = watch.orchestrator.clone() else {
        return;
    };
    let role = watch.role.clone();
    // Issue #1784 (PR #2761 review): an addendum's own wording.
    let (subject, body) = match watch.addendum_of.as_deref() {
        Some(task_id) => (
            super::ADDENDUM_UNCERTAIN_SUBJECT,
            super::compose_addendum_uncertain_notice(id, task_id, &role),
        ),
        None => (
            super::UNCERTAIN_SUBJECT,
            super::compose_uncertain_notice(id, &role),
        ),
    };
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return;
    };
    if !generation.uncertain_told.insert(id.to_string()) {
        return;
    }
    st.owed_notices.push((to, subject, body));
}

/// The delegate watch on `id` has ended, so no commit can correct its
/// orchestrator through it: drop the record that it was told `id` is uncertain.
pub(super) fn forget_uncertain(st: &mut HubState, id: &str) {
    for generation in st.receipts.gens.values_mut() {
        generation.uncertain_told.remove(id);
    }
}

/// Rule 1's correction (§2): a sender told otherwise hears the message
/// reached its agent after all, while the task's delegate watch or its
/// cancelled-task record remains. A newer delegation that retires (supersedes)
/// the watch ends the watch-based route; such a task is corrected only through
/// a cancelled-task record still retained for it.
fn delivered_after_all(st: &mut HubState, key: &AgentKey, id: &str, despite_cancel: bool) {
    let told = st
        .receipts
        .gens
        .get_mut(key)
        .is_some_and(|generation| generation.uncertain_told.remove(id));
    let Some(watch) = st.delegates.get(id) else {
        if let Some((to, role, _)) = st.cancelled_tasks.remove(id) {
            st.owed_notices.push((
                to,
                LATE_ACK_SUBJECT,
                super::compose_after_all_notice(id, &role, true),
            ));
        }
        return;
    };
    if !(told || despite_cancel || watch.notified) {
        return;
    }
    if let Some(to) = watch.orchestrator.clone() {
        let role = watch.role.clone();
        // Issue #1784 (PR #2761 review): an addendum owes no report of its
        // own, so its correction names the one its task owes.
        let (subject, body) = match watch.addendum_of.as_deref() {
            Some(task_id) => (
                super::ADDENDUM_LATE_ACK_SUBJECT,
                super::compose_addendum_late_ack_notice(id, task_id, &role),
            ),
            None => (
                LATE_ACK_SUBJECT,
                super::compose_after_all_notice(id, &role, despite_cancel),
            ),
        };
        st.owed_notices.push((to, subject, body));
    }
}

/// T3: an earlier holder of an offer committed after it was reassigned — the
/// task reached it too (§2), and its offerer is told while the hub still
/// holds the offer.
fn also_reached(st: &mut HubState, key: &AgentKey, id: &str, a: u32) {
    warn!(message_id = %id, a, pane_id = %key.0, "inbox: a reassigned offer also reached its earlier holder");
    let Some(offer) = st.offers.get(id) else {
        return;
    };
    let role = offer
        .roles
        .get(&key.0)
        .cloned()
        .unwrap_or_else(|| key.0.clone());
    let to = offer.offerer.clone();
    st.owed_notices.push((
        to,
        super::ALSO_REACHED_SUBJECT,
        super::compose_also_reached_notice(id, &role),
    ));
}

/// The card notices for `key` now (§6.5).
pub(super) fn notices(st: &HubState, key: &AgentKey, now: Instant) -> InboxCardNotices {
    let integration = st.receipts.floors.get(key).and_then(|f| f.notice(now));
    let mut notices = InboxCardNotices {
        integration,
        // Part 2 §2.7: composed by the deck from its own install path, never
        // from anything a hook sent.
        integration_command: (integration == Some(IntegrationNotice::HooksTooOld))
            .then(|| {
                // R-3: the command for the agent whose hooks are unstamped;
                // H5: a refused fetch names the agent whose hooks it came
                // from, and no command when the deck does not know it.
                let agent = st.receipts.floors.get(key).and_then(|floor| {
                    if floor.hooks_too_old {
                        floor.hooks_too_old_agent.clone()
                    } else {
                        floor.hooks_unstamped.clone()
                    }
                })?;
                st.hooks_remedies.get(&agent).cloned()
            })
            .flatten(),
        // PRD #1666 part 3 (R-2): while messages wait for the agent.
        admission_refused: st
            .admission_refused
            .get(key)
            .filter(|_| super::has_waiting_mail(&st.inbox, &key.0, &key.1))
            .map(|episode| episode.code.clone()),
        // PRD #2050: set by the daemon whatever the generation's inbox holds.
        agent_notice: st.agent_notices.get(key).cloned(),
        ..InboxCardNotices::default()
    };
    let Some(generation) = st.receipts.gens.get(key) else {
        return notices;
    };
    notices.receipts_degraded = generation.degraded.clone();
    if generation.paused {
        notices.evidence_paused = Some(generation.model.holding_evidence());
    }
    for id in generation.model.ids() {
        let Some(delivery) = generation.model.delivery(&id) else {
            continue;
        };
        let kind = match delivery.state {
            Delivery::Uncertain(UncertainReason::Lapsed) => AttentionKind::Uncertain,
            Delivery::Uncertain(UncertainReason::OutOfAttempts) => AttentionKind::OutOfAttempts,
            _ if delivery.not_started() => AttentionKind::NotStarted,
            _ if delivery.held_long() => AttentionKind::HeldLong,
            _ => continue,
        };
        let Some(message) = st.inbox.get(&id, &key.0) else {
            continue;
        };
        if message.state.is_terminal() {
            continue;
        }
        notices.attention.push(InboxAttentionItem {
            message_id: id.clone(),
            revision: delivery.revision,
            kind,
            from_label: kind_sender_label(message.kind.name(), &message.from, message.body_trust),
            subject: message.subject.clone(),
            task_id: None,
        });
    }
    notices
}

/// Tell clients `key`'s card notices when they changed since last told.
pub(super) fn broadcast_notices(st: &mut HubState, key: &AgentKey, now: Instant) {
    let current = notices(st, key, now);
    if st.receipts.told.get(key) == Some(&current)
        || (current == InboxCardNotices::default() && !st.receipts.told.contains_key(key))
    {
        return;
    }
    st.receipts.told.insert(key.clone(), current.clone());
    send_notices(st, key, current);
}

fn send_notices(st: &HubState, key: &AgentKey, notices: InboxCardNotices) {
    let Some(tx) = st.broadcast.as_ref() else {
        return;
    };
    let named = notices.attention.first().map(|item| {
        (
            item.message_id.clone(),
            item.subject.clone(),
            item.from_label.clone(),
        )
    });
    let (message_id, subject, from_label) = named.unwrap_or_default();
    let _ = tx.send(BroadcastMsg::Inbox(InboxNotice {
        pane_id: key.0.clone(),
        agent_id: Some(key.1.clone()),
        message_id,
        subject,
        from_label,
        state: crate::inbox::StateName::Fetched,
        reason: None,
        returned: false,
        wake_stalled: false,
        wake_hold: None,
        hold_detail: None,
        wake_update: false,
        attention_update: true,
        requeued: false,
        notices,
        provenance: None,
        termination: None,
    }));
}

/// T5/T6 (§6.4): the user's Retry or Cancel on `id` at `revision`, applied by
/// the hub-serialised compare-and-transition.
pub(super) fn action(
    st: &mut HubState,
    key: &AgentKey,
    id: &str,
    revision: u64,
    retry: bool,
    now: Instant,
    out: &mut Outbox,
) -> crate::inbox_attempts::ActionOutcome {
    use crate::inbox_attempts::ActionOutcome;
    let Some(generation) = st.receipts.gens.get_mut(key) else {
        return ActionOutcome::Unknown;
    };
    let outcome = if retry {
        generation.model.retry(now, id, 1, revision)
    } else {
        generation.model.cancel(now, id, 1, revision)
    };
    // An addendum is not remembered for the task correction (PR #2761
    // review): its cancel notice already says whether it may have arrived.
    if !retry
        && matches!(outcome, ActionOutcome::Applied { .. })
        && let Some(watch) = st.delegates.get(id)
        && watch.addendum_of.is_none()
        && let Some(to) = watch.orchestrator.clone()
    {
        let role = watch.role.clone();
        super::remember_cancelled_task(st, id, to, &role);
    }
    apply(st, key, now, out);
    dispatch(st, key, now, out);
    outcome
}

/// PRD #1666 §11 (a): how long the capability probe may run.
pub const PROBE_DEADLINE: Duration = Duration::from_secs(5);
/// Overrides [`PROBE_DEADLINE`], in milliseconds (tests).
pub const ENV_PROBE_DEADLINE_MS: &str = "DOT_AGENT_DECK_INBOX_PROBE_DEADLINE_MS";
/// PRD #1666 §11 (a): the most of the probe's output read, per stream.
pub const PROBE_OUTPUT_CAP: u64 = 64 * 1024;

/// What the capability probe proved about the CLI an adapter runs (§11 a).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeVerdict {
    /// Its help names `--adapter-integration`.
    Supported,
    /// clap refused `--adapter-integration` as an unexpected argument.
    CliTooOld,
    /// A timeout, a spawn failure, any other exit or output: nothing proven.
    Unknown,
}

/// clap's refusal of the integration flag, the whole first line of its
/// diagnostic on exit 2.
const CLAP_REFUSAL: &str = "error: unexpected argument '--adapter-integration' found";
/// clap's usage-error exit status.
const CLAP_USAGE_EXIT: i32 = 2;

/// PRD #1666 §11 (a): run `<binary> inbox wait --adapter-integration 2
/// --help` with a literal argv (no shell), within `deadline`, and say what it
/// proves. Each output stream is read up to [`PROBE_OUTPUT_CAP`] and drained
/// past it, so a chatty CLI never blocks on a full pipe; a CLI still running
/// at the deadline is killed and reaped, and output that is still open then
/// (another process holding it) proves nothing. Only clap's exact refusal of
/// the flag on its usage-error exit proves it missing, and only a help line
/// listing the flag proves it supported; anything else, an old help that
/// exits 0 without the flag or a diagnostic in other words included, is
/// unknown. Blocking: run it off the executor. What is bounded is the
/// return and the bytes kept, not the readers: a reader of a stream another
/// process still holds open is left behind, and lives until that process
/// closes it.
pub fn probe_cli(binary: &std::path::Path, deadline: Duration) -> ProbeVerdict {
    use crate::platform::helper::HelperCommand as _;
    use std::io::Read;
    use std::process::{Command, Stdio};
    let integration = super::ADAPTER_INTEGRATION_FLOOR.to_string();
    let started = Instant::now();
    let Ok(mut child) = Command::new(binary)
        .args([
            "inbox",
            "wait",
            "--adapter-integration",
            integration.as_str(),
            "--help",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .as_helper()
        .spawn()
    else {
        return ProbeVerdict::Unknown;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let read = |pipe: Option<Box<dyn Read + Send>>, err: bool| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.by_ref().take(PROBE_OUTPUT_CAP).read_to_end(&mut text);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            let _ = tx.send((err, String::from_utf8_lossy(&text).into_owned()));
        });
    };
    read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        false,
    );
    read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        true,
    );
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else {
        return ProbeVerdict::Unknown;
    };
    let (mut stdout, mut stderr) = (None, None);
    while stdout.is_none() || stderr.is_none() {
        let left = deadline.saturating_sub(started.elapsed());
        match rx.recv_timeout(left.max(Duration::from_millis(50))) {
            Ok((true, text)) => stderr = Some(text),
            Ok((false, text)) => stdout = Some(text),
            Err(_) => return ProbeVerdict::Unknown,
        }
    }
    let (stdout, stderr) = (stdout.unwrap_or_default(), stderr.unwrap_or_default());
    let lists_flag = stdout.lines().any(|line| {
        plain(line)
            .trim_start()
            .starts_with("--adapter-integration ")
    });
    let first = stderr.lines().next().map(plain);
    if status.success() && lists_flag {
        ProbeVerdict::Supported
    } else if status.code() == Some(CLAP_USAGE_EXIT) && first.as_deref() == Some(CLAP_REFUSAL) {
        ProbeVerdict::CliTooOld
    } else {
        ProbeVerdict::Unknown
    }
}

/// One line of the probe's output as clap means it, on every platform: a
/// trailing carriage return (a CRLF the line split left behind, or a lone one)
/// and complete ANSI SGR sequences (`ESC [` digits and `;`, then `m`), the
/// styling clap may be told to force, are dropped. Any other escape, cursor
/// control included, or one cut short, is kept, so such a line matches
/// nothing; otherwise the comparison stays exact.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line.trim_end_matches('\r');
    while let Some(at) = rest.find('\u{1b}') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        let sgr = tail.strip_prefix("\u{1b}[").and_then(|params| {
            let end = params.find(|c: char| !(c.is_ascii_digit() || c == ';'))?;
            params[end..].starts_with('m').then_some(2 + end + 1)
        });
        match sgr {
            Some(len) => rest = &tail[len..],
            None => {
                out.push('\u{1b}');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// [`PROBE_DEADLINE`] or its override.
pub fn probe_deadline_from_env() -> Duration {
    std::env::var(ENV_PROBE_DEADLINE_MS)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .map_or(PROBE_DEADLINE, crate::inbox::override_millis)
}
