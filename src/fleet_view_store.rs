//! PRD #2557: the daemon's side of the fleet view — the views dispatchers
//! composed, the requests the deck sent them, and the controls the user
//! pressed — and the three attach requests and one hook message that reach
//! it ([`list`], [`request`], [`control`], [`store`]).
//!
//! **Cost.** Only [`request`] and [`control`] send anything to an agent.
//! Listing, storing a view, the watcher's [`tick`] and a dispatcher merely
//! existing send nothing, and start no reference lookup beyond what a stored
//! view names ([`WantedSource::FleetView`]).
//!
//! **In memory only**, like [`crate::dispatched_units::DispatchedUnits`]: a
//! daemon restart forgets every view, request and delivery, and the next open
//! of the fleet view asks again.
//!
//! The catalog, the validator and what a view names live in
//! [`crate::fleet_view`]; this module keeps what the daemon holds about each
//! dispatcher and answers for it. Design record: `docs/develop/fleet-view.md`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent_cards::CheckedReference;
use crate::agent_pty::AgentPtyRegistry;
use crate::authoring_seeds::AuthoringKind;
use crate::event::BroadcastMsg;
use crate::fleet_view::{DeckRefKind, ValidatedView};
use crate::github_refs::ReferenceKind;
use crate::pull_request_info::MainCiResult;
use crate::reference_check::{WantedRefs, WantedSource};

/// How old a stored view may be before an ordinary open asks for a fresh
/// one, by default.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(600);

/// How long a request may go unanswered before the dispatcher reads as not
/// answering, by default; also how long a request dedupes further ones.
pub const DEFAULT_ANSWER_TIMEOUT: Duration = Duration::from_secs(300);

/// Overrides [`DEFAULT_MAX_AGE`], in whole seconds.
pub const MAX_AGE_ENV: &str = "DOT_AGENT_DECK_FLEET_VIEW_MAX_AGE_SECS";

/// Overrides [`DEFAULT_ANSWER_TIMEOUT`], in whole seconds.
pub const ANSWER_TIMEOUT_ENV: &str = "DOT_AGENT_DECK_FLEET_VIEW_ANSWER_SECS";

/// The inbox reason of the deck's request for a view; its `Sent by:` line is
/// [`crate::inbox_hub::sender_provenance`]'s.
pub const REQUEST_POST_REASON: &str = "fleet_view_request";

/// The inbox reason of a control the user pressed in a fleet view.
pub const CONTROL_POST_REASON: &str = "fleet_control";

/// The deliveries a dispatcher's row keeps, newest last.
pub const MAX_DELIVERIES: usize = 16;

/// How long a control's request id is remembered, so a retry answers as the
/// first press and sends nothing again; the cards' window.
pub const REQUEST_ID_MEMORY: Duration = crate::agent_cards::REQUEST_ID_MEMORY;

/// The most control request ids remembered at once.
const MAX_REMEMBERED_CONTROLS: usize = 1024;

/// The longest control request id accepted, in bytes.
pub const MAX_REQUEST_ID_BYTES: usize = crate::agent_cards::MAX_REQUEST_ID_BYTES;

/// The metadata key of a fleet-view doorbell naming the dispatcher's pane. A
/// fleet-view doorbell is a card doorbell ([`crate::event::EventType::AgentCard`],
/// forwarded only to subscribers that opted into card doorbells) carrying
/// this key instead of a card key: a client that knows it re-reads
/// `list-fleet-views`, and an older one re-reads its cards, which is harmless.
pub const DOORBELL_DISPATCHER_METADATA_KEY: &str = "fleet_view_dispatcher";

/// The metadata key saying what changed: [`CHANGE_VIEW`], [`CHANGE_REQUEST`]
/// or [`CHANGE_STATE`].
pub const DOORBELL_CHANGE_METADATA_KEY: &str = "fleet_view_change";

/// A view was stored.
pub const CHANGE_VIEW: &str = "view";
/// A request for a view was sent.
pub const CHANGE_REQUEST: &str = "request";
/// Something the row shows changed on its own: the dispatcher went unanswered,
/// a delivery changed state, a checked reference was answered, or the
/// dispatcher went away.
pub const CHANGE_STATE: &str = "state";

/// What the deck asks a dispatcher. Short on purpose: it names the two
/// commands rather than carrying the catalog, so it works whatever the
/// dispatcher's session still remembers (decision 6 of 2026-11-28).
pub fn request_text() -> String {
    let bin = crate::platform::paths::binary_name();
    format!(
        "The user opened the fleet view. Compose your fleet view of the work you are running \
         and what needs the user: run \"{bin} fleet catalog\" for the components if you do not \
         have them, then send it with \"{bin} fleet send --file <path>\". Act on nothing while \
         composing."
    )
}

fn env_secs(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(default, Duration::from_secs)
}

/// The max age in force ([`MAX_AGE_ENV`], else [`DEFAULT_MAX_AGE`]).
pub fn max_age() -> Duration {
    env_secs(MAX_AGE_ENV, DEFAULT_MAX_AGE)
}

/// The answer timeout in force ([`ANSWER_TIMEOUT_ENV`], else
/// [`DEFAULT_ANSWER_TIMEOUT`]).
pub fn answer_timeout() -> Duration {
    env_secs(ANSWER_TIMEOUT_ENV, DEFAULT_ANSWER_TIMEOUT)
}

// ---------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------

/// The answer to `list-fleet-views`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetViewList {
    /// Every live dispatcher, in spawn order.
    #[serde(default)]
    pub dispatchers: Vec<FleetDispatcher>,
    /// The panes of the live agents that are not dispatchers and belong to
    /// no live dispatcher's unit, hand-started orchestration roles included.
    #[serde(default)]
    pub unowned_agents: Vec<String>,
}

