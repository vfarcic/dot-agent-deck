//! PRD #2557: the daemon's side of the Brief tab (PRD #3014; the Fleet view
//! before it, whose name the wire keeps) — the pages agents composed, the
//! requests the deck sent them, and the controls pressed on them, as an
//! attach client reports them (provenance: [`message`]) — and the attach
//! requests and one hook message that reach it ([`request_brief`],
//! [`brief`], [`control`], [`handle_send`], and for older desktops
//! [`list`], [`request`] and [`message`]).
//!
//! PRD #3014: any live agent may have a page. Only [`list`], [`request`] and
//! [`message`], the verbs older desktops use, stay about dispatchers.
//!
//! **Cost.** Only [`request_brief`], [`request`], [`control`] and
//! [`message`] send anything to an agent.
//! Listing, reading, storing a view, the watcher's [`tick`] and an agent
//! merely existing send nothing, and start no reference lookup beyond what a
//! stored view names
//! ([`crate::reference_check::ReferenceChecks::set_wanted`]).
//!
//! **In memory only**, like [`crate::dispatched_units::DispatchedUnits`]: a
//! daemon restart forgets every view, request and delivery, and the next open
//! of the page asks again.
//!
//! The catalog, the validator and what a view names live in
//! [`crate::fleet_view`]; this module keeps what the daemon holds about each
//! agent's page and answers for it. Design record: `docs/develop/fleet-view.md`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent_pty::AgentPtyRegistry;
use crate::authoring_seeds::AuthoringKind;
use crate::event::BroadcastMsg;
/// Re-exported for the desktop, which reads the fleet view's wire from this
/// module only (linkage-check rule 12's allowlist names this module).
pub use crate::fleet_view::ControlValue;
use crate::fleet_view::{DeckRefKind, ValidatedView};
use crate::github_refs::ReferenceKind;
use crate::pull_request_info::MainCiResult;
pub use crate::reference_check::CheckResult;
use crate::reference_check::{CheckedReference, ReferenceChecks, WantedRefs};

/// How old a stored view may be before an ordinary open asks for a fresh
/// one, by default. Issue #2953: opening the view is what asks for a fresh
/// version, so this is only long enough that switching away from the view and
/// back does not ask again for the version that just arrived.
pub const DEFAULT_MAX_AGE: Duration = Duration::from_secs(60);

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

/// Issue #2616: the inbox reason of what an attach client sends as written in
/// the "Message the dispatcher" field under a dispatcher's fleet view.
pub const MESSAGE_POST_REASON: &str = "fleet_view_message";

/// Issue #2616: what starts the text of every message from the user in
/// Fleet; the text the client sent follows it exactly. "From the user" is
/// the attach client's assertion, not something the daemon verifies (see
/// [`message`]).
pub const MESSAGE_MARKER: &str = "Message from the user in Fleet: ";

/// Issue #2616: the `source_component_id` of a message's delivery in the
/// ledger. Reserved: the validator refuses it as a component id, so no
/// control of a view can share it.
pub use crate::fleet_view::MESSAGE_SOURCE_ID;

/// The deliveries a dispatcher's row keeps, newest last.
pub const MAX_DELIVERIES: usize = 16;

/// How long a control's request id is remembered, so a retry answers as the
/// first press and sends nothing again.
pub const REQUEST_ID_MEMORY: Duration = Duration::from_secs(10 * 60);

/// The most control request ids remembered at once. The desktop gives every
/// press a new request id and never reuses one for another press, so a
/// remembered id answers a literal duplicate transmission of one press (PRD
/// #2557, round 14 of the 2026-11-28 review).
const MAX_REMEMBERED_CONTROLS: usize = 1024;

/// The longest control request id accepted, in bytes.
pub const MAX_REQUEST_ID_BYTES: usize = 128;

/// The metadata key of a fleet-view doorbell naming the pane whose page changed (a
/// dispatcher's or, since PRD #3014, any agent's; the key keeps its name for
/// older desktops, which re-read their listing on it and find it unchanged). A
/// fleet-view doorbell ([`crate::event::EventType::AgentCard`], forwarded only
/// to subscribers that opted into it) carries this key; its reader re-reads
/// `list-fleet-views`.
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

/// What the deck asks an agent, for catalog version `version`. Short on
/// purpose: it names the two commands rather than carrying the catalog, so
/// it works whatever the agent's session still remembers, and for an agent
/// that was never told about the Brief (decision 6 of 2026-11-28, PRD
/// #3014). The catalog command names the version (issue #2616) and teaches
/// the rest, including what to do after a press; the repository's own
/// guidance is printed by that command, never carried here.
///
/// PRD #2737: from catalog version 3 on, one more sentence makes a page the
/// agent designs in HTML the default, so it does not fall back to a table
/// of components.
///
/// Issue #2953: `seen` is the version the user has on screen, so the agent
/// can tell what they already read.
pub fn request_text(version: u32, seen: Option<Seen>) -> String {
    let bin = crate::platform::paths::binary_name();
    let catalog = crate::fleet_view::catalog_command(version);
    let page = if version >= crate::fleet_view::CATALOG_VERSION_HTML {
        " Design the page freely in HTML by default."
    } else {
        ""
    };
    format!(
        "The user opened your Brief{}. Your Brief is the page you compose for them about the work \
         you are doing and what needs them: run \"{catalog}\" for the components and how to use \
         them if you do not have that version, then send it with \"{bin} brief send --file \
         <path>\".{page} The deck refuses a component that catalog version does not list. \
         {ASK_IN_CONVERSATION} Act on nothing while composing.",
        Seen::shown(seen)
    )
}

/// PRD #3014: the rule both requests end with. The Brief tab does not show an
/// agent's questions or permission prompts; its terminal does.
const ASK_IN_CONVERSATION: &str = "A question for the user, or anything that needs their approval, belongs in this conversation, because your terminal is where they answer it.";

/// PRD #2737: what the deck asks an agent whose page has aged past
/// [`max_age`] when the user opens its Brief again: not a new page, but
/// the sections that changed. Short on purpose, as [`request_text`] is; a
/// forced Refresh, and a page with no element a section update could
/// replace, still get [`request_text`].
///
/// `section` is the id of an element the deck can replace
/// ([`ValidatedView::page_section`]): when nothing changed, the agent
/// sends that one as it is, so the request is answered with an update the
/// deck accepts. It is named only when it is short and plain (at most
/// [`MAX_NAMED_SECTION_CHARS`] of ASCII letters, digits, `-`, `_`, `.` and
/// `:`), since it is the agent's own text; otherwise the advice names no
/// id. `seen` is as in [`request_text`].
pub fn catch_up_text(section: &str, seen: Option<Seen>) -> String {
    let bin = crate::platform::paths::binary_name();
    let plain = section.len() <= MAX_NAMED_SECTION_CHARS
        && section
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'));
    let unchanged = if plain {
        format!("the element with id \"{section}\"")
    } else {
        "one element with an id the page holds once".to_string()
    };
    format!(
        "The user opened your Brief again{}, and your page may be out of date. Catch it up: run \
         \"{bin} brief get\" to read the page the deck holds, then send only the sections \
         that changed with \"{bin} brief send --sections <path>\" (each element keeps its \
         id). If nothing changed, send {unchanged} as it is. {ASK_IN_CONVERSATION} Act on \
         nothing while catching up.",
        Seen::shown(seen)
    )
}

/// `text`, a [`request_text`] or [`catch_up_text`], naming the commands as an
/// older `dot-agent-deck` has them (`fleet …`). What `request-fleet-view` sends
/// is spelled so: its desktop is from before PRD #3014, and so may be the
/// command the agent runs, which has no `brief`.
fn in_legacy_commands(text: &str) -> String {
    let bin = crate::platform::paths::binary_name();
    text.replace(&format!("\"{bin} brief "), &format!("\"{bin} fleet "))
}

/// Issue #2953: the version of its view a dispatcher is told the user is
/// looking at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub revision: u64,
    /// When the deck accepted it.
    pub at: DateTime<Utc>,
    /// How old it was when the request was made.
    pub age: Duration,
}

impl Seen {
    /// The clause a request carries after "opened your Brief": nothing
    /// for an agent that has sent no view. A busy agent may read it
    /// much later, so the time is given in full and the age is as of the
    /// request.
    fn shown(seen: Option<Seen>) -> String {
        seen.map_or_else(String::new, |seen| {
            format!(
                " and sees revision {}, sent {}, {} before this request",
                seen.revision,
                seen.at.format("%Y-%m-%dT%H:%MZ"),
                age_words(seen.age)
            )
        })
    }
}

/// `age` in one whole unit, rounded down: `40 seconds`, `3 hours`.
fn age_words(age: Duration) -> String {
    let secs = age.as_secs();
    let (count, unit) = match secs {
        0..60 => (secs, "second"),
        60..3_600 => (secs / 60, "minute"),
        3_600..86_400 => (secs / 3_600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The longest section id [`catch_up_text`] names.
pub const MAX_NAMED_SECTION_CHARS: usize = 64;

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

/// One agent's row: a dispatcher's in [`FleetViewList::dispatchers`], and any
/// agent's as the answer to `get-brief`, whose `dispatcher_pane_id` is then
/// that agent's pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetDispatcher {
    pub dispatcher_pane_id: String,
    pub agent_id: String,
    /// The name the deck shows for it.
    pub name: String,
    /// Its live status, in the wire's words (`thinking`, `idle`, …).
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

/// PRD #2737: the most deck targets of a view's pages the deck checks, each
/// listed in [`FleetDispatcher::checked_refs`] beside the components' facts.
/// Re-exported for the desktop, which reads the fleet view's wire from this
/// module only.
pub use crate::fleet_page_html::MAX_PAGE_TARGETS;

/// A stored view, as the listing carries it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetViewSnapshot {
    /// 1 for the dispatcher generation's first view, one more for each after.
    pub revision: u64,
    /// This stored view's identity, never reused: not by the next revision,
    /// not by another generation in the same pane (whose revisions start at
    /// 1 again), not after a daemon restart. A control names it, so a press
    /// in a view the user saw can only act on that view (review finding of
    /// 2026-11-28).
    #[serde(default)]
    pub view_id: String,
    /// When the deck accepted it, by the deck's clock (the view's own
    /// `/composedAt` is in `messages`).
    pub composed_at: DateTime<Utc>,
    /// The A2UI messages exactly as the dispatcher sent them.
    pub messages: Value,
    /// Issue #2616: the catalog version the deck validated the view against,
    /// the version its request named. A daemon that predates catalog
    /// versions sends none, which reads as 1.
    #[serde(default = "first_catalog_version")]
    pub catalog_version: u32,
    /// PRD #2737: whether a section update could replace an element of the
    /// view's pages ([`crate::fleet_view::ValidatedView::page_section`]),
    /// which decides whether a press of a page's button, a message and a
    /// catch-up ask for sections or for the whole view. A client choosing
    /// the same line reads it here. A daemon that predates it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_sections: Option<bool>,
}

fn first_catalog_version() -> u32 {
    crate::fleet_view::CATALOG_VERSION_FIRST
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
    /// The revision of the view the control was pressed in; for a message
    /// ([`MESSAGE_SOURCE_ID`]), the revision shown when it was sent (0
    /// before the first view).
    pub revision: u64,
    /// PRD #3038: the decision the press answers, as the app that made it
    /// named it ([`FleetControlRequest::decision`]). A form's own text is in
    /// no page the deck holds, so without this an app that did not make the
    /// press could not hold the decision's other answers. A daemon or an app
    /// that predates it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<String>,
    /// Issue #2620: the route the press took and, on the typed or native
    /// route, its typed state (`state` keeps the inbox's word for it,
    /// [`crate::typed_delivery::legacy_state`]). All absent for a press made
    /// with an inbox verb.
    #[serde(flatten)]
    pub typed: crate::typed_delivery::TypedLedger,
}

/// The deck's fact about one deck-checked component of a view.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FleetCheckedRef {
    /// A `pull_request` or `issue` DeckRef: its checked reference,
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

/// Issue #2616: `send-fleet-view-message` as the attach socket receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetMessageRequest {
    pub dispatcher_pane_id: String,
    /// The agent id of the dispatcher whose field the user typed in, as the
    /// client's listing showed it (audit of issue #2616, finding S1). A
    /// message is refused unless that agent is still the dispatcher in
    /// `dispatcher_pane_id`, so a field drawn for a dispatcher that has since
    /// been replaced in the same pane never reaches its replacement.
    pub expected_agent_id: String,
    /// What the user typed, sent after [`MESSAGE_MARKER`] exactly as it is.
    pub text: String,
    pub request_id: String,
}

/// The answer to `fleet-control`, and to `send-fleet-view-message`.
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
    /// The [`FleetViewSnapshot::view_id`] of the view the control was pressed
    /// in. Required: a control without it is refused.
    pub view_id: Option<String>,
    pub source_component_id: String,
    pub text: String,
    /// What the user chose or typed, by input path: every placeholder of a
    /// PromptButton's text, and nothing else
    /// ([`crate::fleet_view::ValidatedView::check_control`]).
    pub values: BTreeMap<String, ControlValue>,
    pub request_id: String,
    /// PRD #3038: the decision this text answers, when it answers one: 1 to
    /// [`crate::fleet_view::MAX_BUTTON_NAME_CHARS`] characters. Kept with the
    /// press and listed again; it never reaches the agent.
    pub decision: Option<String>,
}

/// Why `decision` cannot name what a press answers, or `None` when it can.
pub(crate) fn decision_refusal(decision: Option<&str>) -> Option<String> {
    let max = crate::fleet_view::MAX_BUTTON_NAME_CHARS;
    decision
        .filter(|name| name.is_empty() || name.chars().count() > max)
        .map(|_| format!("a press's decision must be 1 to {max} characters; nothing was sent"))
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

struct StoredView {
    revision: u64,
    view_id: String,
    accepted_at: DateTime<Utc>,
    accepted: Instant,
    /// Shared, so a control is checked against it outside the store's lock.
    view: Arc<ValidatedView>,
    /// PRD #2737: the deck targets its pages' `data-fleet-open` and
    /// `data-fleet-ref` attributes name, read once when it is stored.
    page_targets: Vec<(String, crate::fleet_page_html::PageTarget)>,
}

impl StoredView {
    fn snapshot(&self) -> FleetViewSnapshot {
        FleetViewSnapshot {
            revision: self.revision,
            view_id: self.view_id.clone(),
            composed_at: self.accepted_at,
            messages: self.view.messages.clone(),
            catalog_version: self.view.catalog_version,
            page_sections: Some(self.view.page_section.is_some()),
        }
    }
}

/// The `html` of every page in `messages`.
fn page_htmls(messages: &Value) -> Vec<&str> {
    messages
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.pointer("/updateComponents/components"))
        .filter_map(Value::as_array)
        .flatten()
        .filter(|c| is_page_component(c))
        .filter_map(|c| c.get("html").and_then(Value::as_str))
        .collect()
}

/// Whether `component` is a page the agent designs in HTML.
fn is_page_component(component: &Value) -> bool {
    component
        .get("component")
        .and_then(Value::as_str)
        .is_some_and(crate::fleet_view::is_page)
}

/// The deck targets the pages of `messages` name, each once, at most
/// [`crate::fleet_page_html::MAX_PAGE_TARGETS`] in all.
fn view_page_targets(messages: &Value) -> Vec<(String, crate::fleet_page_html::PageTarget)> {
    let mut out: Vec<(String, crate::fleet_page_html::PageTarget)> = Vec::new();
    for html in page_htmls(messages) {
        for (key, target) in crate::fleet_page_html::page_targets(html) {
            if out.len() >= crate::fleet_page_html::MAX_PAGE_TARGETS {
                return out;
            }
            if !out.iter().any(|(k, _)| *k == key) {
                out.push((key, target));
            }
        }
    }
    out
}

/// A [`FleetViewSnapshot::view_id`]: the composing agent, the revision, and
/// a random part, so neither another generation in the pane nor a restarted
/// daemon (whose agent ids and revisions start again) mints the same one.
fn new_view_id(agent_id: &str, revision: u64) -> String {
    let mut nonce = [0u8; 8];
    if getrandom::fill(&mut nonce).is_err() {
        // No OS randomness: the clock still differs between daemon runs.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        nonce = now.to_le_bytes();
    }
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    format!("{agent_id}-{revision}-{hex}")
}

#[derive(Clone)]
struct Asked {
    at: DateTime<Utc>,
    when: Instant,
    /// Issue #2953: the request's inbox message, so an open does not send
    /// another while the dispatcher has yet to take this one.
    message_id: String,
}

struct Delivery {
    request_id: String,
    source_component_id: String,
    text: String,
    sent_at: DateTime<Utc>,
    message_id: String,
    revision: u64,
    decision: Option<String>,
    /// The last state read from the inbox, kept for a message the inbox no
    /// longer lists.
    last: (String, Option<String>),
    /// Issue #2620: how the press reached the agent, and its typed state as
    /// last read, kept for a delivery the typed store no longer holds.
    typed: crate::typed_delivery::TypedLedger,
}

/// What the deck holds about one dispatcher generation.
struct Slot {
    agent_id: String,
    revision: u64,
    view: Option<StoredView>,
    asked: Option<Asked>,
    /// Issue #2616: the catalog version a view from this dispatcher is
    /// validated against: the lowest version named by the requests made
    /// since it last answered, or, when none is pending, what its last
    /// request named; [`crate::fleet_view::CATALOG_VERSION_FIRST`] before
    /// any.
    catalog_version: u32,
    deliveries: VecDeque<Delivery>,
}

impl Slot {
    fn new(agent_id: &str) -> Self {
        Slot {
            agent_id: agent_id.to_string(),
            revision: 0,
            view: None,
            asked: None,
            catalog_version: crate::fleet_view::CATALOG_VERSION_FIRST,
            deliveries: VecDeque::new(),
        }
    }