/// One dispatcher's row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetDispatcher {
    pub dispatcher_pane_id: String,
    pub agent_id: String,
    /// The name the deck shows for it.
    pub name: String,
    /// Its live status, in the cards' words (`thinking`, `idle`, …).
    pub status: String,
    /// The latest view it composed; `null` before its first.
    pub view: Option<FleetViewSnapshot>,
    /// The deck's own facts for every DeckRef and AgentRef the view names,
    /// keyed by component id.
    #[serde(default)]
    pub checked_refs: BTreeMap<String, FleetCheckedRef>,
    /// When the deck last asked it for a view that it has not answered yet.
    pub asked_at: Option<DateTime<Utc>>,
    /// Asked, and no new view within the answer timeout.
    #[serde(default)]
    pub not_answering: bool,
    /// The controls the user pressed, oldest first, at most
    /// [`MAX_DELIVERIES`].
    #[serde(default)]
    pub deliveries: Vec<FleetDelivery>,
    /// The panes of its live dispatched units' agents.
    #[serde(default)]
    pub unit_panes: Vec<String>,
}

/// A stored view, as the listing carries it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetViewSnapshot {
    /// 1 for the dispatcher generation's first view, one more for each after.
    pub revision: u64,
    /// When the deck accepted it, by the deck's clock (the view's own
    /// `/composedAt` is in `messages`).
    pub composed_at: DateTime<Utc>,
    /// The A2UI messages exactly as the dispatcher sent them.
    pub messages: Value,
}

/// One control the user pressed, and where its text is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetDelivery {
    pub request_id: String,
    pub source_component_id: String,
    /// Exactly the text sent.
    pub text: String,
    pub sent_at: DateTime<Utc>,
    /// `queued`, `delivered`, `uncertain` or `not_delivered`, as a card
    /// action's delivery reads.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub message_id: String,
    /// The revision of the view the control was pressed in.
    pub revision: u64,
}

/// The deck's fact about one deck-checked component of a view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FleetCheckedRef {
    /// A `pull_request` or `issue` DeckRef: the cards' checked reference,
    /// with the component id as its `field`.
    Reference(CheckedReference),
    /// A `main-ci` DeckRef: the repository (once known) and its
    /// default-branch CI.
    MainCi {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
        result: MainCiResult,
    },
    /// An AgentRef: the live agent the name resolves to, or `status`
    /// `not_found`.
    Agent {
        agent: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pane_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        status: String,
    },
}

/// The status an AgentRef reads when no live agent has that name.
pub const AGENT_NOT_FOUND: &str = "not_found";

/// The answer to `request-fleet-view`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetViewRequestResult {
    /// Whether this call sent the dispatcher a request.
    pub asked: bool,
    /// The request outstanding after this call, if any: this call's, or the
    /// unanswered one that made it send nothing.
    pub asked_at: Option<DateTime<Utc>>,
}

/// The answer to `fleet-control`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetControlResult {
    /// The inbox message the text went in; the same for a repeated request id.
    pub message_id: String,
}

/// `fleet-control` as the attach socket receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetControlRequest {
    pub dispatcher_pane_id: String,
    pub revision: u64,
    pub source_component_id: String,
    pub text: String,
    pub request_id: String,
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

struct StoredView {
    revision: u64,
    accepted_at: DateTime<Utc>,
    accepted: Instant,
    view: ValidatedView,
}

#[derive(Clone, Copy)]
struct Asked {
    at: DateTime<Utc>,
    when: Instant,
}

struct Delivery {
    request_id: String,
    source_component_id: String,
    text: String,
    sent_at: DateTime<Utc>,
    message_id: String,
    revision: u64,
    /// The last state read from the inbox, kept for a message the inbox no
    /// longer lists.
    last: (String, Option<String>),
}

/// What the deck holds about one dispatcher generation.
struct Slot {
    agent_id: String,
    revision: u64,
    view: Option<StoredView>,
    asked: Option<Asked>,
    deliveries: VecDeque<Delivery>,
}

impl Slot {
    fn new(agent_id: &str) -> Self {
        Slot {
            agent_id: agent_id.to_string(),
            revision: 0,
            view: None,
            asked: None,
            deliveries: VecDeque::new(),
        }
    }

    fn not_answering(&self, now: Instant, timeout: Duration) -> bool {
        self.asked
            .is_some_and(|a| now.saturating_duration_since(a.when) >= timeout)
    }

    /// The request still deduping others: asked, unanswered, and younger
    /// than the answer timeout.
    fn outstanding(&self, now: Instant, timeout: Duration) -> Option<Asked> {
        self.asked
            .filter(|a| now.saturating_duration_since(a.when) < timeout)
    }
}

/// What a control's request id was used for, so a retry is recognised.
#[derive(PartialEq, Eq)]
struct ControlKey {
    pane_id: String,
    revision: u64,
    source_component_id: String,
    text: String,
}

struct Remembered {
    key: ControlKey,
    message_id: String,
    at: Instant,
}

#[derive(Default)]
struct Inner {
    /// By dispatcher pane id.
    slots: HashMap<String, Slot>,
    controls: HashMap<String, Remembered>,
    /// What the watcher last announced for each dispatcher row.
    rung: HashMap<String, u64>,
}

impl Inner {
    /// The slot of `agent_id` in `pane_id`, a fresh one when the pane holds
    /// another generation now.
    fn slot(&mut self, pane_id: &str, agent_id: &str) -> &mut Slot {
        let slot = self
            .slots
            .entry(pane_id.to_string())
            .or_insert_with(|| Slot::new(agent_id));
        if slot.agent_id != agent_id {
            *slot = Slot::new(agent_id);
        }
        slot
    }

    fn forget_old_controls(&mut self, now: Instant) {
        self.controls
            .retain(|_, r| now.saturating_duration_since(r.at) < REQUEST_ID_MEMORY);
        while self.controls.len() >= MAX_REMEMBERED_CONTROLS {
            let Some(oldest) = self
                .controls
                .iter()
                .min_by_key(|(_, r)| r.at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            self.controls.remove(&oldest);
        }
    }
}

/// The daemon's fleet-view state. In memory only.
#[derive(Default)]
pub struct FleetViewStore {
    inner: Mutex<Inner>,
    /// One turn at a time for what reads the deck, sends, and records what
    /// it sent: a request, a control, a store.
    serial: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for FleetViewStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FleetViewStore").finish_non_exhaustive()
    }
}

impl FleetViewStore {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn is_empty(&self) -> bool {
        self.lock().slots.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Reading the deck
// ---------------------------------------------------------------------------

/// One live agent, as the fleet view needs it.
#[derive(Debug, Clone)]
struct LiveAgent {
    pane_id: String,
    agent_id: String,
    name: String,
    status: String,
    cwd: Option<String>,
    dispatcher: bool,
    orchestration_id: Option<String>,
}

/// One live dispatched unit.
#[derive(Debug, Clone)]
struct Unit {
    dispatcher_pane: String,
    dispatcher_agent: String,
    single: Option<(String, String)>,
    orchestration_id: Option<String>,
}

impl Unit {
    fn contains(&self, agent: &LiveAgent) -> bool {
        if let Some((pane, id)) = &self.single {
            return *pane == agent.pane_id && *id == agent.agent_id;
        }
        matches!((&self.orchestration_id, &agent.orchestration_id), (Some(u), Some(o)) if u == o)
    }
}

struct Deck {
    agents: Vec<LiveAgent>,
    units: Vec<Unit>,
}

impl Deck {
    fn dispatcher(&self, pane_id: &str) -> Option<&LiveAgent> {
        self.agents
            .iter()
            .find(|a| a.dispatcher && a.pane_id == pane_id)
    }