    /// Issue #2616: the version a request naming `requested` makes this
    /// slot's. While a request is pending (asked and not answered, whether
    /// or not it still dedupes) the lower of the two, so every app that
    /// asked since the dispatcher last answered can draw its next view;
    /// otherwise `requested` itself.
    fn negotiate(&mut self, requested: u32) -> u32 {
        self.catalog_version = if self.asked.is_some() {
            self.catalog_version.min(requested)
        } else {
            requested
        };
        self.catalog_version
    }

    fn not_answering(&self, now: Instant, timeout: Duration) -> bool {
        self.asked
            .as_ref()
            .is_some_and(|a| now.saturating_duration_since(a.when) >= timeout)
    }

    /// The request still deduping others: asked, unanswered, and younger
    /// than the answer timeout.
    fn outstanding(&self, now: Instant, timeout: Duration) -> Option<&Asked> {
        self.asked
            .as_ref()
            .filter(|a| now.saturating_duration_since(a.when) < timeout)
    }
}

/// Issue #2953: whether an unanswered request in `state`, with the inbox's
/// `attention` flag, can still reach the dispatcher on its own: queued, or
/// held by the agent's integration behind the turn it is in, however long
/// (`HeldLong`). Such a request is not sent again by an open, because a
/// dispatcher busy past the answer timeout answers the one it has, and a
/// second would cost it another turn. One the deck lost track of, or that an
/// idle agent has sat on, may never arrive, so an open asks again.
fn can_still_arrive(
    state: crate::inbox::StateName,
    attention: Option<crate::inbox_display::AttentionKind>,
) -> bool {
    use crate::inbox::StateName;
    use crate::inbox_display::AttentionKind;
    match state {
        StateName::Queued => true,
        StateName::Fetched | StateName::Claimed => {
            matches!(attention, None | Some(AttentionKind::HeldLong))
        }
        StateName::Acknowledged | StateName::Undeliverable => false,
    }
}

/// [`can_still_arrive`] for message `message_id` of `agent_id` in `pane_id`,
/// read from the inbox now; `false` once the inbox no longer keeps it.
fn request_can_still_arrive(
    registry: &AgentPtyRegistry,
    pane_id: &str,
    agent_id: &str,
    message_id: &str,
) -> bool {
    let inbox = registry.inbox();
    let Some((state, _)) = inbox.message_state(pane_id, message_id) else {
        return false;
    };
    let attention = inbox
        .summary(pane_id, agent_id)
        .notices
        .attention
        .into_iter()
        .find(|item| item.message_id == message_id)
        .map(|item| item.kind);
    can_still_arrive(state, attention)
}

/// What a control's request id was used for, so a retry is recognised.
#[derive(PartialEq, Eq)]
struct ControlKey {
    pane_id: String,
    /// The agent a message was addressed to (issue #2616, audit finding
    /// S1), so a request id reused for another dispatcher in the same pane
    /// is a different request; `None` for a control, whose `view_id`
    /// already names the generation.
    agent_id: Option<String>,
    revision: u64,
    view_id: Option<String>,
    source_component_id: String,
    text: String,
    values: BTreeMap<String, ControlValue>,
    decision: Option<String>,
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

    /// Forget the control request ids older than [`REQUEST_ID_MEMORY`]. Only
    /// age: capacity is made by [`Self::remember_control`], when a new id is
    /// admitted, so looking up a remembered id never evicts it (review
    /// finding of 2026-11-28: evicting first let a retry at capacity post
    /// its control twice).
    fn forget_old_controls(&mut self, now: Instant) {
        self.controls
            .retain(|_, r| now.saturating_duration_since(r.at) < REQUEST_ID_MEMORY);
    }

    /// Remember what `request_id` sent, evicting the oldest remembered ids
    /// only when `request_id` is new and [`MAX_REMEMBERED_CONTROLS`] are held.
    fn remember_control(&mut self, request_id: String, remembered: Remembered) {
        if !self.controls.contains_key(&request_id) {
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
        self.controls.insert(request_id, remembered);
    }

    /// Drop the slots of agents `deck` does not show live.
    fn prune(&mut self, deck: &Deck) {
        self.slots
            .retain(|pane, slot| deck.live(pane, &slot.agent_id).is_some());
        let slots = &self.slots;
        self.rung.retain(|pane, _| slots.contains_key(pane));
    }

    /// Keep `view` as the latest of `agent_id` in `pane_id`, when `deck`
    /// shows that agent live in the pane; its revision, or
    /// `None` when it is not (it was replaced or stopped).
    fn publish(
        &mut self,
        deck: &Deck,
        pane_id: &str,
        agent_id: &str,
        view: ValidatedView,
    ) -> Option<u64> {
        deck.live(pane_id, agent_id)?;
        let slot = self.slot(pane_id, agent_id);
        slot.revision += 1;
        let revision = slot.revision;
        slot.view = Some(StoredView {
            revision,
            view_id: new_view_id(agent_id, revision),
            accepted_at: Utc::now(),
            accepted: Instant::now(),
            page_targets: view_page_targets(&view.messages),
            view: Arc::new(view),
        });
        // Answered: the dispatcher is no longer not answering.
        slot.asked = None;
        Some(revision)
    }
}

/// The daemon's fleet-view state. In memory only.
#[derive(Default)]
pub struct FleetViewStore {
    inner: Mutex<Inner>,
    /// The checked answers for the references the views name.
    references: ReferenceChecks,
    /// The daemon's fan-out to attached clients, once [`Self::install`] ran.
    broadcast: Mutex<Option<tokio::sync::broadcast::Sender<BroadcastMsg>>>,
    /// One turn at a time for what reads the deck, sends, and records what
    /// it sent: a request, a control, a store.
    serial: tokio::sync::Mutex<()>,
    /// Held by the one read of the deck on the blocking pool, from before it
    /// starts until it returns, including a read its operation stopped
    /// waiting for. A read waits for it, so a registry lock that stays
    /// contended parks at most one blocking thread, not one per operation.
    reader: Arc<tokio::sync::Mutex<()>>,
    /// TEST: how many operations have asked for the [`Self::serial`] turn,
    /// so a test can tell that one reached it (issue #2736, fourth review:
    /// reviewer N2, auditor S4).
    #[cfg(test)]
    turn_requests: std::sync::atomic::AtomicUsize,
    /// TEST: how many section updates have finished merging and validating
    /// a held page, so a test can tell where a merge ran (PRD #2737, audit
    /// findings 1 and 2).
    #[cfg(test)]
    merges: std::sync::atomic::AtomicUsize,
    /// TEST: the pane and agent of each row built, so a test can tell that
    /// one agent's read builds one (PRD #3014, review F2).
    #[cfg(test)]
    row_builds: Mutex<Vec<(String, String)>>,
}

impl std::fmt::Debug for FleetViewStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FleetViewStore").finish_non_exhaustive()
    }
}

impl FleetViewStore {
    /// Ring the doorbells on `broadcast`, the daemon's fan-out to attached
    /// clients.
    pub fn install(&self, broadcast: tokio::sync::broadcast::Sender<BroadcastMsg>) {
        *self.broadcast.lock().unwrap_or_else(|e| e.into_inner()) = Some(broadcast);
    }

    fn sender(&self) -> Option<tokio::sync::broadcast::Sender<BroadcastMsg>> {
        self.broadcast
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The deck's checked answers for the references the views name.
    pub fn references(&self) -> &ReferenceChecks {
        &self.references
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hold the store's lock, for a test of what waits on it.
    #[cfg(test)]
    pub(crate) fn hold_for_test(&self) -> impl Sized + '_ {
        self.lock()
    }

    /// TEST: how many operations have asked for the turn so far.
    #[cfg(test)]
    pub(crate) fn turn_requests_for_test(&self) -> usize {
        self.turn_requests.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// TEST: how many section updates have merged and validated a page.
    #[cfg(test)]
    pub(crate) fn merges_for_test(&self) -> usize {
        self.merges.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// TEST: the rows built since this was last asked, by pane and agent.
    #[cfg(test)]
    pub(crate) fn take_row_builds_for_test(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.row_builds.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// TEST: hold the [`Self::serial`] turn, as a long Fleet operation would.
    #[cfg(test)]
    pub(crate) async fn hold_turn_for_test(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.serial.lock().await
    }

    /// [`Self::lock`] without waiting: `None` while another holder has it.
    fn try_lock(&self) -> Option<MutexGuard<'_, Inner>> {
        match self.inner.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.lock().slots.is_empty()
    }

    /// One turn of reading the deck and then changing the store: wait for
    /// the [`Self::serial`] turn, only then `gather` (what the deck looks like
    /// now), then apply `then` under the store's lock. A listing, the
    /// watcher's tick and a publication each take one, so none of them
    /// applies a snapshot of the deck that is older than another's change
    /// (review finding of 2026-11-28: a listing gathered before a dispatcher
    /// published, then pruned the view it had just stored).
    ///
    /// The wait for the turn and the read together are bounded at
    /// [`TURN_DEADLINE`], one deadline from when the operation arrived: an
    /// operation queued behind others, or whose read stalls, fails with
    /// [`DeckReadStalled`] and changes nothing, so it neither holds every
    /// other Fleet operation behind it nor acts after its caller stopped
    /// waiting (rounds 10 and 11 of the 2026-11-28 review). The deadline can
    /// fire only while `gather` yields, which is why the deck's own read
    /// ([`gather`]) takes its blocking locks off the runtime (round 12).
    async fn turn<D, R>(
        &self,
        gather: impl std::future::Future<Output = D>,
        then: impl FnOnce(D, &mut Inner) -> R,
    ) -> Result<R, DeckReadStalled> {
        let deadline = turn_deadline();
        let _turn = self.take_turn(deadline).await?;
        let gathered = bounded_gather(deadline, gather).await?;
        let mut inner = self.lock();
        Ok(then(gathered, &mut inner))
    }

    /// Wait for the [`Self::serial`] turn until `deadline`.
    async fn take_turn(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, DeckReadStalled> {
        #[cfg(test)]
        self.turn_requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::timeout_at(deadline, self.serial.lock())
            .await
            .map_err(|_| DeckReadStalled)
    }
}

/// How long one Fleet operation may take, from when it arrives, to get its
/// turn and read the deck. Past it the operation gives up, changes nothing
/// and sends nothing. Well inside the desktop's fifteen-second reply bound,
/// so a press the daemon would refuse is refused before the desktop stops
/// waiting for it, rather than sent after the desktop gave up (round 11 of
/// the 2026-11-28 review).
pub const TURN_DEADLINE: Duration = Duration::from_secs(5);

/// The deadline of an operation arriving now: [`TURN_DEADLINE`] from now.
fn turn_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + TURN_DEADLINE
}

/// A Fleet operation did not get its turn and read the deck within
/// [`TURN_DEADLINE`]; the operation did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeckReadStalled;

impl std::fmt::Display for DeckReadStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the deck was too busy to take this within {}s; nothing was changed or sent, try again",
            TURN_DEADLINE.as_secs()
        )
    }
}

/// The refusal code of an operation that did not get its turn and read the
/// deck within [`TURN_DEADLINE`].
pub const CODE_DECK_BUSY: &str = "deck_busy";

impl DeckReadStalled {
    /// The refusal a request or a control answers: [`CODE_DECK_BUSY`] and why.
    fn refusal(self) -> String {
        format!("{CODE_DECK_BUSY}: {self}")
    }
}

/// `gather`, bounded at `deadline`.
async fn bounded_gather<D>(
    deadline: tokio::time::Instant,
    gather: impl std::future::Future<Output = D>,
) -> Result<D, DeckReadStalled> {
    tokio::time::timeout_at(deadline, gather)
        .await
        .map_err(|_| DeckReadStalled)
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

#[derive(Clone)]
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
        self.live(pane_id, agent_id).is_some_and(|a| a.dispatcher)
    }

    /// The agent running in `pane_id` now, whatever its role.
    fn agent_in(&self, pane_id: &str) -> Option<&LiveAgent> {
        self.agents.iter().find(|a| a.pane_id == pane_id)
    }

    /// Agent `agent_id`, when it is the one running in `pane_id` now.
    fn live(&self, pane_id: &str, agent_id: &str) -> Option<&LiveAgent> {
        self.agents
            .iter()
            .find(|a| a.pane_id == pane_id && a.agent_id == agent_id)
    }
}

/// What the deck looks like now, read off the async runtime.
///
/// The read takes the registry's and the session state's locks, which are
/// blocking (`std::sync`) locks in the registry's case. Taken inside a
/// future's `poll`, a contended one never lets the future yield, so the
/// deadline around it could not fire and the serial turn stayed held (review
/// finding of 2026-11-28 on `bounded_gather`). So the read runs on the
/// blocking pool, and its operation waits for the result as an ordinary
/// future that its deadline can drop. A read nobody waits for any more runs
/// to the end and its result is dropped: it changes nothing.
async fn gather(registry: &Arc<AgentPtyRegistry>, state: &crate::state::SharedState) -> Deck {
    let state = Arc::clone(state);
    off_runtime(registry, move |registry| gather_blocking(registry, &state)).await
}

/// [`gather`], plus the states of the deliveries the store shows (of `only`'s
/// pane, or of every one), read in the same trip off the runtime
/// ([`delivery_states`] reads the inbox).
async fn gather_with_deliveries(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    only: Option<&str>,
) -> (Deck, HashMap<String, (String, Option<String>)>) {
    let state = Arc::clone(state);
    let only = only.map(str::to_string);
    off_runtime(registry, move |registry| {
        (
            gather_blocking(registry, &state),
            delivery_states(registry, registry.fleet_views(), only.as_deref()),
        )
    })
    .await
}

/// Run `read` on the blocking pool, one at a time per store (see
/// [`FleetViewStore::reader`]). Waiting for it yields, so a deadline around
/// this future fires whatever locks `read` waits on.
async fn off_runtime<T: Send + 'static>(
    registry: &Arc<AgentPtyRegistry>,
    read: impl FnOnce(&Arc<AgentPtyRegistry>) -> T + Send + 'static,
) -> T {
    let reading = Arc::clone(&registry.fleet_views().reader)
        .lock_owned()
        .await;
    let registry = Arc::clone(registry);
    let join = tokio::task::spawn_blocking(move || {
        let _reading = reading;
        read(&registry)
    });
    match join.await {
        Ok(read) => read,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        // Cancelled only as the runtime shuts down; the deadline answers.
        Err(_) => std::future::pending().await,
    }
}

fn gather_blocking(registry: &Arc<AgentPtyRegistry>, state: &crate::state::SharedState) -> Deck {
    let mut records: Vec<_> = registry
        .agent_records()
        .into_iter()
        .filter(|r| r.pane_id_env.as_deref().is_some_and(|p| !p.is_empty()))
        .collect();
    records.sort_by_key(|r| r.id.parse::<u64>().unwrap_or(u64::MAX));
    let mut agents = Vec::with_capacity(records.len());
    {
        let guard = state.blocking_read();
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
                    .map_or("unknown", |l| session_status_name(&l.status))
                    .to_string()
            };
            let orchestration_id = match &record.tab_membership {
                Some(crate::agent_pty::TabMembership::Orchestration {
                    orchestration_id, ..
                }) => orchestration_id.clone(),
                _ => None,
            };
            agents.push(LiveAgent {
                name: agent_name(&record, &pane_id),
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
/// an agent working in `cwd`. Records in `wanted` what the reference
/// monitor must resolve or look up for them.
fn checked_refs(
    view: &ValidatedView,
    page_targets: &[(String, crate::fleet_page_html::PageTarget)],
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
                FleetCheckedRef::Reference(crate::reference_check::check_reference(
                    &deck_ref.component_id,
                    &deck_ref_claim(deck_ref),
                    kind,
                    cwd,
                    refs,
                    wanted,
                ))
            }
            DeckRefKind::MainCi => {
                let repo = main_ci_repo(deck_ref.repo.as_deref(), cwd, refs, wanted);
                let result = match &repo {
                    Some(repo) => crate::reference_check::check_main_ci(repo, refs, wanted),
                    // Its folder's origin is not probed yet.
                    None if cwd.is_some_and(|c| !refs.origins.contains_key(c)) => {
                        MainCiResult::Pending
                    }
                    None => MainCiResult::Unavailable {
                        reason: crate::reference_check::REASON_UNRECOGNISED.to_string(),
                        detail: Some("no GitHub origin for the agent's folder".to_string()),
                    },
                };
                FleetCheckedRef::MainCi { repo, result }
            }
        };
        out.insert(deck_ref.component_id.clone(), checked);
    }
    for agent_ref in &view.agent_refs {
        let found = find_agent(agents, &agent_ref.agent);
        out.insert(
            agent_ref.component_id.clone(),
            agent_fact(&agent_ref.agent, found),
        );
    }
    // PRD #2737: the page's own deck targets, keyed by the target as the
    // page wrote it, checked exactly as a DeckRef or an AgentRef is. A
    // component whose id is the same string keeps its own fact.
    for (key, target) in page_targets {
        if out.contains_key(key) {
            continue;
        }
        use crate::fleet_page_html::PageTarget;
        let checked = match target {
            PageTarget::PullRequest(number) | PageTarget::Issue(number) => {
                let kind = if matches!(target, PageTarget::PullRequest(_)) {
                    ReferenceKind::PullRequest
                } else {
                    ReferenceKind::Issue
                };
                FleetCheckedRef::Reference(crate::reference_check::check_reference(
                    key,
                    &format!("#{number}"),
                    kind,
                    cwd,
                    refs,
                    wanted,
                ))
            }
            PageTarget::Agent(agent) => {
                let found = agents
                    .iter()
                    .find(|a| a.agent_id == *agent)
                    .or_else(|| find_agent(agents, agent));
                // The badge names the agent as the deck shows it, not the
                // target's id: the desktop matches the target against the
                // fact's agent id, name and pane id, so each form the deck
                // resolves still matches.
                agent_fact(found.map_or(agent.as_str(), |a| a.name.as_str()), found)
            }
        };
        out.insert(key.clone(), checked);
    }
    out
}

/// What [`checked_refs`] records in `wanted` for a view, building none of its
/// facts.
fn want_refs(
    view: &ValidatedView,
    page_targets: &[(String, crate::fleet_page_html::PageTarget)],
    cwd: Option<&str>,
    refs: &crate::reference_check::ReferenceView,
    wanted: &mut WantedRefs,
) {
    use crate::fleet_page_html::PageTarget;
    use crate::reference_check::{want_main_ci, want_reference};
    for deck_ref in &view.deck_refs {
        let kind = match deck_ref.kind {
            DeckRefKind::PullRequest => ReferenceKind::PullRequest,
            DeckRefKind::Issue => ReferenceKind::Issue,
            DeckRefKind::MainCi => {
                if let Some(repo) = main_ci_repo(deck_ref.repo.as_deref(), cwd, refs, wanted) {
                    want_main_ci(&repo, wanted);
                }
                continue;
            }
        };
        want_reference(&deck_ref_claim(deck_ref), kind, cwd, refs, wanted);
    }
    for (key, target) in page_targets {
        let (kind, number) = match target {
            PageTarget::PullRequest(number) => (ReferenceKind::PullRequest, number),
            PageTarget::Issue(number) => (ReferenceKind::Issue, number),
            PageTarget::Agent(_) => continue,
        };
        // A component whose id is the same string keeps its own fact.
        if !view.deck_refs.iter().any(|r| r.component_id == *key)
            && !view.agent_refs.iter().any(|r| r.component_id == *key)
        {
            want_reference(&format!("#{number}"), kind, cwd, refs, wanted);
        }
    }
}

/// The reference a pull request's or issue's DeckRef names, as an agent would
/// write it.
fn deck_ref_claim(deck_ref: &crate::fleet_view::DeckRefSpec) -> String {
    let number = deck_ref.number.unwrap_or_default();
    match &deck_ref.repo {
        Some(repo) => format!("{repo}#{number}"),
        None => format!("#{number}"),
    }
}

/// The repository a default-branch CI DeckRef is of: the one it names, else
/// the origin of the agent's folder `cwd`, recorded in `wanted`, once known.
fn main_ci_repo(
    named: Option<&str>,
    cwd: Option<&str>,
    refs: &crate::reference_check::ReferenceView,
    wanted: &mut WantedRefs,
) -> Option<String> {
    if let Some(repo) = named {
        return Some(repo.to_string());
    }
    let cwd = cwd?;
    wanted.cwds.insert(cwd.to_string());
    refs.origins.get(cwd).cloned().flatten()
}

/// The live agent an AgentRef's `agent` names: by name, then pane id, then
/// name in any case.
fn find_agent<'a>(agents: &'a [LiveAgent], wanted: &str) -> Option<&'a LiveAgent> {
    let wanted = wanted.trim();
    agents
        .iter()
        .find(|a| a.name == wanted)
        .or_else(|| agents.iter().find(|a| a.pane_id == wanted))
        .or_else(|| agents.iter().find(|a| a.name.eq_ignore_ascii_case(wanted)))
}

/// The fact an AgentRef (or a page's `agent:` target) naming `agent` gets.
fn agent_fact(agent: &str, found: Option<&LiveAgent>) -> FleetCheckedRef {
    match found {
        Some(a) => FleetCheckedRef::Agent {
            agent: agent.to_string(),
            pane_id: Some(a.pane_id.clone()),
            agent_id: Some(a.agent_id.clone()),
            status: a.status.clone(),
        },
        None => FleetCheckedRef::Agent {
            agent: agent.to_string(),
            pane_id: None,
            agent_id: None,
            status: AGENT_NOT_FOUND.to_string(),
        },
    }
}

/// Whether `name` is a status word this listing uses for an agent, "unknown"
/// aside. A client shows any other word as unknown.
pub fn is_status_name(name: &str) -> bool {
    matches!(
        name,
        "waiting_for_input"
            | "blocked"
            | "error"
            | "waiting"
            | "working"
            | "thinking"
            | "compacting"
            | "idle"
            | "stopped"
    )
}

fn session_status_name(status: &crate::state::SessionStatus) -> &'static str {
    use crate::state::SessionStatus as S;
    match status {
        S::Thinking => "thinking",
        S::Working => "working",
        S::Compacting => "compacting",
        S::WaitingForInput => "waiting_for_input",
        S::Idle => "idle",
        S::Error => "error",
        S::Blocked => "blocked",
        S::Waiting => "waiting",
        S::Unknown => "unknown",
    }
}

/// The name an agent's row shows: the record's display name, else its orchestration
/// role, else its agent type's name, else its pane id.
fn agent_name(record: &crate::agent_pty::AgentRecord, pane_id: &str) -> String {
    if let Some(name) = record
        .display_name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
    {
        return name.to_string();
    }
    if let Some(crate::agent_pty::TabMembership::Orchestration { role_name, .. }) =
        &record.tab_membership
        && !role_name.trim().is_empty()
    {
        return role_name.clone();
    }
    let agent_type = record
        .live
        .as_ref()
        .and_then(|l| l.agent_type.clone())
        .or_else(|| record.agent_type.clone());
    if let Some(t) = agent_type.filter(|t| *t != crate::event::AgentType::None) {
        return crate::hook_binary::agent_display_name(&t).to_string();
    }
    pane_id.to_string()
}

/// Drop the slots of agents that are gone, compute the row of every live
/// dispatcher and of every other agent the store holds something for, and
/// record what the stored views want looked up.
///
/// The wanted set ([`crate::reference_check::ReferenceChecks::set_wanted`])
/// is the union of what the **latest view of each live agent** names: it is
/// replaced every time the rows are computed — a listing, a read, a store,
/// the watcher's tick — so an agent that goes away takes its references with
/// it at the next of those, and an agent with no view wants nothing.
fn rows(
    registry: &Arc<AgentPtyRegistry>,
    deck: &Deck,
    inner: &mut Inner,
    states: &HashMap<String, (String, Option<String>)>,
) -> Vec<FleetDispatcher> {
    rows_of(registry, deck, inner, states, None)
}

/// [`rows`], or with `only` the row of that agent alone, whatever the store
/// holds for it: of every other agent just the wanted references are read, so
/// one agent's read does not copy the pages and facts of the rest.
fn rows_of(
    registry: &Arc<AgentPtyRegistry>,
    deck: &Deck,
    inner: &mut Inner,
    states: &HashMap<String, (String, Option<String>)>,
    only: Option<&LiveAgent>,
) -> Vec<FleetDispatcher> {
    inner.prune(deck);
    let refs = registry.fleet_views().references().view();
    let mut wanted = WantedRefs::default();
    let now = Instant::now();
    let timeout = answer_timeout();
    let mut rows = Vec::new();
    for agent in &deck.agents {
        let slot = inner
            .slots
            .get_mut(&agent.pane_id)
            .filter(|s| s.agent_id == agent.agent_id);
        match only {
            Some(only) if only.agent_id != agent.agent_id || only.pane_id != agent.pane_id => {
                if let Some(stored) = slot.as_ref().and_then(|s| s.view.as_ref()) {
                    want_refs(
                        &stored.view,
                        &stored.page_targets,
                        agent.cwd.as_deref(),
                        &refs,
                        &mut wanted,
                    );
                }
                continue;
            }
            None if slot.is_none() && !agent.dispatcher => continue,
            _ => {}
        }
        #[cfg(test)]
        registry
            .fleet_views()
            .row_builds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((agent.pane_id.clone(), agent.agent_id.clone()));
        let mut row = bare_row(deck, agent);
        if let Some(slot) = slot {
            if let Some(stored) = &slot.view {
                row.view = Some(stored.snapshot());
                row.checked_refs = checked_refs(
                    &stored.view,
                    &stored.page_targets,
                    agent.cwd.as_deref(),
                    &deck.agents,
                    &refs,
                    &mut wanted,
                );
            }
            row.asked_at = slot.asked.as_ref().map(|a| a.at);
            row.not_answering = slot.not_answering(now, timeout);
            for d in slot.deliveries.iter_mut() {
                match d.typed.route {
                    // Issue #2620: a typed or native press lives in the typed
                    // store until it ends, under its delivery id.
                    Some(
                        crate::typed_delivery::Route::Typed | crate::typed_delivery::Route::Native,
                    ) => {
                        let typed = registry.typed_deliveries().get(&d.message_id);
                        if let Some(typed) = &typed
                            && let Some(inbox_id) = typed.inbox_id.as_ref()
                            && typed.route == crate::typed_delivery::Route::Inbox
                        {
                            // Issue #2736 (second review, reviewer B2.1): a
                            // press the deck posted to the inbox is the inbox
                            // message's from then on, never "delivered".
                            follow_to_inbox(d, inbox_id, typed.ledger(), states);
                        } else if let Some(typed) = typed {
                            d.typed = typed.ledger();
                            let failed = typed.fail_reason.and_then(|r| {
                                serde_json::to_value(r)
                                    .ok()
                                    .and_then(|v| v.as_str().map(str::to_string))
                            });
                            d.last = (
                                crate::typed_delivery::legacy_state(typed.state).to_string(),
                                failed,
                            );
                        }
                    }
                    _ => {
                        if let Some(state) = states.get(&d.message_id) {
                            d.last = state.clone();
                        }
                    }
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
                    decision: d.decision.clone(),
                    typed: d.typed.clone(),
                })
                .collect();
        }
        rows.push(row);
    }
    registry.fleet_views().references().set_wanted(wanted);
    rows
}

/// `agent`'s row before anything the store holds about it.
fn bare_row(deck: &Deck, agent: &LiveAgent) -> FleetDispatcher {
    FleetDispatcher {
        dispatcher_pane_id: agent.pane_id.clone(),
        agent_id: agent.agent_id.clone(),
        name: agent.name.clone(),
        status: agent.status.clone(),
        view: None,
        checked_refs: BTreeMap::new(),
        asked_at: None,
        not_answering: false,
        deliveries: Vec::new(),
        unit_panes: if agent.dispatcher {
            unit_panes(deck, agent)
        } else {
            Vec::new()
        },
    }
}

/// The answer to `list-fleet-views` from `rows`: the dispatchers' alone, as
/// an older desktop expects, and the agents no dispatcher owns.
fn listing(deck: &Deck, rows: Vec<FleetDispatcher>) -> FleetViewList {
    let dispatchers = rows
        .into_iter()
        .filter(|row| deck.is_live_dispatcher(&row.dispatcher_pane_id, &row.agent_id))
        .collect();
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

/// Issue #2736 (second review, reviewer B2.1): ledger record `d` of a typed
/// press the deck posted to the agent's inbox as `inbox_id`: it follows the
/// inbox message, in the inbox message's state (`states`), queued while
/// that is not known. [`move_typed_to_inbox`] makes the same move first;
/// this covers a reader that meets the press already ended.
fn follow_to_inbox(
    d: &mut Delivery,
    inbox_id: &str,
    typed: crate::typed_delivery::TypedLedger,
    states: &HashMap<String, (String, Option<String>)>,
) {
    d.message_id = inbox_id.to_string();
    d.typed = typed;
    d.last = states
        .get(inbox_id)
        .cloned()
        .unwrap_or_else(|| ("queued".to_string(), None));
}

/// The inbox states of every delivery the store tracks (for `only`'s pane, or
/// for every one), by message id.
fn delivery_states(
    registry: &Arc<AgentPtyRegistry>,
    store: &FleetViewStore,
    only: Option<&str>,
) -> HashMap<String, (String, Option<String>)> {
    let wanted: HashSet<(String, String)> = store
        .lock()
        .slots
        .iter()
        .filter(|(pane, s)| !s.deliveries.is_empty() && only.is_none_or(|p| p == pane.as_str()))
        .map(|(pane, s)| (pane.clone(), s.agent_id.clone()))
        .collect();
    if wanted.is_empty() {
        return HashMap::new();
    }
    crate::deck_message::inbox_delivery_states(registry, &wanted)
}

fn ring(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: Option<&str>, change: &str) {
    let Some(tx) = registry.fleet_views().sender() else {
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

/// `list-fleet-views`. Sends nothing to any agent. Refused when the deck
/// could not be read within [`TURN_DEADLINE`].
pub async fn list(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
) -> Result<FleetViewList, DeckReadStalled> {
    let store = registry.fleet_views();
    store
        .turn(
            gather_with_deliveries(registry, state, None),
            |(deck, states), inner| {
                let rows = rows(registry, &deck, inner, &states);
                listing(&deck, rows)
            },
        )
        .await
}

/// `get-brief` (PRD #3014): the row of agent `agent_id` in `pane_id`, its
/// `view` `None` while it has sent none. Sends nothing to any agent. Refused
/// when that agent does not run in the pane now, or when the deck could not
/// be read within [`TURN_DEADLINE`].
pub async fn brief(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
) -> Result<FleetDispatcher, String> {
    registry
        .fleet_views()
        .turn(
            gather_with_deliveries(registry, state, Some(pane_id)),
            |(deck, states), inner| {
                let agent = deck.live(pane_id, agent_id)?;
                rows_of(registry, &deck, inner, &states, Some(agent)).pop()
            },
        )
        .await
        .map_err(DeckReadStalled::refusal)?
        .ok_or_else(|| not_running(pane_id, agent_id))
}

/// How often the daemon looks for changes to the rows.
pub const WATCH_INTERVAL: Duration = Duration::from_millis(250);

/// Whether `msg` is a fleet-view doorbell: forwarded only to a subscriber
/// that opted into them.
pub fn is_doorbell(msg: &BroadcastMsg) -> bool {
    matches!(msg, BroadcastMsg::Event(e) if e.event_type == crate::event::EventType::AgentCard)
}

/// The daemon's watcher: [`tick`], every [`WATCH_INTERVAL`].
pub fn spawn_watcher(
    registry: Arc<AgentPtyRegistry>,
    state: crate::state::SharedState,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(WATCH_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            tick(&registry, &state).await;
        }
    })
}

/// The watcher's turn, every [`WATCH_INTERVAL`]: while any agent has a
/// slot, recompute the rows and ring a doorbell for each
/// row that changed since the last turn — an agent that went unanswered,
/// a delivery that changed state, a reference answered, an agent gone.
/// Sends nothing to any agent.
pub async fn tick(registry: &Arc<AgentPtyRegistry>, state: &crate::state::SharedState) {
    let store = registry.fleet_views();
    if store.is_empty() {
        return;
    }
    // A tick whose read stalled is skipped; the next one reads again.
    let Ok(changed) = store
        .turn(
            gather_with_deliveries(registry, state, None),
            |(deck, states), inner| {
                let mut changed = Vec::new();
                let before: HashSet<String> = inner.slots.keys().cloned().collect();
                let rows = rows(registry, &deck, inner, &states);
                for gone in before.iter().filter(|p| !inner.slots.contains_key(*p)) {
                    changed.push((gone.clone(), None));
                }
                for row in &rows {
                    if !inner.slots.contains_key(&row.dispatcher_pane_id) {
                        continue;
                    }
                    let hash = row_hash(row);
                    if inner.rung.insert(row.dispatcher_pane_id.clone(), hash) != Some(hash) {
                        changed.push((row.dispatcher_pane_id.clone(), Some(row.agent_id.clone())));
                    }
                }
                changed
            },
        )
        .await
    else {
        return;
    };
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

/// `request-fleet-view`, the verb of desktops from before PRD #3014: [`ask`]
/// the dispatcher in `pane_id`, whichever agent that is now.
pub async fn request(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    force: bool,
    catalog_version: Option<u32>,
) -> Result<FleetViewRequestResult, String> {
    ask(registry, state, pane_id, None, force, catalog_version).await
}

/// `request-brief` (PRD #3014): [`ask`] agent `agent_id` in `pane_id`,
/// whatever its role. Refused, and nobody asked, when another agent runs in
/// the pane now.
pub async fn request_brief(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    force: bool,
    catalog_version: Option<u32>,
) -> Result<FleetViewRequestResult, String> {
    ask(
        registry,
        state,
        pane_id,
        Some(agent_id),
        force,
        catalog_version,
    )
    .await
}

/// Ask agent `expected` in `pane_id` for a view (none named: the dispatcher
/// there), only if `force`, or it has none, or its view is older than [`max_age`] — and in
/// every case only when no request younger than [`answer_timeout`] is still
/// unanswered. Without `force`, a request of any age that can still reach it
/// dedupes too ([`can_still_arrive`]). With [`control`] and [`message`], the
/// code paths that send an agent anything for this feature.
///
/// Issue #2616: `catalog_version` is the catalog version the asking app
/// draws (none: [`crate::fleet_view::CATALOG_VERSION_FIRST`]; past this
/// build's latest: the latest). While a request is pending, a call naming a
/// lower version lowers what the dispatcher's next view is validated
/// against, and sends nothing more ([`Slot::negotiate`]).
async fn ask(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    expected: Option<&str>,
    force: bool,
    catalog_version: Option<u32>,
) -> Result<FleetViewRequestResult, String> {
    use crate::fleet_view::{CATALOG_VERSION_FIRST, CATALOG_VERSION_LATEST};
    let requested = catalog_version
        .unwrap_or(CATALOG_VERSION_FIRST)
        .clamp(CATALOG_VERSION_FIRST, CATALOG_VERSION_LATEST);
    let store = registry.fleet_views();
    let deadline = turn_deadline();
    let _turn = store
        .take_turn(deadline)
        .await
        .map_err(DeckReadStalled::refusal)?;
    let deck = bounded_gather(deadline, gather(registry, state))
        .await
        .map_err(DeckReadStalled::refusal)?;
    let asked = match expected {
        Some(agent_id) => deck
            .live(pane_id, agent_id)
            .ok_or_else(|| not_running(pane_id, agent_id))?,
        None => deck
            .dispatcher(pane_id)
            .ok_or_else(|| not_a_dispatcher(pane_id))?,
    };
    let agent_id = asked.agent_id.clone();
    let now = Instant::now();
    // Refresh past the timeout asks again whatever the first request's state:
    // it is the user's way out when that one never reaches the agent. Read
    // before the store's lock; the turn keeps the slot's request as it is.
    let asked_message = store
        .lock()
        .slot(pane_id, &agent_id)
        .asked
        .as_ref()
        .filter(|_| !force)
        .map(|a| a.message_id.clone());
    let still_arriving =
        asked_message.is_some_and(|id| request_can_still_arrive(registry, pane_id, &agent_id, &id));
    let (version, aged, seen) = {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, &agent_id);
        // A pending request is lowered whether or not this call sends
        // another; with none pending, only a request actually sent below
        // sets the version.
        if slot.asked.is_some() {
            slot.negotiate(requested);
        }
        let pending = slot
            .outstanding(now, answer_timeout())
            .or_else(|| slot.asked.as_ref().filter(|_| still_arriving));
        if let Some(outstanding) = pending {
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
                asked_at: slot.asked.as_ref().map(|a| a.at),
            });
        }
        let version = if slot.asked.is_some() {
            slot.catalog_version
        } else {
            requested
        };
        let aged = slot
            .view
            .as_ref()
            .filter(|_| !force)
            .map(|v| Arc::clone(&v.view));
        let seen = slot.view.as_ref().map(|v| Seen {
            revision: v.revision,
            at: v.accepted_at,
            age: now.saturating_duration_since(v.accepted),
        });
        (version, aged, seen)
    };
    // PRD #2737: an aged page on an ordinary open is caught up section by
    // section; Refresh, and a view no section update could bring up to date
    // at this version, gets the whole compose request.
    let catch_up = aged.and_then(|view| catch_up_section(&view, version));
    let text = match catch_up {
        Some(section) => catch_up_text(&section, seen),
        None => request_text(version, seen),
    };
    let message_id = crate::deck_message::post_message(
        registry,
        pane_id,
        &agent_id,
        REQUEST_POST_REASON,
        "brief request".to_string(),
        // Only `request-fleet-view` names no agent.
        match expected {
            Some(_) => text,
            None => in_legacy_commands(&text),
        },
    )?;
    let asked = Asked {
        at: Utc::now(),
        when: Instant::now(),
        message_id,
    };
    let asked_at = asked.at;
    {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, &agent_id);
        slot.catalog_version = version;
        slot.asked = Some(asked);
    }
    ring(registry, pane_id, Some(&agent_id), CHANGE_REQUEST);
    Ok(FleetViewRequestResult {
        asked: true,
        asked_at: Some(asked_at),
    })
}