    fn is_live_dispatcher(&self, pane_id: &str, agent_id: &str) -> bool {
        self.agents
            .iter()
            .any(|a| a.dispatcher && a.pane_id == pane_id && a.agent_id == agent_id)
    }
}

async fn gather(registry: &Arc<AgentPtyRegistry>, state: &crate::state::SharedState) -> Deck {
    let mut records: Vec<_> = registry
        .agent_records()
        .into_iter()
        .filter(|r| r.pane_id_env.as_deref().is_some_and(|p| !p.is_empty()))
        .collect();
    records.sort_by_key(|r| r.id.parse::<u64>().unwrap_or(u64::MAX));
    let mut agents = Vec::with_capacity(records.len());
    {
        let guard = state.read().await;
        for mut record in records {
            let pane_id = record.pane_id_env.clone().unwrap_or_default();
            // The pane's current generation only.
            if registry.pane_current_agent_id(&pane_id).as_deref() != Some(record.id.as_str()) {
                continue;
            }
            record.live = guard.live_session_for(&record.id, Some(&pane_id));
            let cwd = guard
                .live_session_cwd_for(&record.id, Some(&pane_id))
                .or_else(|| record.cwd.clone());
            let status = if record.crashed == Some(true) {
                "stopped".to_string()
            } else {
                record
                    .live
                    .as_ref()
                    .map_or("unknown", |l| {
                        crate::agent_cards::session_status_name(&l.status)
                    })
                    .to_string()
            };
            let orchestration_id = match &record.tab_membership {
                Some(crate::agent_pty::TabMembership::Orchestration {
                    orchestration_id, ..
                }) => orchestration_id.clone(),
                _ => None,
            };
            agents.push(LiveAgent {
                name: crate::agent_cards::agent_name(&record, &pane_id),
                agent_id: record.id.clone(),
                dispatcher: record.authoring_kind == Some(AuthoringKind::Dispatcher),
                pane_id,
                status,
                cwd,
                orchestration_id,
            });
        }
    }
    let units = registry
        .dispatched_units()
        .live()
        .map(|u| Unit {
            dispatcher_pane: u.dispatcher.pane_id.clone(),
            dispatcher_agent: u.dispatcher.agent_id.clone(),
            single: match &u.kind {
                crate::dispatched_units::UnitKind::Single { pane_id, agent_id } => {
                    Some((pane_id.clone(), agent_id.clone()))
                }
                crate::dispatched_units::UnitKind::Orchestration { .. } => None,
            },
            orchestration_id: u.kind.orchestration_id().map(str::to_string),
        })
        .collect();
    Deck { agents, units }
}

/// The deck's facts for every deck-checked component of `view`, composed by
/// a dispatcher working in `cwd`. Records in `wanted` what the reference
/// monitor must resolve or look up for them.
fn checked_refs(
    view: &ValidatedView,
    cwd: Option<&str>,
    agents: &[LiveAgent],
    refs: &crate::reference_check::ReferenceView,
    wanted: &mut WantedRefs,
) -> BTreeMap<String, FleetCheckedRef> {
    let mut out = BTreeMap::new();
    for deck_ref in &view.deck_refs {
        let checked = match deck_ref.kind {
            DeckRefKind::PullRequest | DeckRefKind::Issue => {
                let kind = if deck_ref.kind == DeckRefKind::PullRequest {
                    ReferenceKind::PullRequest
                } else {
                    ReferenceKind::Issue
                };
                let number = deck_ref.number.unwrap_or_default();
                let claim = match &deck_ref.repo {
                    Some(repo) => format!("{repo}#{number}"),
                    None => format!("#{number}"),
                };
                FleetCheckedRef::Reference(crate::reference_check::check_reference(
                    &deck_ref.component_id,
                    &claim,
                    kind,
                    cwd,
                    refs,
                    wanted,
                ))
            }
            DeckRefKind::MainCi => {
                let repo = match (&deck_ref.repo, cwd) {
                    (Some(repo), _) => Some(repo.clone()),
                    (None, Some(cwd)) => {
                        wanted.cwds.insert(cwd.to_string());
                        refs.origins.get(cwd).cloned().flatten()
                    }
                    (None, None) => None,
                };
                let result = match &repo {
                    Some(repo) => crate::reference_check::check_main_ci(repo, refs, wanted),
                    // Its folder's origin is not probed yet.
                    None if cwd.is_some_and(|c| !refs.origins.contains_key(c)) => {
                        MainCiResult::Pending
                    }
                    None => MainCiResult::Unavailable {
                        reason: crate::reference_check::REASON_UNRECOGNISED.to_string(),
                        detail: Some("no GitHub origin for the dispatcher's folder".to_string()),
                    },
                };
                FleetCheckedRef::MainCi { repo, result }
            }
        };
        out.insert(deck_ref.component_id.clone(), checked);
    }
    for agent_ref in &view.agent_refs {
        let wanted_name = agent_ref.agent.trim();
        let found = agents
            .iter()
            .find(|a| a.name == wanted_name)
            .or_else(|| agents.iter().find(|a| a.pane_id == wanted_name))
            .or_else(|| {
                agents
                    .iter()
                    .find(|a| a.name.eq_ignore_ascii_case(wanted_name))
            });
        out.insert(
            agent_ref.component_id.clone(),
            match found {
                Some(a) => FleetCheckedRef::Agent {
                    agent: agent_ref.agent.clone(),
                    pane_id: Some(a.pane_id.clone()),
                    agent_id: Some(a.agent_id.clone()),
                    status: a.status.clone(),
                },
                None => FleetCheckedRef::Agent {
                    agent: agent_ref.agent.clone(),
                    pane_id: None,
                    agent_id: None,
                    status: AGENT_NOT_FOUND.to_string(),
                },
            },
        );
    }
    out
}

/// Drop the slots of dispatchers that are gone, compute every live
/// dispatcher's row, and record what the stored views want looked up.
///
/// The fleet view's wanted set ([`WantedSource::FleetView`]) is the union of
/// what the **latest view of each live dispatcher** names: it is replaced
/// every time the rows are computed — a listing, a store, the watcher's tick
/// — so a dispatcher that goes away takes its references with it at the next
/// of those, and a dispatcher with no view wants nothing.
fn compute(
    registry: &Arc<AgentPtyRegistry>,
    deck: &Deck,
    inner: &mut Inner,
    states: &HashMap<String, (String, Option<String>)>,
) -> FleetViewList {
    inner
        .slots
        .retain(|pane, slot| deck.is_live_dispatcher(pane, &slot.agent_id));
    inner.rung.retain(|pane, _| inner.slots.contains_key(pane));
    let refs = registry.agent_cards().references().view();
    let mut wanted = WantedRefs::default();
    let now = Instant::now();
    let timeout = answer_timeout();
    let mut dispatchers = Vec::new();
    for agent in deck.agents.iter().filter(|a| a.dispatcher) {
        let slot = inner
            .slots
            .get_mut(&agent.pane_id)
            .filter(|s| s.agent_id == agent.agent_id);
        let mut row = FleetDispatcher {
            dispatcher_pane_id: agent.pane_id.clone(),
            agent_id: agent.agent_id.clone(),
            name: agent.name.clone(),
            status: agent.status.clone(),
            view: None,
            checked_refs: BTreeMap::new(),
            asked_at: None,
            not_answering: false,
            deliveries: Vec::new(),
            unit_panes: unit_panes(deck, agent),
        };
        if let Some(slot) = slot {
            if let Some(stored) = &slot.view {
                row.view = Some(FleetViewSnapshot {
                    revision: stored.revision,
                    composed_at: stored.accepted_at,
                    messages: stored.view.messages.clone(),
                });
                row.checked_refs = checked_refs(
                    &stored.view,
                    agent.cwd.as_deref(),
                    &deck.agents,
                    &refs,
                    &mut wanted,
                );
            }
            row.asked_at = slot.asked.map(|a| a.at);
            row.not_answering = slot.not_answering(now, timeout);
            for d in slot.deliveries.iter_mut() {
                if let Some(state) = states.get(&d.message_id) {
                    d.last = state.clone();
                }
            }
            row.deliveries = slot
                .deliveries
                .iter()
                .map(|d| FleetDelivery {
                    request_id: d.request_id.clone(),
                    source_component_id: d.source_component_id.clone(),
                    text: d.text.clone(),
                    sent_at: d.sent_at,
                    state: d.last.0.clone(),
                    detail: d.last.1.clone(),
                    message_id: d.message_id.clone(),
                    revision: d.revision,
                })
                .collect();
        }
        dispatchers.push(row);
    }
    registry
        .agent_cards()
        .references()
        .set_wanted(WantedSource::FleetView, wanted);
    let unowned_agents = deck
        .agents
        .iter()
        .filter(|a| !a.dispatcher)
        .filter(|a| {
            !deck.units.iter().any(|u| {
                u.contains(a) && deck.is_live_dispatcher(&u.dispatcher_pane, &u.dispatcher_agent)
            })
        })
        .map(|a| a.pane_id.clone())
        .collect();
    FleetViewList {
        dispatchers,
        unowned_agents,
    }
}

fn unit_panes(deck: &Deck, dispatcher: &LiveAgent) -> Vec<String> {
    deck.agents
        .iter()
        .filter(|a| !a.dispatcher || a.pane_id != dispatcher.pane_id)
        .filter(|a| {
            deck.units.iter().any(|u| {
                u.dispatcher_pane == dispatcher.pane_id
                    && u.dispatcher_agent == dispatcher.agent_id
                    && u.contains(a)
            })
        })
        .map(|a| a.pane_id.clone())
        .collect()
}

/// The inbox states of every delivery the store tracks, by message id.
fn delivery_states(
    registry: &Arc<AgentPtyRegistry>,
    store: &FleetViewStore,
) -> HashMap<String, (String, Option<String>)> {
    let wanted: HashSet<(String, String)> = store
        .lock()
        .slots
        .iter()
        .filter(|(_, s)| !s.deliveries.is_empty())
        .map(|(pane, s)| (pane.clone(), s.agent_id.clone()))
        .collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    crate::agent_cards::inbox_delivery_states(registry, &wanted)
}

fn ring(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: Option<&str>, change: &str) {
    let Some(tx) = registry.agent_cards().sender() else {
        return;
    };
    // Errs only when nobody is subscribed, which is not a failure.
    let _ = tx.send(BroadcastMsg::Event(doorbell_event(
        pane_id, agent_id, change,
    )));
}

/// The doorbell for a change to `pane_id`'s row.
pub fn doorbell_event(
    pane_id: &str,
    agent_id: Option<&str>,
    change: &str,
) -> crate::event::AgentEvent {
    let mut metadata = HashMap::new();
    metadata.insert(
        DOORBELL_DISPATCHER_METADATA_KEY.to_string(),
        pane_id.to_string(),
    );
    metadata.insert(DOORBELL_CHANGE_METADATA_KEY.to_string(), change.to_string());
    crate::event::AgentEvent {
        session_id: format!("fleet-view:{pane_id}"),
        agent_type: crate::event::AgentType::None,
        event_type: crate::event::EventType::AgentCard,
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: Utc::now(),
        user_prompt: None,
        metadata,
        pane_id: Some(pane_id.to_string()),
        agent_id: agent_id.map(str::to_string),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    }
}

/// Whether `event` is a fleet-view doorbell, and for which dispatcher pane.
pub fn doorbell_dispatcher(event: &crate::event::AgentEvent) -> Option<&str> {
    (event.event_type == crate::event::EventType::AgentCard)
        .then(|| event.metadata.get(DOORBELL_DISPATCHER_METADATA_KEY))
        .flatten()
        .map(String::as_str)
}

// ---------------------------------------------------------------------------
// The verbs
// ---------------------------------------------------------------------------

/// `list-fleet-views`. Sends nothing to any agent.
pub async fn list(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
) -> FleetViewList {
    let deck = gather(registry, state).await;
    let store = registry.fleet_views();
    let states = delivery_states(registry, store);
    let mut inner = store.lock();
    compute(registry, &deck, &mut inner, &states)
}

/// The watcher's turn, every [`crate::agent_cards::WATCH_INTERVAL`]: while
/// any dispatcher has a slot, recompute the rows and ring a doorbell for each
/// row that changed since the last turn — a dispatcher that went unanswered,
/// a delivery that changed state, a reference answered, a dispatcher gone.
/// Sends nothing to any agent.
pub async fn tick(registry: &Arc<AgentPtyRegistry>, state: &crate::state::SharedState) {
    let store = registry.fleet_views();
    if store.is_empty() {
        return;
    }
    let deck = gather(registry, state).await;
    let states = delivery_states(registry, store);
    let mut changed = Vec::new();
    {
        let mut inner = store.lock();
        let before: HashSet<String> = inner.slots.keys().cloned().collect();
        let list = compute(registry, &deck, &mut inner, &states);
        for gone in before.iter().filter(|p| !inner.slots.contains_key(*p)) {
            changed.push((gone.clone(), None));
        }
        for row in &list.dispatchers {
            if !inner.slots.contains_key(&row.dispatcher_pane_id) {
                continue;
            }
            let hash = row_hash(row);
            if inner.rung.insert(row.dispatcher_pane_id.clone(), hash) != Some(hash) {
                changed.push((row.dispatcher_pane_id.clone(), Some(row.agent_id.clone())));
            }
        }
    }
    for (pane, agent) in changed {
        ring(registry, &pane, agent.as_deref(), CHANGE_STATE);
    }
}

fn row_hash(row: &FleetDispatcher) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(row).unwrap_or_default().hash(&mut h);
    h.finish()
}

/// `request-fleet-view`: ask the dispatcher in `pane_id` for a view, only if
/// `force`, or it has none, or its view is older than [`max_age`] — and in
/// every case only when no request younger than [`answer_timeout`] is still
/// unanswered. The one code path besides [`control`] that sends an agent
/// anything for this feature.
pub async fn request(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    force: bool,
) -> Result<FleetViewRequestResult, String> {
    let store = registry.fleet_views();
    let _turn = store.serial.lock().await;
    let deck = gather(registry, state).await;
    let Some(dispatcher) = deck.dispatcher(pane_id) else {
        return Err(not_a_dispatcher(pane_id));
    };
    let agent_id = dispatcher.agent_id.clone();
    let now = Instant::now();
    {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, &agent_id);
        if let Some(outstanding) = slot.outstanding(now, answer_timeout()) {
            return Ok(FleetViewRequestResult {
                asked: false,
                asked_at: Some(outstanding.at),
            });
        }
        let stale = slot
            .view
            .as_ref()
            .is_none_or(|v| now.saturating_duration_since(v.accepted) >= max_age());
        if !force && !stale {
            return Ok(FleetViewRequestResult {
                asked: false,
                asked_at: slot.asked.map(|a| a.at),
            });
        }
    }
    crate::agent_cards::post_card_message(
        registry,
        pane_id,
        &agent_id,
        REQUEST_POST_REASON,
        "fleet view request".to_string(),
        request_text(),
    )?;
    let asked = Asked {
        at: Utc::now(),
        when: Instant::now(),
    };
    store.lock().slot(pane_id, &agent_id).asked = Some(asked);
    ring(registry, pane_id, Some(&agent_id), CHANGE_REQUEST);
    Ok(FleetViewRequestResult {
        asked: true,
        asked_at: Some(asked.at),
    })
}