/// The section an update of `view` at catalog version `version` could name as
/// its example. `None` when the deck could not take one: the view has no page,
/// or none with an element to replace, or (PRD #3038) the page itself is not
/// valid at that version, which every update is checked against whole. So an
/// app that cannot draw a `ScriptPage`, and one for which an `HtmlPage` may no
/// longer hold scripts, get a new page rather than sections the deck refuses.
fn catch_up_section(view: &ValidatedView, version: u32) -> Option<String> {
    if version < crate::fleet_view::CATALOG_VERSION_HTML || view.html_pages.is_empty() {
        return None;
    }
    let section = view.page_section.clone()?;
    let holds = view.catalog_version == version
        || serde_json::to_vec(&view.messages)
            .is_ok_and(|bytes| crate::fleet_view::validate_view_at(&bytes, version).is_ok());
    holds.then_some(section)
}

/// The refusal of a verb that reaches dispatchers only.
fn not_a_dispatcher(pane_id: &str) -> String {
    format!("pane {pane_id} holds no running dispatcher; nothing was sent")
}

/// The refusal of a request or a read naming an agent that does not run in
/// the pane now (PRD #3014), so a late open never reaches its successor.
fn not_running(pane_id: &str, agent_id: &str) -> String {
    format!(
        "agent {agent_id} is no longer running in pane {pane_id}: it ended or was replaced; \
         nothing was sent"
    )
}

/// The refusal of a message addressed to a dispatcher that is no longer the
/// one in `pane_id` (audit of issue #2616, finding S1).
fn replaced_dispatcher(pane_id: &str) -> String {
    format!(
        "the dispatcher in pane {pane_id} has changed since this message was written: another \
         agent runs there now; nothing was sent"
    )
}

/// Whether `text` may be sent as a control: not empty, within
/// [`crate::fleet_view::MAX_SENT_TEXT_CHARS`], and no character
/// [`crate::fleet_view::first_forbidden_char`] refuses — a control character
/// but a newline or a tab, a text-direction character, or one that shows
/// nothing (Unicode tags, zero-width characters and the like), so what is
/// sent is what the button showed.
fn sendable(text: &str) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= crate::fleet_view::MAX_SENT_TEXT_CHARS
        && crate::fleet_view::first_forbidden_char(text).is_none()
}

/// `fleet-control`: send exactly `text`, and nothing else, to the inbox of
/// the agent whose page it is, bound to that live agent, as the press of control `source_component_id` in the view
/// `view_id` (revision `revision`). The text must be what that control shows:
/// a PromptButton's text filled with `values`, each checked against the
/// input bound to its path, or what the user typed in a TextField
/// ([`crate::fleet_view::ValidatedView::check_control`]). A repeat of `request_id` answers the first press's message id and sends nothing
/// again.
pub async fn control(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    request: FleetControlRequest,
) -> Result<FleetControlResult, String> {
    let rid = request.request_id.as_str();
    if !valid_request_id(rid) {
        return Err(format!(
            "request_id must be 1 to {MAX_REQUEST_ID_BYTES} letters, digits, '-', '_', '.' or ':'; nothing was sent"
        ));
    }
    let store = registry.fleet_views();
    // One deadline from arrival for the wait and the read: a press queued
    // behind other operations past it is refused and never sent later, after
    // the desktop stopped waiting for its answer (round 11 of the 2026-11-28
    // review).
    let deadline = turn_deadline();
    let _turn = store
        .take_turn(deadline)
        .await
        .map_err(DeckReadStalled::refusal)?;
    let key = ControlKey {
        pane_id: request.dispatcher_pane_id.clone(),
        agent_id: None,
        revision: request.revision,
        view_id: request.view_id.clone(),
        source_component_id: request.source_component_id.clone(),
        text: request.text.clone(),
        values: request.values.clone(),
        decision: request.decision.clone(),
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
    let agent_id = validate_control(registry, state, deadline, &request, false)
        .await
        .map_err(|(_, why)| why)?;
    let pane_id = request.dispatcher_pane_id.as_str();
    let message_id = crate::deck_message::post_message(
        registry,
        pane_id,
        &agent_id,
        CONTROL_POST_REASON,
        format!("brief control: {}", request.source_component_id),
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
            decision: request.decision.clone(),
            last: ("queued".to_string(), None),
            typed: crate::typed_delivery::TypedLedger::default(),
        });
        while slot.deliveries.len() > MAX_DELIVERIES {
            slot.deliveries.pop_front();
        }
        inner.remember_control(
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

/// Issue #2620: the checks a control press passes before anything is sent,
/// shared by `fleet-control` and the typed press: its text, the view it
/// names, the pane's live agent, and the control and values against that
/// view. That agent's id, or the typed refusal code and the sentence
/// `fleet-control` answers. The caller holds the store's turn.
/// With `typed`, also what only a typed press refuses
/// ([`crate::fleet_view::ValidatedView::typed_control_refusal`]).
pub(crate) async fn validate_control(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    deadline: tokio::time::Instant,
    request: &FleetControlRequest,
    typed: bool,
) -> Result<String, (&'static str, String)> {
    use crate::typed_delivery::{
        CODE_AGENT_GONE, CODE_CONTROL_INVALID, CODE_REQUEST_INVALID, CODE_STALE_VIEW,
        CODE_TEXT_INVALID,
    };
    let store = registry.fleet_views();
    if let Some(why) = decision_refusal(request.decision.as_deref()) {
        return Err((CODE_REQUEST_INVALID, why));
    }
    if !sendable(&request.text) {
        let why = crate::fleet_view::first_forbidden_char(&request.text)
            .map(|c| format!(" (it has U+{:04X})", c as u32))
            .unwrap_or_default();
        return Err((
            CODE_TEXT_INVALID,
            format!(
                "a control's text must be 1 to {} characters with no control characters but newlines and tabs, and no text-direction or invisible characters{why}; nothing was sent",
                crate::fleet_view::MAX_SENT_TEXT_CHARS
            ),
        ));
    }
    let Some(view_id) = request.view_id.as_deref().filter(|v| !v.is_empty()) else {
        return Err((
            CODE_REQUEST_INVALID,
            "a control must name the view it was pressed in (view_id); nothing was sent"
                .to_string(),
        ));
    };
    let deck = bounded_gather(deadline, gather(registry, state))
        .await
        .map_err(|stalled| (CODE_DECK_BUSY, stalled.refusal()))?;
    let pane_id = request.dispatcher_pane_id.as_str();
    let Some(agent) = deck.agent_in(pane_id) else {
        return Err((
            CODE_AGENT_GONE,
            format!("no agent runs in pane {pane_id} now; nothing was sent"),
        ));
    };
    let agent_id = agent.agent_id.clone();
    // Read what the check needs, then check outside the store's lock.
    let (stored_view_id, stored_revision, view) = {
        let inner = store.lock();
        let Some(stored) = inner
            .slots
            .get(pane_id)
            .filter(|s| s.agent_id == agent_id)
            .and_then(|s| s.view.as_ref())
        else {
            return Err((
                CODE_STALE_VIEW,
                format!("the agent in pane {pane_id} has no page; nothing was sent"),
            ));
        };
        (
            stored.view_id.clone(),
            stored.revision,
            Arc::clone(&stored.view),
        )
    };
    if stored_view_id != view_id || stored_revision != request.revision {
        return Err((
            CODE_STALE_VIEW,
            format!(
                "the view this control was pressed in (revision {}) is no longer shown: the agent in pane {pane_id} composed another view or was restarted (it is at revision {stored_revision}); nothing was sent",
                request.revision
            ),
        ));
    }
    view.check_control(&request.source_component_id, &request.text, &request.values)
        .map_err(|why| (CODE_CONTROL_INVALID, format!("{why}; nothing was sent")))?;
    if typed
        && let Some(why) = view.typed_control_refusal(&request.source_component_id, &request.text)
    {
        return Err((CODE_TEXT_INVALID, format!("{why}; nothing was sent")));
    }
    Ok(agent_id)
}

/// Issue #2620: the checks a message passes before anything is sent, shared
/// by `send-fleet-view-message` and the typed press: its text, the pane's
/// live dispatcher, and that it is still the one the message was written
/// for. The dispatcher's agent id, or the typed refusal code and the
/// sentence the inbox verb answers. The caller holds the store's turn.
pub(crate) async fn validate_message(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    deadline: tokio::time::Instant,
    request: &FleetMessageRequest,
) -> Result<String, (&'static str, String)> {
    use crate::typed_delivery::{CODE_NOT_DISPATCHER, CODE_REPLACED, CODE_TEXT_INVALID};
    if let Some(refusal) = message_refusal(&request.text) {
        return Err((CODE_TEXT_INVALID, refusal));
    }
    let deck = bounded_gather(deadline, gather(registry, state))
        .await
        .map_err(|stalled| (CODE_DECK_BUSY, stalled.refusal()))?;
    let pane_id = request.dispatcher_pane_id.as_str();
    let Some(dispatcher) = deck.dispatcher(pane_id) else {
        return Err((CODE_NOT_DISPATCHER, not_a_dispatcher(pane_id)));
    };
    if dispatcher.agent_id != request.expected_agent_id {
        return Err((CODE_REPLACED, replaced_dispatcher(pane_id)));
    }
    Ok(dispatcher.agent_id.clone())
}

/// Issue #2620: the store's turn, for a typed press that checks and records
/// as `fleet-control` does; [`CODE_DECK_BUSY`] and why when it did not come
/// within [`TURN_DEADLINE`].
pub(crate) async fn typed_turn(
    store: &FleetViewStore,
) -> Result<(tokio::sync::MutexGuard<'_, ()>, tokio::time::Instant), (&'static str, String)> {
    let deadline = turn_deadline();
    let turn = store
        .take_turn(deadline)
        .await
        .map_err(|stalled| (CODE_DECK_BUSY, stalled.refusal()))?;
    Ok((turn, deadline))
}

/// Issue #2620: record a press in the dispatcher's delivery ledger, as
/// `fleet-control` and `send-fleet-view-message` record theirs, with the
/// route it took; `message_id` is the typed delivery's id on the typed
/// route and the inbox message's otherwise. `revision` `None` is a message's
/// (the revision shown now).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_typed(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    request_id: &str,
    source_component_id: &str,
    text: &str,
    revision: Option<u64>,
    decision: Option<&str>,
    message_id: &str,
    typed: crate::typed_delivery::TypedLedger,
) {
    {
        let store = registry.fleet_views();
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, agent_id);
        let revision = revision.unwrap_or(slot.revision);
        let last_state = typed
            .typed_state
            .map_or("queued", crate::typed_delivery::legacy_state);
        // An inbox-route press is already in the ledger, recorded by the
        // inbox verb: only its route is added.
        if let Some(existing) = slot
            .deliveries
            .iter_mut()
            .find(|d| d.message_id == message_id)
        {
            existing.typed = typed;
        } else {
            slot.deliveries.push_back(Delivery {
                request_id: request_id.to_string(),
                source_component_id: source_component_id.to_string(),
                text: text.to_string(),
                sent_at: Utc::now(),
                message_id: message_id.to_string(),
                revision,
                decision: decision.map(str::to_string),
                last: (last_state.to_string(), None),
                typed,
            });
            while slot.deliveries.len() > MAX_DELIVERIES {
                slot.deliveries.pop_front();
            }
        }
    }
    ring(registry, pane_id, Some(agent_id), CHANGE_STATE);
}

/// Issue #2736: typed press `delivery_id` to `agent_id` in `pane_id` was
/// posted to the agent's inbox as `inbox_id` instead: its record in the
/// dispatcher's ledger follows the inbox message from now on, with `typed`
/// ([`crate::typed_delivery::TypedLedger::inbox`]) saying why. Whether a
/// record moved.
///
/// Second review, reviewer B1: only the slot `agent_id` itself holds is
/// looked in. A pane the store holds no slot for gets none, and a slot a
/// newer generation holds in the pane is left as it is.
pub(crate) fn move_typed_to_inbox(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    delivery_id: &str,
    inbox_id: &str,
    typed: crate::typed_delivery::TypedLedger,
) -> bool {
    let moved = {
        let store = registry.fleet_views();
        let mut inner = store.lock();
        match inner
            .slots
            .get_mut(pane_id)
            .filter(|slot| slot.agent_id == agent_id)
            .and_then(|slot| {
                slot.deliveries
                    .iter_mut()
                    .find(|d| d.message_id == delivery_id)
            }) {
            Some(record) => {
                record.message_id = inbox_id.to_string();
                record.typed = typed;
                record.last = ("queued".to_string(), None);
                true
            }
            None => false,
        }
    };
    if moved {
        ring(registry, pane_id, Some(agent_id), CHANGE_STATE);
    }
    moved
}

/// Issue #2736 (second review, auditor B2): why [`with_view_current`] did
/// not run its step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewCheck {
    /// The dispatcher stored another view since the press was made in
    /// `view_id`, or holds none now.
    Replaced,
    /// The store's turn did not come within [`TURN_DEADLINE`]; nothing ran.
    Busy,
}

/// Issue #2736 (second review, auditor B2): run `step` only while `view_id`
/// is still the view `agent_id` last stored in `pane_id`, in the store's
/// turn, the one a publication ([`store`]) takes too, so no view is stored
/// between the comparison and the end of `step`. With no `view_id` (a
/// message: not bound to a view) `step` runs at once.
pub(crate) async fn with_view_current<R>(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
    view_id: Option<&str>,
    step: impl FnOnce() -> R,
) -> Result<R, ViewCheck> {
    let Some(view_id) = view_id else {
        return Ok(step());
    };
    let store = registry.fleet_views();
    let (_turn, _) = typed_turn(store).await.map_err(|_| ViewCheck::Busy)?;
    if current_view_id(registry, pane_id, agent_id).as_deref() != Some(view_id) {
        return Err(ViewCheck::Replaced);
    }
    Ok(step())
}

/// Store the dispatcher fixture's view as `agent_id`'s in `pane_id`, as a
/// publication would, for a test: the new view's id.
#[cfg(test)]
pub(crate) fn publish_for_test(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
) -> String {
    let deck = Deck {
        agents: vec![LiveAgent {
            pane_id: pane_id.into(),
            agent_id: agent_id.into(),
            name: "dispatcher".into(),
            status: "idle".into(),
            cwd: None,
            dispatcher: true,
            orchestration_id: None,
        }],
        units: Vec::new(),
    };
    let view = crate::fleet_view::validate_view(include_bytes!(
        "../tests/fixtures/fleet_view/dispatcher_view.json"
    ))
    .unwrap();
    let mut inner = registry.fleet_views().lock();
    inner.publish(&deck, pane_id, agent_id, view).unwrap();
    inner.slots[pane_id].view.as_ref().unwrap().view_id.clone()
}

/// Issue #2620: the id of the view `agent_id` last stored in `pane_id`, the
/// one a control press must still have been made in when it is typed.
pub(crate) fn current_view_id(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
) -> Option<String> {
    registry
        .fleet_views()
        .lock()
        .slots
        .get(pane_id)
        .filter(|s| s.agent_id == agent_id)
        .and_then(|s| s.view.as_ref())
        .map(|v| v.view_id.clone())
}

/// Issue #2620 (review R8): [`current_view_id`] without waiting: `None` when
/// the store is locked at this instant, else the id. For the typed-press
/// admission check, which runs on the PTY writer thread and on runtime
/// workers and must not block on the store.
pub(crate) fn try_current_view_id(
    registry: &Arc<AgentPtyRegistry>,
    pane_id: &str,
    agent_id: &str,
) -> Option<Option<String>> {
    let inner = registry.fleet_views().try_lock()?;
    Some(
        inner
            .slots
            .get(pane_id)
            .filter(|s| s.agent_id == agent_id)
            .and_then(|s| s.view.as_ref())
            .map(|v| v.view_id.clone()),
    )
}