fn not_a_dispatcher(pane_id: &str) -> String {
    format!(
        "pane {pane_id} holds no running dispatcher; only dispatchers compose a fleet view, \
         and nothing was sent"
    )
}

/// Whether `text` may be sent as a control: not empty, within
/// [`crate::fleet_view::MAX_SENT_TEXT_CHARS`], and no control character but
/// a newline or a tab.
fn sendable(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= crate::fleet_view::MAX_SENT_TEXT_CHARS
        && text
            .chars()
            .all(|c| !c.is_control() || c == '\n' || c == '\t')
}

/// `fleet-control`: send exactly `text` to the dispatcher's inbox, bound to
/// its live agent, as the press of control `source_component_id` in
/// revision `revision` of its view. The text must be what that control shows:
/// a PromptButton's text with its placeholders filled
/// ([`crate::fleet_view::PromptButtonSpec::accepts`]), or what the user typed
/// in a TextField. A repeat of `request_id` answers the first press's message
/// id and sends nothing again.
pub async fn control(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    request: FleetControlRequest,
) -> Result<FleetControlResult, String> {
    let rid = request.request_id.as_str();
    if rid.is_empty()
        || rid.len() > MAX_REQUEST_ID_BYTES
        || !rid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
    {
        return Err(format!(
            "request_id must be 1 to {MAX_REQUEST_ID_BYTES} letters, digits, '-', '_', '.' or ':'; nothing was sent"
        ));
    }
    let store = registry.fleet_views();
    let _turn = store.serial.lock().await;
    let key = ControlKey {
        pane_id: request.dispatcher_pane_id.clone(),
        revision: request.revision,
        source_component_id: request.source_component_id.clone(),
        text: request.text.clone(),
    };
    {
        let mut inner = store.lock();
        inner.forget_old_controls(Instant::now());
        if let Some(seen) = inner.controls.get(rid) {
            return if seen.key == key {
                Ok(FleetControlResult {
                    message_id: seen.message_id.clone(),
                })
            } else {
                Err(
                    "this request id was already used for a different control; nothing was sent"
                        .to_string(),
                )
            };
        }
    }
    if !sendable(&request.text) {
        return Err(format!(
            "a control's text must be 1 to {} characters with no control characters but newlines and tabs; nothing was sent",
            crate::fleet_view::MAX_SENT_TEXT_CHARS
        ));
    }
    let deck = gather(registry, state).await;
    let pane_id = request.dispatcher_pane_id.as_str();
    let Some(dispatcher) = deck.dispatcher(pane_id) else {
        return Err(not_a_dispatcher(pane_id));
    };
    let agent_id = dispatcher.agent_id.clone();
    {
        let inner = store.lock();
        let Some(stored) = inner
            .slots
            .get(pane_id)
            .filter(|s| s.agent_id == agent_id)
            .and_then(|s| s.view.as_ref())
        else {
            return Err(format!(
                "the dispatcher in pane {pane_id} has no fleet view; nothing was sent"
            ));
        };
        if stored.revision != request.revision {
            return Err(format!(
                "revision {} of this fleet view is no longer shown (it is at revision {}); nothing was sent",
                request.revision, stored.revision
            ));
        }
        let component = request.source_component_id.as_str();
        let shown = match stored.view.prompt_button(component) {
            Some(button) => button.accepts(&request.text),
            None => stored.view.text_fields.iter().any(|id| id == component),
        };
        if !shown {
            return Err(if stored.view.prompt_button(component).is_some() {
                format!("the text is not what control `{component}` shows; nothing was sent")
            } else {
                format!(
                    "revision {} of this fleet view has no PromptButton or TextField `{component}`; nothing was sent",
                    request.revision
                )
            });
        }
    }
    let message_id = crate::agent_cards::post_card_message(
        registry,
        pane_id,
        &agent_id,
        CONTROL_POST_REASON,
        format!("fleet control: {}", request.source_component_id),
        request.text.clone(),
    )?;
    {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, &agent_id);
        slot.deliveries.push_back(Delivery {
            request_id: request.request_id.clone(),
            source_component_id: request.source_component_id.clone(),
            text: request.text.clone(),
            sent_at: Utc::now(),
            message_id: message_id.clone(),
            revision: request.revision,
            last: ("queued".to_string(), None),
        });
        while slot.deliveries.len() > MAX_DELIVERIES {
            slot.deliveries.pop_front();
        }
        inner.controls.insert(
            request.request_id.clone(),
            Remembered {
                key,
                message_id: message_id.clone(),
                at: Instant::now(),
            },
        );
    }
    ring(registry, pane_id, Some(&agent_id), CHANGE_STATE);
    Ok(FleetControlResult { message_id })
}