/// Issue #2620: ring a dispatcher row's doorbell because a typed press
/// changed state.
pub(crate) fn ring_state(registry: &Arc<AgentPtyRegistry>, pane_id: &str, agent_id: &str) {
    ring(registry, pane_id, Some(agent_id), CHANGE_STATE);
}

/// Whether `request_id` is one a control or a message may name: 1 to
/// [`MAX_REQUEST_ID_BYTES`] letters, digits, `-`, `_`, `.` or `:`.
fn valid_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= MAX_REQUEST_ID_BYTES
        && request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Issue #2616: why `text` may not be sent as a message from Fleet, or
/// `None` when it may: the rule [`sendable`] applies to a control's text,
/// with blank text named as such.
fn message_refusal(text: &str) -> Option<String> {
    if text.trim().is_empty() {
        return Some("the message is empty; nothing was sent".to_string());
    }
    if sendable(text) {
        return None;
    }
    let why = crate::fleet_view::first_forbidden_char(text)
        .map(|c| format!(" (it has U+{:04X})", c as u32))
        .unwrap_or_default();
    Some(format!(
        "a message must be 1 to {} characters with no control characters but newlines and tabs, and no text-direction or invisible characters{why}; nothing was sent",
        crate::fleet_view::MAX_SENT_TEXT_CHARS
    ))
}