/// The refusal code of a view sent by a pane that is not a dispatcher.
pub const CODE_NOT_DISPATCHER: &str = "not_dispatcher";

/// The refusal code of a view the validator refused.
pub const CODE_VIEW_INVALID: &str = "view_invalid";

/// What a pane that is not a dispatcher is told.
pub const NOT_DISPATCHER_MESSAGE: &str = "only dispatchers compose a fleet view; this pane was not started as a dispatcher, so nothing was stored";

/// `fleet send`, admitted by the hook socket for `agent_id` in `pane_id`:
/// validate the view and keep it as that dispatcher's latest. Sends nothing
/// to any agent; answers the stored revision, or every refusal.
pub async fn store(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    view: &str,
) -> crate::event::FleetViewSendReply {
    let deck = gather(registry, state).await;
    if !deck.is_live_dispatcher(pane_id, agent_id) {
        return crate::event::FleetViewSendReply::refused(
            CODE_NOT_DISPATCHER,
            NOT_DISPATCHER_MESSAGE,
            Vec::new(),
        );
    }
    let validated = match crate::fleet_view::validate_view(view.as_bytes()) {
        Ok(v) => v,
        Err(refusals) => {
            return crate::event::FleetViewSendReply::refused(
                CODE_VIEW_INVALID,
                "the fleet view was not accepted; fix every reason and send it again",
                refusals.iter().map(ToString::to_string).collect(),
            );
        }
    };
    let store = registry.fleet_views();
    let _turn = store.serial.lock().await;
    let states = delivery_states(registry, store);
    let revision = {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, agent_id);
        slot.revision += 1;
        let revision = slot.revision;
        slot.view = Some(StoredView {
            revision,
            accepted_at: Utc::now(),
            accepted: Instant::now(),
            view: validated,
        });
        // Answered: the dispatcher is no longer not answering.
        slot.asked = None;
        compute(registry, &deck, &mut inner, &states);
        revision
    };
    ring(registry, pane_id, Some(agent_id), CHANGE_VIEW);
    crate::event::FleetViewSendReply {
        accepted: true,
        revision: Some(revision),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(json: &str) -> ValidatedView {
        crate::fleet_view::validate_view(json.as_bytes()).unwrap()
    }

    const DISPATCHER_VIEW: &str = include_str!("../tests/fixtures/fleet_view/dispatcher_view.json");

    #[test]
    fn the_request_is_short_and_names_both_commands() {
        let text = request_text();
        assert!(text.len() < 1024, "{text}");
        let bin = crate::platform::paths::binary_name();
        assert!(text.contains(&format!("{bin} fleet catalog")), "{text}");
        assert!(text.contains(&format!("{bin} fleet send --file")), "{text}");
        // The catalog is not carried.
        for c in crate::fleet_view::COMPONENTS {
            if c.name.len() > 4 {
                assert!(!text.contains(c.name), "{text} names {}", c.name);
            }
        }
    }

    #[test]
    fn the_timeouts_read_their_overrides() {
        assert_eq!(
            env_secs("DOT_AGENT_DECK_FLEET_VIEW_UNSET_FOR_TEST", DEFAULT_MAX_AGE),
            DEFAULT_MAX_AGE
        );
        assert_eq!(DEFAULT_MAX_AGE, Duration::from_secs(600));
        assert_eq!(DEFAULT_ANSWER_TIMEOUT, Duration::from_secs(300));
    }

    #[test]
    fn a_slot_is_unanswered_only_after_the_timeout_and_dedupes_until_then() {
        let mut slot = Slot::new("7");
        let t0 = Instant::now();
        let timeout = Duration::from_secs(5);
        assert!(!slot.not_answering(t0, timeout));
        assert!(slot.outstanding(t0, timeout).is_none());
        slot.asked = Some(Asked {
            at: Utc::now(),
            when: t0,
        });
        assert!(!slot.not_answering(t0 + Duration::from_secs(4), timeout));
        assert!(
            slot.outstanding(t0 + Duration::from_secs(4), timeout)
                .is_some()
        );
        assert!(slot.not_answering(t0 + Duration::from_secs(5), timeout));
        assert!(
            slot.outstanding(t0 + Duration::from_secs(5), timeout)
                .is_none()
        );
    }

    #[test]
    fn a_new_generation_in_the_pane_gets_a_fresh_slot() {
        let mut inner = Inner::default();
        inner.slot("p", "1").revision = 3;
        assert_eq!(inner.slot("p", "1").revision, 3);
        assert_eq!(inner.slot("p", "2").revision, 0);
        assert_eq!(inner.slot("p", "2").agent_id, "2");
    }

    #[test]
    fn controls_are_forgotten_after_the_memory_window() {
        let mut inner = Inner::default();
        let t0 = Instant::now();
        let key = || ControlKey {
            pane_id: "p".into(),
            revision: 1,
            source_component_id: "b".into(),
            text: "t".into(),
        };
        for (id, at) in [("old", t0), ("new", t0 + REQUEST_ID_MEMORY)] {
            inner.controls.insert(
                id.into(),
                Remembered {
                    key: key(),
                    message_id: format!("m-{id}"),
                    at,
                },
            );
        }
        inner.forget_old_controls(t0 + REQUEST_ID_MEMORY - Duration::from_secs(1));
        assert_eq!(inner.controls.len(), 2);
        inner.forget_old_controls(t0 + REQUEST_ID_MEMORY);
        assert!(!inner.controls.contains_key("old"));
        assert!(inner.controls.contains_key("new"));
    }

    #[test]
    fn control_text_must_be_sendable() {
        assert!(sendable("Merge #41.\nThen tell me."));
        assert!(sendable("café\tok"));
        assert!(!sendable(""));
        assert!(!sendable("   "));
        assert!(!sendable("bell\u{7}"));
        assert!(!sendable(
            &"x".repeat(crate::fleet_view::MAX_SENT_TEXT_CHARS + 1)
        ));
    }

    fn agent(pane: &str, name: &str, status: &str, dispatcher: bool) -> LiveAgent {
        LiveAgent {
            pane_id: pane.into(),
            agent_id: format!("{pane}-agent"),
            name: name.into(),
            status: status.into(),
            cwd: Some("/w".into()),
            dispatcher,
            orchestration_id: None,
        }
    }

    #[test]
    fn checked_refs_cover_every_deck_ref_and_agent_ref() {
        let v = view(DISPATCHER_VIEW);
        let agents = vec![agent("p1", "dispatcher", "thinking", true)];
        let mut refs = crate::reference_check::ReferenceView::default();
        let mut wanted = WantedRefs::default();
        let out = checked_refs(&v, Some("/w"), &agents, &refs, &mut wanted);
        for r in &v.deck_refs {
            assert!(out.contains_key(&r.component_id), "{}", r.component_id);
        }
        for r in &v.agent_refs {
            assert!(out.contains_key(&r.component_id), "{}", r.component_id);
        }
        // A ref without a repository needs the folder's origin first.
        if v.deck_refs.iter().any(|r| r.repo.is_none()) {
            assert!(wanted.cwds.contains("/w"));
        }
        // Once the origin is known, the references and main CI are wanted.
        refs.origins.insert("/w".into(), Some("o/r".into()));
        let mut wanted = WantedRefs::default();
        let out = checked_refs(&v, Some("/w"), &agents, &refs, &mut wanted);
        for r in &v.deck_refs {
            match (&out[&r.component_id], r.kind) {
                (FleetCheckedRef::Reference(c), DeckRefKind::PullRequest | DeckRefKind::Issue) => {
                    assert_eq!(c.field, r.component_id);
                    assert_eq!(c.number, r.number);
                }
                (FleetCheckedRef::MainCi { repo, .. }, DeckRefKind::MainCi) => {
                    assert!(repo.is_some());
                }
                (other, kind) => panic!("{kind:?} checked as {other:?}"),
            }
        }
        let prs = v
            .deck_refs
            .iter()
            .filter(|r| r.kind != DeckRefKind::MainCi)
            .count();
        assert!(wanted.refs.len() <= prs);
        assert!(!wanted.refs.is_empty() || prs == 0);
        if v.deck_refs.iter().any(|r| r.kind == DeckRefKind::MainCi) {
            assert!(!wanted.main_ci.is_empty());
        }
    }

    #[test]
    fn a_main_ci_ref_reads_the_dispatchers_origin() {
        let v = view(
            r#"[
          {"version":"1.0","createSurface":{"surfaceId":"fleet","catalogId":"https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
          {"version":"1.0","updateComponents":{"surfaceId":"fleet","components":[
            {"id":"root","component":"Column","children":["main","who"]},
            {"id":"main","component":"DeckRef","kind":"main-ci"},
            {"id":"who","component":"AgentRef","agent":"worker"}
          ]}},
          {"version":"1.0","updateDataModel":{"surfaceId":"fleet","path":"/composedAt","value":"2026-11-28T10:00:00Z"}}
        ]"#,
        );
        let agents = vec![
            agent("p1", "dispatcher", "thinking", true),
            agent("p2", "worker", "working", false),
        ];
        let mut refs = crate::reference_check::ReferenceView::default();
        let mut wanted = WantedRefs::default();
        let out = checked_refs(&v, Some("/w"), &agents, &refs, &mut wanted);
        assert_eq!(
            out["main"],
            FleetCheckedRef::MainCi {
                repo: None,
                result: MainCiResult::Pending
            }
        );
        assert!(wanted.cwds.contains("/w"));
        assert_eq!(
            out["who"],
            FleetCheckedRef::Agent {
                agent: "worker".into(),
                pane_id: Some("p2".into()),
                agent_id: Some("p2-agent".into()),
                status: "working".into(),
            }
        );
        refs.origins.insert("/w".into(), Some("O/R".into()));
        let mut wanted = WantedRefs::default();
        let out = checked_refs(&v, Some("/w"), &[], &refs, &mut wanted);
        assert!(
            matches!(&out["main"], FleetCheckedRef::MainCi { repo: Some(r), result: MainCiResult::Pending } if r == "O/R")
        );
        assert!(wanted.main_ci.contains("o/r"));
        assert!(
            matches!(&out["who"], FleetCheckedRef::Agent { status, pane_id: None, .. } if status == AGENT_NOT_FOUND)
        );
        // No origin: unavailable, and nothing to look up.
        refs.origins.insert("/w".into(), None);
        let mut wanted = WantedRefs::default();
        let out = checked_refs(&v, Some("/w"), &[], &refs, &mut wanted);
        assert!(matches!(
            &out["main"],
            FleetCheckedRef::MainCi {
                result: MainCiResult::Unavailable { .. },
                ..
            }
        ));
        assert!(wanted.main_ci.is_empty());
    }

    #[test]
    fn the_listing_round_trips_on_the_wire() {
        let list = FleetViewList {
            dispatchers: vec![FleetDispatcher {
                dispatcher_pane_id: "p1".into(),
                agent_id: "3".into(),
                name: "dispatcher".into(),
                status: "idle".into(),
                view: None,
                checked_refs: BTreeMap::from([
                    (
                        "who".to_string(),
                        FleetCheckedRef::Agent {
                            agent: "w".into(),
                            pane_id: None,
                            agent_id: None,
                            status: AGENT_NOT_FOUND.into(),
                        },
                    ),
                    (
                        "main".to_string(),
                        FleetCheckedRef::MainCi {
                            repo: Some("o/r".into()),
                            result: MainCiResult::Pending,
                        },
                    ),
                ]),
                asked_at: None,
                not_answering: false,
                deliveries: vec![],
                unit_panes: vec![],
            }],
            unowned_agents: vec!["p9".into()],
        };
        let json = serde_json::to_value(&list).unwrap();
        assert!(json["dispatchers"][0]["view"].is_null());
        assert!(json["dispatchers"][0]["asked_at"].is_null());
        assert_eq!(
            json["dispatchers"][0]["checked_refs"]["who"]["type"],
            "agent"
        );
        assert_eq!(
            json["dispatchers"][0]["checked_refs"]["main"]["type"],
            "main_ci"
        );
        let back: FleetViewList = serde_json::from_value(json).unwrap();
        assert_eq!(back, list);
    }

    #[test]
    fn a_doorbell_names_the_dispatcher_and_rides_the_card_doorbell() {
        let event = doorbell_event("p1", Some("3"), CHANGE_VIEW);
        assert_eq!(doorbell_dispatcher(&event), Some("p1"));
        assert_eq!(event.metadata[DOORBELL_CHANGE_METADATA_KEY], CHANGE_VIEW);
        assert!(crate::agent_cards::is_doorbell(&BroadcastMsg::Event(
            event.clone()
        )));
        // Not a card's: it names no card key.
        assert!(
            !event
                .metadata
                .contains_key(crate::agent_cards::AGENT_CARD_KEY_METADATA_KEY)
        );
        let mut plain = event;
        plain.metadata.clear();
        assert_eq!(doorbell_dispatcher(&plain), None);
    }

    #[test]
    fn units_own_their_agents() {
        let dispatcher = agent("p1", "dispatcher", "idle", true);
        let mut single = agent("p2", "unit", "working", false);
        single.agent_id = "u".into();
        let mut role = agent("p3", "role", "working", false);
        role.orchestration_id = Some("o-1".into());
        let deck = Deck {
            agents: vec![dispatcher.clone(), single.clone(), role.clone()],
            units: vec![
                Unit {
                    dispatcher_pane: "p1".into(),
                    dispatcher_agent: "p1-agent".into(),
                    single: Some(("p2".into(), "u".into())),
                    orchestration_id: None,
                },
                Unit {
                    dispatcher_pane: "p1".into(),
                    dispatcher_agent: "p1-agent".into(),
                    single: None,
                    orchestration_id: Some("o-1".into()),
                },
            ],
        };
        assert_eq!(unit_panes(&deck, &dispatcher), vec!["p2", "p3"]);
        assert!(deck.is_live_dispatcher("p1", "p1-agent"));
        assert!(!deck.is_live_dispatcher("p1", "other"));
        assert!(deck.dispatcher("p2").is_none());
    }
}