/// Issue #2616: `send-fleet-view-message`: send the text an attach client
/// says the user wrote in the "Message the dispatcher" field under the fleet
/// view of the dispatcher in
/// `request.dispatcher_pane_id` to that dispatcher's inbox only, bound to its
/// live agent, as [`MESSAGE_MARKER`] followed by the text exactly as typed.
/// Only a desktop from before PRD #3014 sends it: the Brief tab has no such
/// field. It is tracked in the dispatcher's delivery ledger under [`MESSAGE_SOURCE_ID`] with the user's text alone, as a
/// control press is, and a repeat of `request_id` answers the first send's
/// message id and sends nothing again. The dispatcher need not have a view
/// yet, and the catalog version it is asked for is left as it was.
///
/// **Provenance (audit of issue #2616, finding S2).** The daemon cannot tell
/// who wrote the text: "from the user" is the requesting client's assertion
/// over the attach socket, whose boundary is the OS user
/// (`docs/develop/hook-provenance.md`, `docs/develop/execution-authority.md`),
/// so any process of that uid that reaches the socket gets the same trusted
/// envelope. It is not proof of a gesture in the desktop's field. A future
/// attach client trusted less than the user must be refused this request.
pub async fn message(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    request: FleetMessageRequest,
) -> Result<FleetControlResult, String> {
    let rid = request.request_id.as_str();
    if !valid_request_id(rid) {
        return Err(format!(
            "request_id must be 1 to {MAX_REQUEST_ID_BYTES} letters, digits, '-', '_', '.' or ':'; nothing was sent"
        ));
    }
    let store = registry.fleet_views();
    let deadline = turn_deadline();
    let _turn = store
        .take_turn(deadline)
        .await
        .map_err(DeckReadStalled::refusal)?;
    // A message shares the controls' request-id memory; its key names the
    // reserved source id, which no control's can.
    let key = ControlKey {
        pane_id: request.dispatcher_pane_id.clone(),
        agent_id: Some(request.expected_agent_id.clone()),
        revision: 0,
        view_id: None,
        source_component_id: MESSAGE_SOURCE_ID.to_string(),
        text: request.text.clone(),
        values: BTreeMap::new(),
        decision: None,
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
                    "this request id was already used for a different control or message; nothing was sent"
                        .to_string(),
                )
            };
        }
    }
    let agent_id = validate_message(registry, state, deadline, &request)
        .await
        .map_err(|(_, why)| why)?;
    let pane_id = request.dispatcher_pane_id.as_str();
    let message_id = crate::deck_message::post_message(
        registry,
        pane_id,
        &agent_id,
        MESSAGE_POST_REASON,
        "fleet view message".to_string(),
        format!("{MESSAGE_MARKER}{}", request.text),
    )?;
    {
        let mut inner = store.lock();
        let slot = inner.slot(pane_id, &agent_id);
        let revision = slot.revision;
        slot.deliveries.push_back(Delivery {
            request_id: request.request_id.clone(),
            source_component_id: MESSAGE_SOURCE_ID.to_string(),
            text: request.text.clone(),
            sent_at: Utc::now(),
            message_id: message_id.clone(),
            revision,
            decision: None,
            last: ("queued".to_string(), None),
            typed: crate::typed_delivery::TypedLedger::default(),
        });
        while slot.deliveries.len() > MAX_DELIVERIES {
            slot.deliveries.pop_front();
        }
        inner.remember_control(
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

/// The refusal code of a send or a read whose agent stopped running in its
/// pane, or was replaced there, before the deck got to it.
pub use crate::typed_delivery::CODE_AGENT_GONE;

/// The refusal code of a view the validator refused.
pub const CODE_VIEW_INVALID: &str = "view_invalid";

/// `brief send --file`, admitted by the hook socket for `agent_id` in
/// `pane_id`, whatever its role: validate the view and keep it as that
/// agent's latest. Sends nothing
/// to any agent; answers the stored revision, or every refusal.
///
/// The view is validated before the turn; whether `agent_id` is still the
/// pane's live agent is read inside it, after any listing or
/// publication ahead of it, so a publication by a generation replaced while
/// it waited is refused rather than stored over its successor's slot.
///
/// Issue #2616: it is validated against the agent's catalog version
/// ([`Slot::catalog_version`]), read before the turn and read again inside
/// it; when a request changed it in between, the view is validated again
/// against the version read inside the turn.
pub async fn store(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    view: &str,
) -> crate::event::FleetViewSendReply {
    let store = registry.fleet_views();
    let version_now = |inner: &Inner| {
        inner
            .slots
            .get(pane_id)
            .filter(|s| s.agent_id == agent_id)
            .map_or(crate::fleet_view::CATALOG_VERSION_FIRST, |s| {
                s.catalog_version
            })
    };
    let before = version_now(&store.lock());
    let validated = crate::fleet_view::validate_view_at(view.as_bytes(), before);
    let outcome = store
        .turn(
            gather_with_deliveries(registry, state, None),
            |(deck, states), inner| {
                let now = version_now(inner);
                let validated = if now == before {
                    validated
                } else {
                    crate::fleet_view::validate_view_at(view.as_bytes(), now)
                };
                if deck.live(pane_id, agent_id).is_none() {
                    return Err(agent_gone_reply());
                }
                let validated = validated.map_err(|refusals| {
                    crate::event::FleetViewSendReply::refused(
                        CODE_VIEW_INVALID,
                        "the Brief was not accepted; fix every reason and send it again",
                        refusals.iter().map(ToString::to_string).collect(),
                    )
                })?;
                let revision = inner
                    .publish(&deck, pane_id, agent_id, validated)
                    .ok_or_else(agent_gone_reply)?;
                rows(registry, &deck, inner, &states);
                Ok(revision)
            },
        )
        .await
        .unwrap_or_else(|stalled| {
            Err(crate::event::FleetViewSendReply::refused(
                CODE_DECK_BUSY,
                &stalled.to_string(),
                Vec::new(),
            ))
        });
    match outcome {
        Ok(revision) => {
            ring(registry, pane_id, Some(agent_id), CHANGE_VIEW);
            crate::event::FleetViewSendReply {
                accepted: true,
                revision: Some(revision),
                ..Default::default()
            }
        }
        Err(reply) => reply,
    }
}

/// PRD #2737: the refusal code of a section update the deck could not apply.
pub const CODE_SECTIONS_INVALID: &str = "sections_invalid";

/// PRD #2737: the refusal code of a section update, or a read, with no page
/// or view stored for the agent.
pub const CODE_NO_VIEW: &str = "no_view";

/// PRD #3014: the refusal code of a reply (`send --reply`), which the deck no
/// longer keeps. The hook kind still parses, so that the command line of an
/// earlier release, or an agent whose instructions name it, is told so
/// instead of failing to be understood.
pub const CODE_REPLY_REMOVED: &str = "reply_removed";

/// What a sender of a reply is told, here and by this build's own CLI.
pub const REPLY_REMOVED_MESSAGE: &str = "replies beside the page were removed, and nothing was sent; answer the user in your conversation";

fn agent_gone_reply() -> crate::event::FleetViewSendReply {
    crate::event::FleetViewSendReply::refused(
        CODE_AGENT_GONE,
        "this pane now runs another agent, or none, so nothing was stored",
        Vec::new(),
    )
}

fn busy_reply(stalled: DeckReadStalled) -> crate::event::FleetViewSendReply {
    crate::event::FleetViewSendReply::refused(CODE_DECK_BUSY, &stalled.to_string(), Vec::new())
}

/// PRD #2737: a `fleet_view_send` from `agent_id`, whom the hook socket
/// attested in `request.pane_id`, by its kind: a whole view ([`store`]),
/// sections ([`store_sections`]) or a read of the held view ([`get`]). A
/// reply is refused ([`CODE_REPLY_REMOVED`]): nothing is stored and no
/// doorbell rings.
pub async fn handle_send(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    request: &crate::event::FleetViewSendRequest,
    agent_id: &str,
) -> crate::event::FleetViewSendReply {
    use crate::event::FleetViewSendKind;
    let pane_id = request.pane_id.as_str();
    match request.kind {
        FleetViewSendKind::View => {
            store(registry, state, pane_id, agent_id, &request.fleet_view).await
        }
        FleetViewSendKind::Sections => {
            store_sections(registry, state, pane_id, agent_id, &request.fleet_view).await
        }
        FleetViewSendKind::Reply => crate::event::FleetViewSendReply::refused(
            CODE_REPLY_REMOVED,
            REPLY_REMOVED_MESSAGE,
            Vec::new(),
        ),
        FleetViewSendKind::Get => get(registry, state, pane_id, agent_id).await,
    }
}

/// PRD #2737: `messages` with each of `sections` replacing the element of
/// its page that has its `id`, as a string splice; every reason it
/// cannot, otherwise. Each page is scanned once ([`IdIndex`]), every id is
/// checked before anything is spliced, and an id must name exactly one
/// element across the view's pages, before the update and after it, as must
/// every id inside a new section (review finding 7). Two sections, one
/// inside the other, are refused.
///
/// [`IdIndex`]: crate::fleet_page_html::IdIndex
fn merge_sections(
    messages: &Value,
    sections: &[crate::fleet_page_html::Section],
) -> Result<Value, Vec<String>> {
    use crate::fleet_page_html::{IdIndex, SpliceRefusal, locate, splice_all};
    let mut pages: Vec<(String, &str)> = Vec::new();
    for (i, message) in messages.as_array().into_iter().flatten().enumerate() {
        let components = message
            .pointer("/updateComponents/components")
            .and_then(Value::as_array);
        for (j, component) in components.into_iter().flatten().enumerate() {
            if !is_page_component(component) {
                continue;
            }
            if let Some(html) = component.get("html").and_then(Value::as_str) {
                pages.push((format!("/{i}/updateComponents/components/{j}/html"), html));
            }
        }
    }
    let total =
        |indexes: &[IdIndex], id: &str| indexes.iter().map(|ix| ix.count(id)).sum::<usize>();
    let indexes: Vec<IdIndex> = pages.iter().map(|(_, html)| IdIndex::of(html)).collect();
    let mut problems = Vec::new();
    let mut edits: Vec<Vec<((usize, usize), &crate::fleet_page_html::Section)>> =
        pages.iter().map(|_| Vec::new()).collect();
    for section in sections {
        let id = &section.id;
        match locate(&indexes, id) {
            Ok((page, span)) => edits[page].push((span, section)),
            Err(SpliceRefusal::Missing) => problems.push(format!(
                "section `{id}` is not in the page the deck holds: run `brief get` to read the page's ids, or send the whole view with `brief send --file` to add it"
            )),
            Err(SpliceRefusal::Ambiguous(more)) => problems.push(format!(
                "section `{id}` names {more} elements of the page; an id names one element"
            )),
            Err(SpliceRefusal::Unclosed) => problems.push(format!(
                "the page's element `{id}` has no end tag, so it cannot be replaced: send the whole view with `brief send --file`"
            )),
        }
    }
    for page_edits in &mut edits {
        page_edits.sort_by_key(|((start, _), _)| *start);
        for pair in page_edits.windows(2) {
            let (((_, outer_end), outer), ((inner_start, _), inner)) = (&pair[0], &pair[1]);
            if inner_start < outer_end {
                problems.push(format!(
                    "section `{}` is inside section `{}`; send `{}` alone, with `{}` in it",
                    inner.id, outer.id, outer.id, inner.id
                ));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    let mut merged = messages.clone();
    let mut after: Vec<IdIndex> = Vec::with_capacity(pages.len());
    for (((pointer, html), index), page_edits) in pages.iter().zip(indexes).zip(&edits) {
        if page_edits.is_empty() {
            after.push(index);
            continue;
        }
        let html = splice_all(
            html,
            page_edits
                .iter()
                .map(|(span, section)| (*span, section.html.as_str()))
                .collect(),
        );
        after.push(IdIndex::of(&html));
        if let Some(slot) = merged.pointer_mut(pointer) {
            *slot = Value::String(html);
        }
    }
    // A set, so a section full of ids is checked in linear time (review of
    // PR #2918).
    let mut checked: std::collections::HashSet<String> = std::collections::HashSet::new();
    for section in sections {
        let inside = IdIndex::of(&section.html);
        for id in std::iter::once(&section.id).chain(inside.ids()) {
            if checked.contains(id.as_str()) {
                continue;
            }
            checked.insert(id.clone());
            let count = total(&after, id);
            if count != 1 {
                problems.push(format!(
                    "after this update the id `{id}` would name {count} elements of the page; an id names one element, so give it another id or replace the element that has it"
                ));
            }
        }
    }
    if problems.is_empty() {
        Ok(merged)
    } else {
        Err(problems)
    }
}

/// How often a section update is merged again because the page it was
/// merged against changed before it could be kept.
const SECTION_ATTEMPTS: usize = 3;

/// PRD #2737: `brief send --sections`: replace each section of `fragment`
/// in the page the deck holds for `agent_id` in `pane_id`, validate
/// the merged view against the dispatcher's catalog version, and keep it as
/// a new revision, exactly as [`store`] keeps a whole view. Refused, with
/// nothing changed, when the deck holds no page for it, when an id is not
/// in the page (the reason names it), or when the merged view fails the
/// validator.
///
/// The merge and the validation run outside the store's lock, against the
/// view read before the turn, as [`store`] validates outside it (audit
/// finding 1); inside the turn the update is kept only when that view is
/// still the one held, at the same catalog version, and is merged again
/// otherwise, at most [`SECTION_ATTEMPTS`] times.
pub async fn store_sections(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
    fragment: &str,
) -> crate::event::FleetViewSendReply {
    use crate::event::FleetViewSendReply;
    if fragment.len() > crate::fleet_view::MAX_HTML_BYTES {
        return FleetViewSendReply::refused(
            CODE_SECTIONS_INVALID,
            &format!(
                "the sections are {} KiB; at most {} KiB is accepted",
                fragment.len().div_ceil(1024),
                crate::fleet_view::MAX_HTML_BYTES / 1024
            ),
            Vec::new(),
        );
    }
    let invalid = |reasons: Vec<String>| {
        FleetViewSendReply::refused(
            CODE_SECTIONS_INVALID,
            "the section update was not accepted; fix every reason and send it again",
            reasons,
        )
    };
    enum Kept {
        Revision(u64),
        Refused(FleetViewSendReply),
        Moved,
    }
    // The page this dispatcher's update is merged against: its revision,
    // its catalog version and the view, when the deck holds a page for it.
    let held_page = |inner: &Inner| {
        let slot = inner
            .slots
            .get(pane_id)
            .filter(|s| s.agent_id == agent_id)?;
        let stored = slot
            .view
            .as_ref()
            .filter(|v| !v.view.html_pages.is_empty())?;
        Some((
            stored.revision,
            slot.catalog_version,
            Arc::clone(&stored.view),
        ))
    };
    let store = registry.fleet_views();
    // With no page to update, what the file holds doesn't matter: the answer
    // below names the command that works, not the file's faults.
    let sections = match crate::fleet_page_html::sections(fragment) {
        Err(reasons) if held_page(&store.lock()).is_some() => return invalid(reasons),
        sections => sections,
    };
    for _ in 0..SECTION_ATTEMPTS {
        let held = held_page(&store.lock());
        let based_on = held
            .as_ref()
            .map(|(revision, version, _)| (*revision, *version));
        let prepared = held.map(|(_, version, view)| {
            // A page published since the check above.
            let sections = sections.as_ref().map_err(|r| invalid(r.clone()))?;
            let merged = merge_sections(&view.messages, sections).map_err(|reasons| {
                FleetViewSendReply::refused(
                    CODE_SECTIONS_INVALID,
                    "the section update was not accepted; nothing was changed",
                    reasons,
                )
            })?;
            let text = serde_json::to_string(&merged).unwrap_or_default();
            crate::fleet_view::validate_view_at(text.as_bytes(), version).map_err(|refusals| {
                FleetViewSendReply::refused(
                    CODE_VIEW_INVALID,
                    "the page with these sections was not accepted; nothing was changed",
                    refusals.iter().map(ToString::to_string).collect(),
                )
            })
        });
        #[cfg(test)]
        if prepared.is_some() {
            store
                .merges
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let kept = store
            .turn(
                gather_with_deliveries(registry, state, None),
                |(deck, states), inner| {
                    if deck.live(pane_id, agent_id).is_none() {
                        return Kept::Refused(agent_gone_reply());
                    }
                    let now = held_page(inner).map(|(revision, version, _)| (revision, version));
                    if now != based_on {
                        return Kept::Moved;
                    }
                    let validated = match prepared {
                        None => {
                            return Kept::Refused(FleetViewSendReply::refused(
                                CODE_NO_VIEW,
                                "the deck holds no page of yours to update; send the whole view with `brief send --file` first",
                                Vec::new(),
                            ));
                        }
                        Some(Err(reply)) => return Kept::Refused(reply),
                        Some(Ok(validated)) => validated,
                    };
                    match inner.publish(&deck, pane_id, agent_id, validated) {
                        Some(revision) => {
                            rows(registry, &deck, inner, &states);
                            Kept::Revision(revision)
                        }
                        None => Kept::Refused(agent_gone_reply()),
                    }
                },
            )
            .await
            .unwrap_or_else(|stalled| Kept::Refused(busy_reply(stalled)));
        match kept {
            Kept::Revision(revision) => {
                ring(registry, pane_id, Some(agent_id), CHANGE_VIEW);
                return FleetViewSendReply {
                    accepted: true,
                    revision: Some(revision),
                    ..Default::default()
                };
            }
            Kept::Refused(reply) => return reply,
            Kept::Moved => {}
        }
    }
    FleetViewSendReply::refused(
        CODE_DECK_BUSY,
        "the page changed while these sections were applied; read it again with `brief get` and send the sections again",
        Vec::new(),
    )
}

/// PRD #2737: `brief get`: the view the deck holds for `agent_id` in
/// `pane_id`, the agent the hook socket attested, and no other's.
/// Refused [`CODE_NO_VIEW`] while it holds none. Sends nothing.
pub async fn get(
    registry: &Arc<AgentPtyRegistry>,
    state: &crate::state::SharedState,
    pane_id: &str,
    agent_id: &str,
) -> crate::event::FleetViewSendReply {
    use crate::event::FleetViewSendReply;
    let store = registry.fleet_views();
    let outcome = store
        .turn(gather(registry, state), |deck, inner| {
            if deck.live(pane_id, agent_id).is_none() {
                return Err(agent_gone_reply());
            }
            inner
                .slots
                .get(pane_id)
                .filter(|s| s.agent_id == agent_id)
                .and_then(|s| s.view.as_ref())
                .map(StoredView::snapshot)
                .ok_or_else(|| {
                    FleetViewSendReply::refused(
                        CODE_NO_VIEW,
                        "the deck holds no page of yours yet; send one with `brief send --file`",
                        Vec::new(),
                    )
                })
        })
        .await
        .unwrap_or_else(|stalled| Err(busy_reply(stalled)));
    match outcome {
        Ok(snapshot) => FleetViewSendReply {
            accepted: true,
            revision: Some(snapshot.revision),
            view: Some(Box::new(snapshot)),
            ..Default::default()
        },
        Err(reply) => reply,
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
        for version in [1, 2, 3] {
            let text = request_text(version, None);
            assert!(text.len() < 1024, "{text}");
            let bin = crate::platform::paths::binary_name();
            assert!(
                text.contains(&format!("{bin} brief catalog --catalog-version {version}")),
                "{text}"
            );
            assert!(text.contains(&format!("{bin} brief send --file")), "{text}");
            // PRD #3014: said to whichever agent is asked, with no word of
            // the retired reply, message field or Fleet view.
            assert!(text.contains(ASK_IN_CONVERSATION), "{text}");
            for gone in ["fleet", "Fleet", "dispatcher", "--reply"] {
                assert!(!text.contains(gone), "{gone:?} in {text}");
            }
            // The catalog is not carried.
            for c in crate::fleet_view::COMPONENTS {
                if c.name.len() > 4 {
                    assert!(!text.contains(c.name), "{text} names {}", c.name);
                }
            }
        }
        let sentences = |t: &str| t.matches(". ").count();
        let whole = |version| request_text(version, None);
        assert_eq!(sentences(&whole(2)), 4, "{}", whole(2));
        // PRD #2737: version 3 adds the one sentence making a page the default.
        assert_eq!(sentences(&whole(3)), 5, "{}", whole(3));
        assert!(whole(3).contains("Design the page freely in HTML by default."));
        assert!(!whole(2).contains("HTML"));
    }

    /// Issue #2616: while a request is pending, a request naming a lower
    /// version lowers the slot's version and a higher one leaves it; with
    /// none pending, a request sets it outright; an answer keeps it for an
    /// unprompted send.
    #[test]
    fn a_pending_request_is_lowered_never_raised() {
        let mut slot = Slot::new("7");
        assert_eq!(slot.catalog_version, 1, "no request yet reads as version 1");
        assert_eq!(slot.negotiate(2), 2, "nothing pending: set outright");
        slot.asked = Some(Asked {
            at: Utc::now(),
            when: Instant::now(),
            message_id: "m-1".into(),
        });
        assert_eq!(slot.negotiate(2), 2);
        assert_eq!(slot.negotiate(1), 1, "an older app lowers it");
        assert_eq!(slot.negotiate(2), 1, "a newer app does not raise it");
        // The dispatcher answers: the version stays for an unprompted send,
        // and the next request sets it again.
        slot.asked = None;
        assert_eq!(slot.catalog_version, 1);
        assert_eq!(slot.negotiate(2), 2);
    }

    /// Issue #2616: a blank message is refused as empty, and a message is held
    /// to the control's length and character rules.
    #[test]
    fn message_text_must_be_sendable() {
        for blank in ["", " ", "\n\t "] {
            let why = message_refusal(blank).expect("blank is refused");
            assert!(why.contains("empty"), "{why}");
        }
        assert_eq!(message_refusal("café, $HOME, `main`.\nDo not merge."), None);
        assert_eq!(
            message_refusal(&"a".repeat(crate::fleet_view::MAX_SENT_TEXT_CHARS)),
            None
        );
        assert!(message_refusal(&"a".repeat(crate::fleet_view::MAX_SENT_TEXT_CHARS + 1)).is_some());
        assert!(message_refusal("look\u{202e}here").is_some());
    }

    #[test]
    fn the_timeouts_read_their_overrides() {
        assert_eq!(
            env_secs("DOT_AGENT_DECK_FLEET_VIEW_UNSET_FOR_TEST", DEFAULT_MAX_AGE),
            DEFAULT_MAX_AGE
        );
        assert_eq!(DEFAULT_MAX_AGE, Duration::from_secs(60));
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
            message_id: "m-1".into(),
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

    /// Issue #2953: an open does not repeat a request that can still arrive,
    /// also one an agent's integration has held for over an hour, and does
    /// repeat one that may not or that was taken and never answered.
    #[test]
    fn a_request_dedupes_opens_while_it_can_still_arrive() {
        use crate::inbox::StateName;
        use crate::inbox_display::AttentionKind;
        for (state, attention, arrives) in [
            (StateName::Queued, None, true),
            (StateName::Fetched, None, true),
            (StateName::Fetched, Some(AttentionKind::HeldLong), true),
            (StateName::Fetched, Some(AttentionKind::NotStarted), false),
            (StateName::Fetched, Some(AttentionKind::Uncertain), false),
            (
                StateName::Fetched,
                Some(AttentionKind::OutOfAttempts),
                false,
            ),
            (StateName::Acknowledged, None, false),
            (StateName::Undeliverable, None, false),
        ] {
            assert_eq!(
                can_still_arrive(state, attention),
                arrives,
                "{state} {attention:?}"
            );
        }
    }

    /// Issue #2953: both requests say which version the user is looking at
    /// and how old it is, in one unit, and stay short; with no view there is
    /// nothing to name.
    #[test]
    fn a_request_names_the_version_on_screen_and_its_age() {
        let seen = |secs| {
            Some(Seen {
                revision: 4,
                at: "2026-12-23T09:00:12Z".parse().unwrap(),
                age: Duration::from_secs(secs),
            })
        };
        for (secs, words) in [
            (0, "0 seconds"),
            (59, "59 seconds"),
            (60, "1 minute"),
            (3_599, "59 minutes"),
            (3 * 3_600 + 5, "3 hours"),
            (86_400, "1 day"),
            (3 * 86_400, "3 days"),
        ] {
            for text in [
                request_text(3, seen(secs)),
                catch_up_text("release-train", seen(secs)),
            ] {
                assert!(
                    text.contains(&format!(
                        "sees revision 4, sent 2026-12-23T09:00Z, {words} before this request"
                    )),
                    "{text}"
                );
                assert!(text.len() < 1024, "{text}");
            }
        }
        assert!(!request_text(3, None).contains("revision"));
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
        let key = || control_key("t");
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

    /// PRD #3038: a decision is 1 to 256 characters, counted as characters.
    #[test]
    fn a_press_names_a_decision_the_deck_can_keep() {
        let most = "é".repeat(crate::fleet_view::MAX_BUTTON_NAME_CHARS);
        assert!(decision_refusal(None).is_none());
        assert!(decision_refusal(Some("share")).is_none());
        assert!(decision_refusal(Some(&most)).is_none());
        for refused in [String::new(), format!("{most}é")] {
            let why = decision_refusal(Some(&refused)).expect("refused");
            assert!(why.contains("nothing was sent"), "{why}");
        }
    }

    /// PRD #3038: `decision` on a listed press is additive. One without it is
    /// byte for byte what was listed before, a listing without it reads as
    /// none, and a reader that does not know it ignores it, as this one does
    /// a field it does not know.
    #[test]
    fn a_listed_decision_is_optional_in_both_directions() {
        let old = serde_json::json!({
            "request_id": "r1", "source_component_id": "page", "text": "Keep 14 days",
            "sent_at": "2026-12-28T10:00:00Z", "state": "queued", "message_id": "m1", "revision": 3
        });
        let read: FleetDelivery = serde_json::from_value(old.clone()).expect("an older listing");
        assert_eq!(read.decision, None);
        assert!(
            serde_json::to_value(&read)
                .unwrap()
                .get("decision")
                .is_none()
        );
        let mut newer = old;
        newer["decision"] = "log-retention".into();
        newer["field_from_the_future"] = true.into();
        let read: FleetDelivery = serde_json::from_value(newer).expect("a newer listing");
        assert_eq!(read.decision.as_deref(), Some("log-retention"));
    }

    fn control_key(text: &str) -> ControlKey {
        ControlKey {
            pane_id: "p".into(),
            agent_id: None,
            revision: 1,
            view_id: Some("1-1-00".into()),
            source_component_id: "b".into(),
            text: text.into(),
            values: BTreeMap::new(),
            decision: None,
        }
    }

    /// Review finding of 2026-11-28: with every remembered slot taken, a
    /// retry of the oldest id evicted that very id before looking it up, and
    /// posted its control again.
    #[test]
    fn a_retry_at_capacity_answers_the_first_press() {
        let mut inner = Inner::default();
        let t0 = Instant::now();
        for n in 0..MAX_REMEMBERED_CONTROLS {
            inner.remember_control(
                format!("r-{n}"),
                Remembered {
                    key: control_key(&format!("t{n}")),
                    message_id: format!("m-{n}"),
                    at: t0 + Duration::from_millis(n as u64),
                },
            );
        }
        assert_eq!(inner.controls.len(), MAX_REMEMBERED_CONTROLS);
        // The lookup a retry of the oldest id makes, exactly at capacity.
        inner.forget_old_controls(t0 + Duration::from_secs(2));
        let seen = inner
            .controls
            .get("r-0")
            .expect("the oldest id is still remembered");
        assert!(seen.key == control_key("t0"));
        assert_eq!(seen.message_id, "m-0");
        assert_eq!(inner.controls.len(), MAX_REMEMBERED_CONTROLS);
        // Remembering a known id again evicts nothing.
        inner.remember_control(
            "r-5".into(),
            Remembered {
                key: control_key("t5"),
                message_id: "m-5".into(),
                at: t0 + Duration::from_secs(3),
            },
        );
        assert_eq!(inner.controls.len(), MAX_REMEMBERED_CONTROLS);
        assert!(inner.controls.contains_key("r-0"));
        // Admitting a new id makes room by evicting the oldest one only.
        inner.remember_control(
            "r-new".into(),
            Remembered {
                key: control_key("new"),
                message_id: "m-new".into(),
                at: t0 + Duration::from_secs(4),
            },
        );
        assert_eq!(inner.controls.len(), MAX_REMEMBERED_CONTROLS);
        assert!(!inner.controls.contains_key("r-0"));
        assert!(inner.controls.contains_key("r-1"));
        assert!(inner.controls.contains_key("r-new"));
    }

    /// Round 14 of the 2026-11-28 review: with no retry window, a request id
    /// is reused only by a literal duplicate transmission of one press. The
    /// daemon answers that duplicate with the first press's message id and
    /// sends nothing, even with every remembered slot taken, and refuses the
    /// id for a different control; neither changes what is remembered.
    #[tokio::test]
    async fn a_duplicated_request_id_answers_the_first_message_id() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        {
            let mut inner = registry.fleet_views().lock();
            let t0 = Instant::now();
            for n in 0..MAX_REMEMBERED_CONTROLS {
                inner.remember_control(
                    format!("r-{n}"),
                    Remembered {
                        key: control_key(&format!("t{n}")),
                        message_id: format!("m-{n}"),
                        at: t0 + Duration::from_millis(n as u64),
                    },
                );
            }
        }
        let request = |text: &str| FleetControlRequest {
            dispatcher_pane_id: "p".into(),
            revision: 1,
            view_id: Some("1-1-00".into()),
            source_component_id: "b".into(),
            text: text.into(),
            values: BTreeMap::new(),
            request_id: "r-0".into(),
            decision: None,
        };
        let again = control(&registry, &state, request("t0"))
            .await
            .expect("a duplicate of a remembered press is answered, not refused");
        assert_eq!(again.message_id, "m-0", "the first press's message id");
        let other = control(&registry, &state, request("something else"))
            .await
            .expect_err("the id of another press is refused");
        assert!(
            other.contains("already used for a different control"),
            "{other}"
        );
        let inner = registry.fleet_views().lock();
        assert_eq!(inner.controls.len(), MAX_REMEMBERED_CONTROLS);
        assert_eq!(inner.controls["r-0"].message_id, "m-0");
        assert!(
            inner.slots.values().all(|slot| slot.deliveries.is_empty()),
            "nothing was posted for either"
        );
    }

    #[test]
    fn a_view_id_is_never_reused() {
        // The same agent id and revision (a restarted daemon, or a pane whose
        // new generation got the same id) still mint different ids.
        let a = new_view_id("1", 1);
        let b = new_view_id("1", 1);
        assert_ne!(a, b);
        assert!(a.starts_with("1-1-"), "{a}");
        // A new generation in the pane starts at revision 1 with a new id.
        let deck_a = Deck {
            agents: vec![dispatcher_agent("p", "A")],
            units: Vec::new(),
        };
        let deck_b = Deck {
            agents: vec![dispatcher_agent("p", "B")],
            units: Vec::new(),
        };
        let mut inner = Inner::default();
        assert_eq!(
            inner.publish(&deck_a, "p", "A", view(DISPATCHER_VIEW)),
            Some(1)
        );
        let first = inner.slots["p"].view.as_ref().unwrap().view_id.clone();
        assert_eq!(
            inner.publish(&deck_b, "p", "B", view(DISPATCHER_VIEW)),
            Some(1)
        );
        let second = inner.slots["p"].view.as_ref().unwrap().view_id.clone();
        assert_ne!(first, second);
        // A generation the deck no longer shows publishes nothing.
        assert_eq!(
            inner.publish(&deck_b, "p", "A", view(DISPATCHER_VIEW)),
            None
        );
        assert_eq!(inner.slots["p"].agent_id, "B");
    }

    fn dispatcher_agent(pane: &str, agent_id: &str) -> LiveAgent {
        LiveAgent {
            agent_id: agent_id.into(),
            ..agent(pane, "dispatcher", "thinking", true)
        }
    }

    fn empty_deck() -> Deck {
        Deck {
            agents: Vec::new(),
            units: Vec::new(),
        }
    }

    /// Review finding of 2026-11-28: a listing that read the deck before a
    /// dispatcher's first publication pruned the view that publication had
    /// just stored. A listing's turn now covers its read, so the publication
    /// waits for it and lands after its prune.
    #[tokio::test]
    async fn a_listing_straddling_a_first_publication_keeps_the_view() {
        let store = Arc::new(FleetViewStore::default());
        let (gathering, gathered) = tokio::sync::oneshot::channel::<()>();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        // The listing reads the deck while the dispatcher does not exist yet.
        let listing = tokio::spawn({
            let store = Arc::clone(&store);
            async move {
                store
                    .turn(
                        async move {
                            let _ = gathering.send(());
                            let _ = released.await;
                            empty_deck()
                        },
                        |deck, inner| inner.prune(&deck),
                    )
                    .await
                    .expect("the read finished in time")
            }
        });
        gathered.await.unwrap();
        // The dispatcher starts and publishes while the listing is gathering.
        let publishing = tokio::spawn({
            let store = Arc::clone(&store);
            async move {
                let deck = Deck {
                    agents: vec![dispatcher_agent("p", "D")],
                    units: Vec::new(),
                };
                store
                    .turn(async move { deck }, |deck, inner| {
                        inner.publish(&deck, "p", "D", view(DISPATCHER_VIEW))
                    })
                    .await
                    .expect("the read finished in time")
            }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !publishing.is_finished(),
            "the publication waits for the listing's turn"
        );
        release.send(()).unwrap();
        listing.await.unwrap();
        assert_eq!(publishing.await.unwrap(), Some(1));
        let inner = store.lock();
        let slot = inner.slots.get("p").expect("the published slot survives");
        assert_eq!(slot.agent_id, "D");
        assert!(slot.view.is_some(), "the published view survives");
    }

    /// Review finding of 2026-11-28: a publication that read the deck, then
    /// waited for its turn while its dispatcher was replaced, stored over the
    /// successor's slot. It now reads the deck inside its turn and is refused.
    #[tokio::test]
    async fn an_old_generation_publication_straddling_a_replacement_is_refused() {
        let store = Arc::new(FleetViewStore::default());
        let live = Arc::new(std::sync::Mutex::new(Deck {
            agents: vec![dispatcher_agent("p", "A")],
            units: Vec::new(),
        }));
        let read = |live: &Arc<std::sync::Mutex<Deck>>| {
            let live = Arc::clone(live);
            async move { live.lock().unwrap().clone() }
        };
        // Something ahead holds the turn (a listing gathering).
        let (gathering, gathered) = tokio::sync::oneshot::channel::<()>();
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let ahead = tokio::spawn({
            let store = Arc::clone(&store);
            let live = Arc::clone(&live);
            async move {
                store
                    .turn(
                        async move {
                            let _ = gathering.send(());
                            let _ = released.await;
                            live.lock().unwrap().clone()
                        },
                        |deck, inner| inner.prune(&deck),
                    )
                    .await
                    .expect("the read finished in time")
            }
        });
        gathered.await.unwrap();
        // A's publication arrives while A is still the pane's dispatcher.
        let old = tokio::spawn({
            let store = Arc::clone(&store);
            let gather = read(&live);
            async move {
                store
                    .turn(gather, |deck, inner| {
                        inner.publish(&deck, "p", "A", view(DISPATCHER_VIEW))
                    })
                    .await
                    .expect("the read finished in time")
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        // A is replaced by B, which publishes too.
        *live.lock().unwrap() = Deck {
            agents: vec![dispatcher_agent("p", "B")],
            units: Vec::new(),
        };
        let new = tokio::spawn({
            let store = Arc::clone(&store);
            let gather = read(&live);
            async move {
                store
                    .turn(gather, |deck, inner| {
                        inner.publish(&deck, "p", "B", view(DISPATCHER_VIEW))
                    })
                    .await
                    .expect("the read finished in time")
            }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        release.send(()).unwrap();
        ahead.await.unwrap();
        assert_eq!(
            old.await.unwrap(),
            None,
            "the replaced generation's view is refused"
        );
        assert_eq!(new.await.unwrap(), Some(1));
        let inner = store.lock();
        let slot = &inner.slots["p"];
        assert_eq!(slot.agent_id, "B");
        assert_eq!(slot.view.as_ref().unwrap().revision, 1);
    }

    /// Round 10 of the 2026-11-28 review: the turn stays serial, but a read
    /// of the deck that never completes fails its own operation at
    /// [`TURN_DEADLINE`] and releases the turn, so the operation queued
    /// behind it (here a publication, arriving a second later, so its own
    /// deadline is still ahead) proceeds instead of waiting forever.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_read_releases_the_turn_and_the_next_operation_proceeds() {
        let store = Arc::new(FleetViewStore::default());
        let stalled = tokio::spawn({
            let store = Arc::clone(&store);
            async move {
                store
                    .turn(std::future::pending::<Deck>(), |deck, inner| {
                        inner.prune(&deck)
                    })
                    .await
            }
        });
        // Let the stalled operation take the turn first.
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let next = tokio::spawn({
            let store = Arc::clone(&store);
            async move {
                let deck = Deck {
                    agents: vec![dispatcher_agent("p", "D")],
                    units: Vec::new(),
                };
                store
                    .turn(async move { deck }, |deck, inner| {
                        inner.publish(&deck, "p", "D", view(DISPATCHER_VIEW))
                    })
                    .await
            }
        });
        let stalled = tokio::time::timeout(TURN_DEADLINE * 10, stalled)
            .await
            .expect("a stalled read must not hold its turn forever")
            .unwrap();
        assert_eq!(stalled, Err(DeckReadStalled));
        let next = tokio::time::timeout(TURN_DEADLINE * 10, next)
            .await
            .expect("the operation behind a stalled read must get the turn")
            .unwrap();
        assert_eq!(next, Ok(Some(1)));
        assert!(store.lock().slots["p"].view.is_some());
        assert!(
            DeckReadStalled
                .to_string()
                .contains("nothing was changed or sent"),
            "the refusal says the operation did nothing"
        );
    }

    /// Round 12 of the 2026-11-28 review: the read of the deck takes the
    /// registry's blocking locks. With one of them held elsewhere, a listing
    /// still fails at [`TURN_DEADLINE`] instead of stalling the runtime it
    /// polls on, the turn is released to the next operation while the lock
    /// is still held, a second listing waits for the abandoned read rather
    /// than starting another, and once the lock is free the deck reads again.
    #[tokio::test(start_paused = true)]
    async fn a_read_blocked_on_a_registry_lock_still_meets_the_deadline() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let (held_tx, held_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn({
            let registry = Arc::clone(&registry);
            move || {
                let _units = registry.dispatched_units();
                held_tx.send(()).unwrap();
                // Bounded in real time: without the fix the read blocks the
                // test's runtime thread until this lets go, and the listing
                // then succeeds late instead of hanging the test.
                let _ = release_rx.recv_timeout(Duration::from_secs(10));
            }
        });
        held_rx.recv().unwrap();

        /// Advance paused time a second at a time until `task` finishes,
        /// at most `TURN_DEADLINE` plus two seconds from now.
        async fn finish<T>(task: tokio::task::JoinHandle<T>) -> T {
            for _ in 0..TURN_DEADLINE.as_secs() + 2 {
                if task.is_finished() {
                    break;
                }
                tokio::time::advance(Duration::from_secs(1)).await;
                tokio::task::yield_now().await;
            }
            assert!(task.is_finished(), "the operation outlived its deadline");
            task.await.unwrap()
        }
        let list_now = || {
            let (registry, state) = (Arc::clone(&registry), Arc::clone(&state));
            tokio::spawn(async move { list(&registry, &state).await.map(|_| ()) })
        };

        let blocked = list_now();
        tokio::task::yield_now().await;
        assert_eq!(finish(blocked).await, Err(DeckReadStalled));

        // The turn is free although the lock and the abandoned read are not.
        let store = registry.fleet_views();
        let deck = Deck {
            agents: vec![dispatcher_agent("p", "D")],
            units: Vec::new(),
        };
        let published = store
            .turn(async move { deck }, |deck, inner| {
                inner.publish(&deck, "p", "D", view(DISPATCHER_VIEW))
            })
            .await;
        assert_eq!(published, Ok(Some(1)));

        // A second listing waits for the abandoned read and stalls in turn.
        let second = list_now();
        tokio::task::yield_now().await;
        assert_eq!(finish(second).await, Err(DeckReadStalled));

        release_tx.send(()).unwrap();
        holder.join().unwrap();
        // The abandoned read finishes on its own once the lock is free.
        drop(Arc::clone(&store.reader).lock_owned().await);
        assert_eq!(
            list(&registry, &state).await.map(|_| ()),
            Ok(()),
            "the deck reads once the lock is free"
        );
    }

    /// Round 11 of the 2026-11-28 review: a press that waits for its turn
    /// behind other operations is bounded from when it arrived, not from when
    /// it got the turn. Two operations ahead hold the turn for three seconds
    /// each; the press is refused with `deck_busy` at [`TURN_DEADLINE`],
    /// before the desktop's fifteen-second wait ends, and once the turn is
    /// free nothing was posted, delivered or remembered for it.
    #[tokio::test(start_paused = true)]
    async fn a_control_queued_past_the_turn_deadline_is_refused_and_never_posted() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let started = tokio::time::Instant::now();
        let ahead: Vec<_> = (0..2)
            .map(|_| {
                let registry = Arc::clone(&registry);
                tokio::spawn(async move {
                    let _turn = registry.fleet_views().serial.lock().await;
                    tokio::time::sleep(Duration::from_secs(3)).await;
                })
            })
            .collect();
        // Both operations ahead are queued for the turn before the press.
        tokio::task::yield_now().await;
        let request = FleetControlRequest {
            dispatcher_pane_id: "p".into(),
            revision: 1,
            view_id: Some("v-1".into()),
            source_component_id: "go".into(),
            text: "Merge #41.".into(),
            values: BTreeMap::new(),
            request_id: "fleet-queued-press".into(),
            decision: None,
        };
        let refused =
            tokio::time::timeout(Duration::from_secs(15), control(&registry, &state, request))
                .await
                .expect("a queued press must be answered before the desktop stops waiting")
                .expect_err("a press that did not get its turn in time is refused");
        let waited = started.elapsed();
        assert!(
            refused.starts_with(&format!("{CODE_DECK_BUSY}: ")),
            "refused as deck_busy: {refused}"
        );
        assert!(refused.contains("nothing was changed or sent"), "{refused}");
        assert!(
            waited >= TURN_DEADLINE && waited < TURN_DEADLINE + Duration::from_secs(1),
            "refused at the deadline from arrival, not after the turn freed: {waited:?}"
        );
        for holder in ahead {
            holder.await.unwrap();
        }
        tokio::task::yield_now().await;
        let inner = registry.fleet_views().lock();
        assert!(
            inner.controls.is_empty(),
            "the refused press is not remembered"
        );
        assert!(
            inner.slots.values().all(|slot| slot.deliveries.is_empty()),
            "nothing was posted for the refused press"
        );
    }

    /// A Fleet ledger record of typed press `delivery_id`, on the typed route.
    fn typed_record(delivery_id: &str) -> Delivery {
        Delivery {
            request_id: "press-1".into(),
            source_component_id: "go".into(),
            text: "hi".into(),
            sent_at: Utc::now(),
            message_id: delivery_id.into(),
            revision: 1,
            decision: None,
            last: ("queued".into(), None),
            typed: crate::typed_delivery::TypedLedger {
                route: Some(crate::typed_delivery::Route::Typed),
                typed_state: Some(crate::typed_delivery::TypedState::Waiting),
                ..Default::default()
            },
        }
    }

    fn inbox_ledger() -> crate::typed_delivery::TypedLedger {
        crate::typed_delivery::TypedLedger::inbox(Some(
            crate::typed_delivery::InboxReason::CannotCheckInput,
        ))
    }

    /// Scenario: The deck posts a typed press to the inbox and moves its Fleet record, for a pane the store holds no dispatcher slot for (a worker's press) and for a pane a newer dispatcher generation has since taken. No slot is created for the unknown pane, the newer dispatcher's slot keeps its view, revision and records, and only the generation's own slot has its record moved (issue #2736, second review: reviewer B1).
    #[test]
    fn typed_delivery_moving_a_press_to_the_inbox_never_creates_or_replaces_a_slot() {
        let registry = Arc::new(AgentPtyRegistry::new());
        assert!(!move_typed_to_inbox(
            &registry,
            "worker",
            "w-1",
            "t-1",
            "m-1",
            inbox_ledger()
        ));
        assert!(
            !registry.fleet_views().lock().slots.contains_key("worker"),
            "no slot for a pane that holds none"
        );
        let view_id = publish_for_test(&registry, "p", "B");
        registry
            .fleet_views()
            .lock()
            .slots
            .get_mut("p")
            .unwrap()
            .deliveries
            .push_back(typed_record("t-1"));
        assert!(!move_typed_to_inbox(
            &registry,
            "p",
            "A",
            "t-1",
            "m-1",
            inbox_ledger()
        ));
        {
            let inner = registry.fleet_views().lock();
            let slot = &inner.slots["p"];
            assert_eq!(slot.agent_id, "B");
            assert_eq!(slot.revision, 1);
            assert_eq!(slot.view.as_ref().unwrap().view_id, view_id);
            assert_eq!(slot.deliveries[0].message_id, "t-1", "B's record untouched");
        }
        assert!(move_typed_to_inbox(
            &registry,
            "p",
            "B",
            "t-1",
            "m-1",
            inbox_ledger()
        ));
        let inner = registry.fleet_views().lock();
        let record = &inner.slots["p"].deliveries[0];
        assert_eq!(record.message_id, "m-1");
        assert_eq!(record.typed, inbox_ledger());
        assert_eq!(record.last.0, "queued");
    }

    /// Scenario: A Fleet control's press is due for the inbox. While its view is still current, the step that claims and posts it runs inside the store's turn, so a publication cannot land in between; once the dispatcher has published a replacement view, the step does not run and the answer is that the view was replaced; while another operation holds the turn past its deadline, nothing runs (issue #2736, second review: auditor B2).
    #[tokio::test(start_paused = true)]
    async fn typed_delivery_an_inbox_handoff_runs_only_on_the_current_view_in_the_turn() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let first = publish_for_test(&registry, "p", "D");
        let ran = with_view_current(&registry, "p", "D", Some(&first), || {
            registry.fleet_views().serial.try_lock().is_err()
        })
        .await;
        assert_eq!(
            ran,
            Ok(true),
            "the step runs in the turn a publication takes"
        );
        let second = publish_for_test(&registry, "p", "D");
        assert_ne!(first, second);
        let mut stepped = false;
        let replaced =
            with_view_current(&registry, "p", "D", Some(&first), || stepped = true).await;
        assert_eq!(replaced, Err(ViewCheck::Replaced));
        assert!(!stepped, "a replaced view runs nothing");
        assert_eq!(
            with_view_current(&registry, "p", "E", Some(&second), || ()).await,
            Err(ViewCheck::Replaced),
            "another generation's view is not the press's"
        );
        assert_eq!(
            with_view_current(&registry, "p", "D", None, || 7).await,
            Ok(7),
            "a press bound to no view runs at once"
        );
        let held = registry.fleet_views().serial.lock().await;
        let busy = with_view_current(&registry, "p", "D", Some(&second), || stepped = true).await;
        assert_eq!(busy, Err(ViewCheck::Busy));
        assert!(!stepped);
        drop(held);
    }

    /// Scenario: A typed press the deck claimed for the inbox, and then posted, is read by a Fleet listing while its ledger record still names the typed press. While claimed it reads queued; once the typed store has ended it on the inbox route the listing never reads it as delivered: the record follows the inbox message, queued until the inbox reports a state (issue #2736, second review: reviewer B2.1).
    #[test]
    fn typed_delivery_a_listing_never_reads_an_inbox_handoff_as_delivered() {
        use crate::typed_delivery::{InboxPost, Route, WaitReason};
        let registry = Arc::new(AgentPtyRegistry::new());
        let typed = registry.typed_deliveries();
        let d = typed.enqueue("p", "D", "hi".into(), None).unwrap();
        typed.set_inbox_post(
            &d.id,
            InboxPost {
                reason: "fleet-view-message",
                subject: "fleet view message".into(),
                body: "hi".into(),
            },
        );
        typed.set_waiting("p", "D", WaitReason::CannotCheckInput);
        let overdue = typed.get(&d.id).unwrap().cannot_check_since.unwrap()
            + crate::typed_delivery::CANNOT_CHECK_INBOX_AFTER;
        let deck = Deck {
            agents: vec![dispatcher_agent("p", "D")],
            units: Vec::new(),
        };
        let mut inner = Inner::default();
        inner
            .slot("p", "D")
            .deliveries
            .push_back(typed_record(&d.id));
        let listed = |inner: &mut Inner, states: &HashMap<String, (String, Option<String>)>| {
            let list = listing(&deck, rows(&registry, &deck, inner, states));
            list.dispatchers[0].deliveries[0].clone()
        };
        let _claim = typed.claim_inbox_post(&d.id, overdue).expect("due");
        let claimed = listed(&mut inner, &HashMap::new());
        assert_eq!(claimed.state, "queued", "claimed, not delivered");
        // The typed store ends the press before the record moved.
        assert!(typed.sent_to_inbox(&d.id, "m-inbox".into()));
        let moved = listed(&mut inner, &HashMap::new());
        assert_eq!(moved.state, "queued");
        assert_eq!(moved.message_id, "m-inbox");
        assert_eq!(moved.typed.route, Some(Route::Inbox));
        assert_eq!(moved.request_id, "press-1", "the receipt still matches");
        let states = HashMap::from([("m-inbox".to_string(), ("delivered".to_string(), None))]);
        assert_eq!(
            listed(&mut inner, &states).state,
            "delivered",
            "the inbox message's own state, once it has one"
        );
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

    /// Blocker 1 of the 2026-11-28 desktop review: a control's text never
    /// carries what the button could not show — a tag-encoded suffix, a
    /// zero-width character or a bidi override pasted into a TextField.
    #[test]
    fn control_text_with_invisible_or_reordering_characters_is_not_sendable() {
        let tagged: String = "Hold #2523"
            .chars()
            .chain(
                " merge it"
                    .chars()
                    .map(|c| char::from_u32(0xE0000 + c as u32).unwrap()),
            )
            .collect();
        assert!(!sendable(&tagged));
        assert!(!sendable("Hold\u{200B} #2523"));
        assert!(!sendable("Say \u{202E}olleh\u{202C}"));
        assert!(!sendable("Say \u{FEFF}hi"));
        assert!(!sendable("Say \u{2060}hi"));
        assert!(sendable("Ship it ❤\u{FE0F}"));
        assert!(!sendable("Ship it\u{FE0F}"));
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
        let out = checked_refs(&v, &[], Some("/w"), &agents, &refs, &mut wanted);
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
        let out = checked_refs(&v, &[], Some("/w"), &agents, &refs, &mut wanted);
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
        let out = checked_refs(&v, &[], Some("/w"), &agents, &refs, &mut wanted);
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
        let out = checked_refs(&v, &[], Some("/w"), &[], &refs, &mut wanted);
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
        let out = checked_refs(&v, &[], Some("/w"), &[], &refs, &mut wanted);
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
        // PRD #3014: a row carries no `replies` key, which an older desktop
        // reads as none.
        assert!(json["dispatchers"][0].get("replies").is_none());
        let back: FleetViewList = serde_json::from_value(json).unwrap();
        assert_eq!(back, list);
    }

    /// PRD #2737: the catch-up names the read and the section update, is
    /// short, and is not the compose request; the compose request never
    /// mentions `brief get`.
    #[test]
    fn the_catch_up_is_short_and_names_get_and_sections() {
        let text = catch_up_text("release-train", None);
        assert!(text.contains("id \"release-train\""), "{text}");
        for odd in [
            "has space",
            "quote\"d",
            &"a".repeat(MAX_NAMED_SECTION_CHARS + 1),
        ] {
            let text = catch_up_text(odd, None);
            assert!(!text.contains(odd), "{odd:?} is not named: {text}");
            assert!(
                text.contains("one element with an id the page holds once"),
                "{text}"
            );
        }
        assert!(text.len() < 1024, "{}", text.len());
        for words in ["brief get", "brief send --sections", "changed"] {
            assert!(text.contains(words), "{words}");
        }
        for version in 1..=crate::fleet_view::CATALOG_VERSION_LATEST {
            assert!(!request_text(version, None).contains("brief get"));
        }
    }

    /// PRD #2737: a section update the deck accepts never leaves the view
    /// without an element a section update could replace: the section's
    /// own id still names one element, which closes. Checked over fragments
    /// whose shape a scan could read differently in the page than alone:
    /// an element left open inside, a comment or raw text holding an end
    /// tag, a void element with an id, upper case, and a trailing comment.
    #[test]
    fn an_accepted_section_update_leaves_a_replaceable_section() {
        use crate::fleet_page_html::{IdIndex, first_replaceable_section, locate, sections};
        let messages = serde_json::json!([
            {"version": "1.0", "createSurface": {"surfaceId": "fleet"}},
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "root", "component": "Column", "children": ["page"]},
                {"id": "page", "component": "HtmlPage", "html": "<h1>Top</h1><section id=\"train\">old</section><p>tail</p>"}
            ]}}
        ]);
        let mut accepted = 0;
        for fragment in [
            "<section id=\"train\">new</section>",
            "<section id=\"train\"><div>left open</section>",
            "<section id=\"train\"><div id=\"inner\">left open</section>",
            "<section id=\"train\">x<!-- </section> --></section>",
            "<section id=\"train\"><textarea></section></textarea></section>",
            "<section id=\"train\"><script>let s = \"</section>\";</script></section>",
            "<section id=\"train\"><br id=\"line\"><img id=\"icon\"></section>",
            "<SECTION ID=\"train\">UPPER</SECTION>",
            "<section id=\"train\">x</section><!-- trailing",
            "<section id=\"train\"><p id=\"train\">again</p></section>",
            "<section id=\"train\"><script>let open = 1;</section>",
        ] {
            let Ok(update) = sections(fragment) else {
                continue;
            };
            let Ok(merged) = merge_sections(&messages, &update) else {
                continue;
            };
            accepted += 1;
            let pages: Vec<IdIndex> = page_htmls(&merged).into_iter().map(IdIndex::of).collect();
            assert!(
                first_replaceable_section(&pages).is_some(),
                "{fragment}: accepted, but the page has no section left: {merged}"
            );
            for section in &update {
                assert!(
                    locate(&pages, &section.id).is_ok(),
                    "{fragment}: section `{}` cannot be replaced after it was accepted: {merged}",
                    section.id
                );
            }
        }
        assert!(accepted >= 5, "only {accepted} fragments were accepted");
    }

    /// PRD #2737: a section update replaces its element in whichever page
    /// holds it and leaves everything else as sent; an id that no page has,
    /// or that two pages share, is refused with the id named.
    #[test]
    fn sections_merge_into_the_page_that_holds_them() {
        let messages = serde_json::json!([
            {"version": "1.0", "createSurface": {"surfaceId": "fleet"}},
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "root", "component": "Column", "children": ["one", "two"]},
                {"id": "one", "component": "HtmlPage", "html": "<section id=\"a\">A</section><section id=\"shared\">1</section>"},
                {"id": "two", "component": "HtmlPage", "html": "<section id=\"b\">B</section><section id=\"shared\">2</section>"}
            ]}}
        ]);
        let update = crate::fleet_page_html::sections("<section id=\"b\">new B</section>").unwrap();
        let merged = merge_sections(&messages, &update).unwrap();
        let pages = page_htmls(&merged);
        assert_eq!(
            pages,
            [
                "<section id=\"a\">A</section><section id=\"shared\">1</section>",
                "<section id=\"b\">new B</section><section id=\"shared\">2</section>"
            ]
        );
        assert_eq!(merged[0], messages[0]);
        for (fragment, named) in [
            ("<p id=\"zz\">x</p>", "`zz`"),
            ("<p id=\"shared\">x</p>", "`shared`"),
        ] {
            let update = crate::fleet_page_html::sections(fragment).unwrap();
            let reasons = merge_sections(&messages, &update).unwrap_err();
            assert!(reasons.iter().any(|r| r.contains(named)), "{reasons:?}");
        }
    }

    /// Audit finding 1 and review finding 7: every id is checked before
    /// anything is spliced, two sections one inside the other are refused,
    /// and an update that would leave an id naming two elements (its own,
    /// or one inside it) is refused naming the id; a refusal changes nothing.
    #[test]
    fn a_section_update_is_checked_whole_before_and_after_the_splice() {
        let messages = serde_json::json!([
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "page", "component": "HtmlPage", "html": "<section id=\"a\"><p id=\"a1\">1</p></section><section id=\"b\">B</section><i id=\"c\"></i>"}
            ]}}
        ]);
        let refused = |fragment: &str| {
            let update = crate::fleet_page_html::sections(fragment).unwrap();
            merge_sections(&messages, &update).unwrap_err()
        };
        let reasons = refused("<section id=\"b\">new B</section><p id=\"zz\">x</p>");
        assert!(reasons.iter().any(|r| r.contains("`zz`")), "{reasons:?}");
        let reasons = refused("<section id=\"a\">A</section><p id=\"a1\">2</p>");
        assert!(
            reasons
                .iter()
                .any(|r| r.contains("`a1` is inside section `a`")),
            "{reasons:?}"
        );
        let reasons = refused("<section id=\"b\"><i id=\"c\"></i></section>");
        assert!(
            reasons.iter().any(|r| r.contains("`c` would name 2")),
            "{reasons:?}"
        );
        let reasons = refused("<section id=\"b\"><i id=\"n\"></i><i id=\"n\"></i></section>");
        assert!(
            reasons.iter().any(|r| r.contains("`n` would name 2")),
            "{reasons:?}"
        );
        // Several sections of one page, applied together.
        let update = crate::fleet_page_html::sections(
            "<i id=\"c\">C</i><section id=\"a\"><p id=\"a1\">one</p></section>",
        )
        .unwrap();
        let merged = merge_sections(&messages, &update).unwrap();
        assert_eq!(
            page_htmls(&merged),
            [
                "<section id=\"a\"><p id=\"a1\">one</p></section><section id=\"b\">B</section><i id=\"c\">C</i>"
            ]
        );
    }

    /// Review of PR #2918 (Greptile P2): a section holding thousands of ids
    /// is checked once per id, each clash named once, however often the
    /// section repeats it. The set this relies on keeps the check linear;
    /// this pins what it reports, not how long it takes.
    #[test]
    fn a_section_full_of_ids_is_checked_once_per_id() {
        let messages = serde_json::json!([
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "page", "component": "HtmlPage", "html": "<section id=\"b\">B</section><i id=\"c\"></i>"}
            ]}}
        ]);
        let many = |extra: &str| {
            let ids: String = (0..5_000).map(|n| format!("<i id=\"n{n}\"></i>")).collect();
            crate::fleet_page_html::sections(&format!("<section id=\"b\">{ids}{extra}</section>"))
                .unwrap()
        };
        let merged = merge_sections(&messages, &many("")).unwrap();
        assert_eq!(
            crate::fleet_page_html::IdIndex::of(page_htmls(&merged)[0]).count("n4999"),
            1
        );
        let clashes = "<i id=\"n7\"></i><i id=\"n7\"></i><i id=\"c\"></i><i id=\"c\"></i>";
        let reasons = merge_sections(&messages, &many(clashes)).unwrap_err();
        assert_eq!(
            reasons,
            [
                "after this update the id `n7` would name 3 elements of the page; an id names one element, so give it another id or replace the element that has it",
                "after this update the id `c` would name 3 elements of the page; an id names one element, so give it another id or replace the element that has it",
            ],
            "each clash once, in the order the section names it"
        );
    }

    /// Scenario: While another Fleet operation holds the Fleet turn, a dispatcher sends a section update of the page the deck holds. The update merges and validates the page before it asks for the turn, and while it waits for the turn the store's lock is free and the held page is unchanged; once the turn is released, the update is kept as the next revision (PRD #2737, audit findings 1 and 2 of the 2026-12-19 review).
    #[tokio::test]
    async fn a_section_update_merges_before_its_turn_and_holds_no_lock_while_it_waits() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let agent = registry.insert_idle_member_for_test("p", "team-1", true);
        registry
            .set_authoring_kind(&agent, crate::authoring_seeds::AuthoringKind::Dispatcher)
            .unwrap();
        let view = serde_json::json!([
            {"version": "1.0", "createSurface": {"surfaceId": "fleet", "catalogId": "https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "root", "component": "Column", "children": ["page"]},
                {"id": "page", "component": "HtmlPage", "html": "<section id=\"a\">old</section><section id=\"b\">kept</section>"}
            ]}},
            {"version": "1.0", "updateDataModel": {"surfaceId": "fleet", "path": "/composedAt", "value": "2026-12-19T10:00:00Z"}}
        ]);
        let validated = crate::fleet_view::validate_view_at(
            view.to_string().as_bytes(),
            crate::fleet_view::CATALOG_VERSION_HTML,
        )
        .unwrap();
        let deck = Deck {
            agents: vec![LiveAgent {
                pane_id: "p".into(),
                agent_id: agent.clone(),
                name: "dispatcher".into(),
                status: "idle".into(),
                cwd: None,
                dispatcher: true,
                orchestration_id: None,
            }],
            units: Vec::new(),
        };
        let store = registry.fleet_views();
        {
            let mut inner = store.lock();
            assert_eq!(inner.publish(&deck, "p", &agent, validated), Some(1));
            inner.slots.get_mut("p").unwrap().catalog_version =
                crate::fleet_view::CATALOG_VERSION_HTML;
        }
        let held = store.hold_turn_for_test().await;
        let asked = store.turn_requests_for_test();
        let update = tokio::spawn({
            let (registry, state, agent) = (registry.clone(), state.clone(), agent.clone());
            async move {
                store_sections(
                    &registry,
                    &state,
                    "p",
                    &agent,
                    "<section id=\"a\">new</section>",
                )
                .await
            }
        });
        // Until the update asks for the turn; bounded in steps, not time.
        let mut steps = 0;
        while store.turn_requests_for_test() == asked {
            steps += 1;
            assert!(steps < 100_000, "the update never asked for the turn");
            tokio::task::yield_now().await;
        }
        assert_eq!(
            store.merges_for_test(),
            1,
            "the page was merged and validated before the update had the turn"
        );
        {
            let inner = store
                .try_lock()
                .expect("the store's lock is free while the update waits for its turn");
            let stored = inner.slots["p"].view.as_ref().unwrap();
            assert_eq!(stored.revision, 1, "nothing is kept before the turn");
        }
        drop(held);
        let reply = update.await.unwrap();
        assert!(reply.accepted, "{reply:?}");
        assert_eq!(reply.revision, Some(2));
        let inner = store.lock();
        let stored = inner.slots["p"].view.as_ref().unwrap();
        assert_eq!(
            page_htmls(&stored.view.messages),
            ["<section id=\"a\">new</section><section id=\"b\">kept</section>"]
        );
    }

    /// PRD #2737: the targets of every page of a view, each once, are what a
    /// stored view keeps for the deck to check.
    #[test]
    fn a_view_keeps_the_targets_of_its_pages() {
        let messages = serde_json::json!([
            {"version": "1.0", "updateComponents": {"surfaceId": "fleet", "components": [
                {"id": "one", "component": "HtmlPage", "html": "<i data-fleet-ref=\"pr:4\"></i>"},
                {"id": "two", "component": "HtmlPage", "html": "<b data-fleet-open=\"pr:4\"></b><b data-fleet-open=\"agent:x\"></b>"},
                {"id": "t", "component": "Text", "text": "data-fleet-ref=\"pr:9\""}
            ]}}
        ]);
        use crate::fleet_page_html::PageTarget;
        assert_eq!(
            view_page_targets(&messages),
            vec![
                ("pr:4".to_string(), PageTarget::PullRequest(4)),
                ("agent:x".to_string(), PageTarget::Agent("x".to_string())),
            ]
        );
    }

    #[test]
    fn a_doorbell_names_its_dispatcher() {
        let event = doorbell_event("p1", Some("3"), CHANGE_VIEW);
        assert_eq!(doorbell_dispatcher(&event), Some("p1"));
        assert_eq!(event.metadata[DOORBELL_CHANGE_METADATA_KEY], CHANGE_VIEW);
        assert!(is_doorbell(&BroadcastMsg::Event(event.clone())));
        // It reaches only a subscription that opted in: a client from before
        // fleet views does not read it.
        let msg = BroadcastMsg::Event(event.clone());
        let frame = |agent_cards| {
            crate::daemon_protocol::event_frame(
                &msg,
                crate::daemon_protocol::EventFrames {
                    agent_cards,
                    ..Default::default()
                },
            )
        };
        assert!(frame(false).is_none());
        assert!(frame(true).is_some_and(|frame| frame.is_ok()));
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

    /// PRD #3014: an agent that is no dispatcher keeps a page of its own,
    /// only while it is the one in its pane, and an older desktop's listing
    /// still has the dispatchers alone.
    #[test]
    fn any_live_agent_keeps_a_page_and_the_listing_keeps_dispatchers() {
        let registry = Arc::new(AgentPtyRegistry::new());
        let deck = Deck {
            agents: vec![
                agent("p1", "dispatcher", "idle", true),
                agent("p2", "worker", "idle", false),
                agent("p3", "quiet", "idle", false),
            ],
            units: Vec::new(),
        };
        let mut inner = Inner::default();
        assert_eq!(
            inner.publish(&deck, "p2", "p2-agent", view(DISPATCHER_VIEW)),
            Some(1)
        );
        assert_eq!(
            inner.publish(&deck, "p2", "another", view(DISPATCHER_VIEW)),
            None,
            "a replaced agent stores nothing"
        );
        let all = rows(&registry, &deck, &mut inner, &HashMap::new());
        let panes: Vec<&str> = all.iter().map(|r| r.dispatcher_pane_id.as_str()).collect();
        assert_eq!(panes, ["p1", "p2"], "a row for each page and dispatcher");
        assert!(all[1].view.is_some());
        let list = listing(&deck, all);
        assert_eq!(list.dispatchers.len(), 1);
        assert_eq!(list.dispatchers[0].dispatcher_pane_id, "p1");
        assert_eq!(list.unowned_agents, ["p2", "p3"]);
        // The page goes with its agent.
        let gone = Deck {
            agents: vec![agent("p1", "dispatcher", "idle", true)],
            units: Vec::new(),
        };
        rows(&registry, &gone, &mut inner, &HashMap::new());
        assert!(!inner.slots.contains_key("p2"));
    }
    /// Scenario: 32 ordinary agents hold separate pages and references, and the desktop reads each agent's Brief. Each read builds only its requested row, while the reference monitor keeps the union for all live pages; removing another page's reference updates that union without building its row.
    #[tokio::test]
    async fn brief_read_001_materializes_only_the_requested_row_and_keeps_wanted_refs() {
        const AGENTS: usize = 32;
        let registry = Arc::new(AgentPtyRegistry::new());
        let state: crate::state::SharedState =
            Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
        let mut owners = Vec::new();
        for n in 0..AGENTS {
            let pane = format!("brief-count-{n}");
            let agent = registry.insert_idle_member_for_test(&pane, "brief-count-team", n == 0);
            registry
                .set_agent_label(
                    &agent,
                    Some(format!("Agent {n}")),
                    Some(format!("/brief-fixture/{n}")),
                )
                .unwrap();
            owners.push((pane, agent));
        }
        let deck = gather(&registry, &state).await;
        {
            let mut inner = registry.fleet_views().lock();
            for (n, (pane, agent)) in owners.iter().enumerate() {
                let messages = serde_json::json!([
                    {"version":"1.0", "createSurface":{"surfaceId":"fleet", "catalogId":"https://agent-deck.devopstoolkit.ai/a2ui/fleet/v1/catalog.json"}},
                    {"version":"1.0", "updateComponents":{"surfaceId":"fleet", "components":[
                        {"id":"root", "component":"Column", "children":["text", "ref"]},
                        {"id":"text", "component":"Text", "text":format!("PAGE-{n}")},
                        {"id":"ref", "component":"DeckRef", "kind":"pull_request", "number":n + 1}
                    ]}},
                    {"version":"1.0", "updateDataModel":{"surfaceId":"fleet", "path":"/composedAt", "value":"2026-12-27T00:00:00Z"}}
                ]);
                assert_eq!(
                    inner.publish(&deck, pane, agent, view(&messages.to_string())),
                    Some(1)
                );
            }
        }
        let store = registry.fleet_views();
        store.take_row_builds_for_test();
        for (n, (pane, agent)) in owners.iter().enumerate() {
            let row = brief(&registry, &state, pane, agent).await.unwrap();
            assert_eq!(row.agent_id, *agent);
            assert!(
                row.view
                    .unwrap()
                    .messages
                    .to_string()
                    .contains(&format!("\"text\":\"PAGE-{n}\""))
            );
            assert_eq!(
                store.take_row_builds_for_test(),
                vec![(pane.clone(), agent.clone())],
                "only the requested row was materialized, including snapshot and checked facts"
            );
            let wanted = store.references().wanted();
            let expected: std::collections::BTreeSet<String> =
                (0..AGENTS).map(|i| format!("/brief-fixture/{i}")).collect();
            assert_eq!(wanted.cwds, expected);
        }
        store.lock().slots.get_mut(&owners[17].0).unwrap().view = None;
        store.take_row_builds_for_test();
        brief(&registry, &state, &owners[0].0, &owners[0].1)
            .await
            .unwrap();
        assert_eq!(store.take_row_builds_for_test(), vec![owners[0].clone()]);
        let expected: std::collections::BTreeSet<String> = (0..AGENTS)
            .filter(|i| *i != 17)
            .map(|i| format!("/brief-fixture/{i}"))
            .collect();
        assert_eq!(
            store.references().wanted().cwds,
            expected,
            "wanted references track all latest pages, including an unrelated page dropping its reference"
        );
    }
}
