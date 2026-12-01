//! Issue #2620: typed delivery of what the user pressed or wrote — a Fleet
//! control, a "Message the dispatcher" message, an agent card's action — into
//! the receiving agent's input box, submitted as the user's own keystrokes
//! are, so the agent receives an ordinary user turn rather than an inbox
//! message its harness labels as automated.
//!
//! This module holds the wire of
//! [`crate::daemon_protocol::AttachRequest::TypedPress`],
//! [`crate::daemon_protocol::AttachRequest::TypedCardActionBatch`] and
//! [`crate::daemon_protocol::AttachRequest::CancelTypedPress`], the pure
//! policy ([`route_for`], [`admit`], [`typed_text`], the agent-text checks)
//! and the in-memory queue ([`TypedDeliveryStore`]). The verbs and the driver
//! that types are [`crate::typed_delivery_daemon`]; the typing transaction is
//! [`crate::agent_pty::AgentPtyRegistry::type_press`].
//!
//! **What does not change.** The inbox verbs keep their meaning:
//! [`crate::daemon_protocol::AttachRequest::FleetControl`],
//! [`crate::daemon_protocol::AttachRequest::SendFleetViewMessage`],
//! [`crate::daemon_protocol::AttachRequest::InvokeCardAction`] and
//! [`crate::daemon_protocol::AttachRequest::InvokeCardActionBatch`] still post
//! to the agent's inbox, so an older client against a newer daemon behaves as
//! before. A client sends the typed verbs only to a daemon that advertises
//! [`crate::daemon_protocol::CAP_TYPED_PRESSES`], and falls back to the inbox
//! verbs otherwise; the check lives in
//! [`crate::daemon_client::DaemonClient::typed_press`] and its siblings.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::fleet_view::ControlValue;

/// The most presses one agent generation's typed queue holds at once,
/// waiting or typing; one more is refused with [`CODE_QUEUE_FULL`].
pub const MAX_WAITING_PER_AGENT: usize = 16;

/// How long, after the deck pressed Enter, it waits for the agent to report
/// the typed text as a submitted prompt before the delivery reads
/// [`TypedState::Unconfirmed`].
pub const SUBMIT_CONFIRM_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Refusal codes (TypedPressResult::code when outcome is `refused`)
// ---------------------------------------------------------------------------

/// `request_id` is malformed, or was already used for a different press.
pub const CODE_REQUEST_INVALID: &str = "request_invalid";
/// The text is empty, too long, or holds a refused character.
pub const CODE_TEXT_INVALID: &str = "text_invalid";
/// The pane holds no dispatcher, or another agent than the one named.
pub const CODE_NOT_DISPATCHER: &str = "not_dispatcher";
/// The dispatcher in the pane is not the one the message was written for.
pub const CODE_REPLACED: &str = "replaced";
/// The view the control was pressed in is no longer the one shown.
pub const CODE_STALE_VIEW: &str = "stale_view";
/// The control or its values do not match the view.
pub const CODE_CONTROL_INVALID: &str = "control_invalid";
/// A card action refusal; `message` carries the card path's own code and
/// reason (stale entry, stale action, confirm required, …).
pub const CODE_CARD_REFUSED: &str = "card_refused";
/// The agent's typed queue already holds [`MAX_WAITING_PER_AGENT`] presses.
pub const CODE_QUEUE_FULL: &str = "queue_full";
/// The deck was too busy to take the press within its turn deadline.
pub const CODE_DECK_BUSY: &str = "deck_busy";
/// A cancel named a delivery that is no longer waiting.
pub const CODE_NOT_WAITING: &str = "not_waiting";
/// A cancel named a delivery the deck does not know.
pub const CODE_UNKNOWN_DELIVERY: &str = "unknown_delivery";

/// `TypedPressResult::outcome` when the deck took the press.
pub const OUTCOME_ACCEPTED: &str = "accepted";
/// `TypedPressResult::outcome` when the deck refused it; nothing was typed.
pub const OUTCOME_REFUSED: &str = "refused";

// ---------------------------------------------------------------------------
// The wire
// ---------------------------------------------------------------------------

/// What the user pressed or wrote, and where it goes. Each variant names the
/// receiving agent the way the inbox verb it replaces does, and is checked
/// the same way before anything is queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PressSource {
    /// A control pressed in a dispatcher's fleet view: the fields of
    /// [`crate::daemon_protocol::AttachRequest::FleetControl`] but
    /// `request_id`. `view_id` is required here.
    FleetControl {
        dispatcher_pane_id: String,
        revision: u64,
        view_id: String,
        source_component_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        values: BTreeMap<String, ControlValue>,
    },
    /// What the user wrote in the "Message the dispatcher" field: the fields
    /// of [`crate::daemon_protocol::AttachRequest::SendFleetViewMessage`] but
    /// `request_id`.
    FleetMessage {
        dispatcher_pane_id: String,
        expected_agent_id: String,
        text: String,
    },
    /// One action of one agent card whose kind sends text (a prompt or a
    /// reply): the fields of
    /// [`crate::daemon_protocol::AttachRequest::InvokeCardAction`] but
    /// `request_id`. An action that sends no text (close, open) is refused
    /// here; it keeps its own verb.
    CardAction {
        pane_id: String,
        agent_id: String,
        action_id: String,
        action_token: String,
        instance_id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        confirm: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
}

/// A typed press as a client sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedPressRequest {
    /// Names the press: a repeat answers the first press's result and queues
    /// nothing again, while the deck remembers it.
    pub request_id: String,
    pub press: PressSource,
}

/// How a press reaches its agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    /// Typed into the agent's input box and submitted.
    Typed,
    /// Handed to the deck's integration inside the agent (OpenCode's plugin,
    /// Pi's extension), which submits exactly the text as a user message
    /// through the agent's own API: the agent receives an ordinary user turn,
    /// with no inbox framing, and its input box is left as it is, so nothing
    /// has to prove the box empty.
    Native,
    /// Posted to the agent's inbox, as the inbox verbs do: the agent is one
    /// the deck has neither a way to type into nor an integration that
    /// submits a user message (Devin, or an agent the deck cannot identify).
    Inbox,
    /// A route a newer deck names.
    #[serde(other)]
    Unknown,
}

/// Where a typed delivery is. An older client that does not read it reads
/// [`legacy_state`]'s word in the ledger's `state` instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypedState {
    /// Queued; the deck has not typed anything. [`WaitReason`] says why.
    Waiting,
    /// The deck holds the pane's input and is typing the text now.
    Typing,
    /// The agent reported the text as a submitted prompt.
    Delivered,
    /// The deck typed the text and pressed Enter, and the agent did not
    /// report it as submitted within [`SUBMIT_CONFIRM_WAIT`]. The deck types
    /// it no second time; the user checks the pane.
    Unconfirmed,
    /// Ended without delivering; [`FailReason`] says why.
    Failed,
    /// The user cancelled it while it waited; nothing was typed.
    Cancelled,
    /// A state a newer deck names.
    #[serde(other)]
    Unknown,
}

/// Why a typed delivery is [`TypedState::Waiting`]. The doorbell's holds
/// ([`crate::inbox_display::WakeHold`]) are the model: the same facts keep
/// both from typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    /// The agent is working (thinking, running a tool, compacting) or its
    /// status is not yet known.
    AgentBusy,
    /// The agent waits at a dialog or a permission prompt, or has not shown
    /// its ready input box since it started.
    AgentNotReady,
    /// The agent's input box shows text, or something was typed into it
    /// since the deck last knew it was empty: a draft the user has not sent.
    InputNotEmpty,
    /// The deck cannot tell whether the input box is empty: no composer
    /// probe for this agent, or the probe cannot run or failed.
    CannotCheckInput,
    /// A paste into the agent's input has not finished.
    PasteOpen,
    /// The deck may not type into this agent generation: a release the deck
    /// cannot recognise, an input mode not proven, or a doorbell suspended
    /// on its own earlier line.
    CannotType,
    /// Issue #2620: the deck did not recognise this run of the agent from
    /// its start-up screen (no version shown in it, as with Claude Code's
    /// `--ax-screen-reader` mode, two versions, or a pane too large to read
    /// it in), so it does not type into it until the agent is restarted in a
    /// mode whose screen it knows. [`Self::CannotType`] narrowed to that
    /// cause, which no wait ends.
    ScreenNotRecognised,
    /// An earlier press to the same agent is still ahead of this one.
    BehindEarlier,
    /// A reason a newer deck names.
    #[serde(other)]
    Unknown,
}

/// Why a typed delivery is [`TypedState::Failed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    /// The agent exited, or another agent replaced it in the pane, before
    /// the deck typed anything.
    AgentGone,
    /// A Fleet control's dispatcher stored a newer view before the press was
    /// typed: a press acts only on the view it was made in.
    ViewReplaced,
    /// The deck typed the text and took it back twice without submitting it
    /// (a dialog opened, or the input box did not show the text).
    NotTaken,
    /// The deck typed the text and could neither submit it nor take it back:
    /// it may still be in the agent's input box.
    LeftInInput,
    /// The deck typed nothing: the agent's start-up screen ended without the
    /// deck recognising it (Claude Code's `--ax-screen-reader` mode draws no
    /// release), so it never will type into this agent. A new press to it
    /// goes to its inbox.
    ScreenNotRecognised,
    /// A reason a newer deck names.
    #[serde(other)]
    Unknown,
}

/// The answer to a typed press, and to a cancel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedPressResult {
    pub request_id: String,
    /// [`OUTCOME_ACCEPTED`] or [`OUTCOME_REFUSED`].
    pub outcome: String,
    /// The delivery's id (`t-…`) on the typed route, or the inbox message's
    /// id on the inbox route; the same for a repeated request id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    /// The typed route's state as the answer leaves the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TypedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<WaitReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<FailReason>,
    /// Exactly what is typed: the shown text, and for Fleet the
    /// updated-view line after one newline
    /// ([`crate::fleet_view_store::UPDATED_VIEW_LINE`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_text: Option<String>,
    /// A refusal's code, one of the `CODE_*` constants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// A refusal's reason, or the card's name for an accepted card action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// For a card action, the entry's revision after the press.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_revision: Option<u64>,
}

/// The ledger word an older client reads for a typed delivery's state: the
/// Fleet ledger's and the card's `state` keep the inbox's vocabulary
/// (`queued`, `delivered`, `uncertain`, `not_delivered`), and the typed
/// detail rides beside it in additive fields.
pub fn legacy_state(state: TypedState) -> &'static str {
    match state {
        TypedState::Waiting | TypedState::Typing => "queued",
        TypedState::Delivered => "delivered",
        TypedState::Unconfirmed | TypedState::Unknown => "uncertain",
        TypedState::Failed | TypedState::Cancelled => "not_delivered",
    }
}

// ---------------------------------------------------------------------------
// The policy (pure; the daemon feeds it facts, it touches nothing)
// ---------------------------------------------------------------------------

/// The agent's hook-reported status, as typed delivery classes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusClass {
    /// Idle: the only status a press is typed in.
    Idle,
    /// Thinking, Working, Compacting, Blocked, Error, or Unknown (no hook
    /// yet).
    Busy,
    /// WaitingForInput (a dialog or a permission prompt), or the generation
    /// has not shown its ready input box since it started.
    NotReady,
}

/// What the deck knows about the agent's input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerReading {
    /// The screen shows the empty ready input box and either nothing was
    /// typed since the deck last knew it was empty or a check of the box
    /// found it empty.
    ProvenEmpty,
    /// The box shows text, or something was typed since it was last known
    /// empty and no check has found it empty since.
    NotEmpty,
    /// Something may be in the box and the deck has no check that could say.
    CannotCheck,
}

/// The facts one admission reads, for one agent generation's oldest waiting
/// press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionFacts {
    pub status: StatusClass,
    pub composer: ComposerReading,
    /// The doorbell's activation for the generation is `Go`, its input mode
    /// is proven raw, and its doorbell is not suspended.
    pub may_type: bool,
    pub paste_open: bool,
    /// This press is not the oldest waiting one for the generation.
    pub behind_earlier: bool,
}

/// The admission's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    Type,
    Wait(WaitReason),
}

/// Which route a press to an agent of `agent` takes; `None` (or
/// [`crate::event::AgentType::None`]) is an agent the deck cannot identify.
///
/// - [`Route::Typed`] for every agent the doorbell has measured input-box
///   facts for ([`crate::doorbell_activation::AGENT_FACTS`]: Claude Code,
///   Codex, Antigravity), read from that table so an agent whose facts are
///   added later is typed into without a change here;
/// - [`Route::Native`] for OpenCode and Pi, whose integration submits a
///   user message through the agent's own API (OpenCode's
///   `session.prompt`/`promptAsync`, Pi's `sendUserMessage`);
/// - [`Route::Inbox`] for every other agent (Devin, unidentified).
pub fn route_for(agent: Option<crate::event::AgentType>) -> Route {
    use crate::event::AgentType;
    let Some(agent) = agent else {
        return Route::Inbox;
    };
    if crate::doorbell_activation::AGENT_FACTS
        .iter()
        .any(|facts| facts.agent == agent)
    {
        return Route::Typed;
    }
    match agent {
        AgentType::OpenCode | AgentType::Pi => Route::Native,
        _ => Route::Inbox,
    }
}

/// Whether the oldest waiting press may be typed now, or why it waits.
///
/// The first reason that holds decides, in this order: an earlier press is
/// ahead ([`WaitReason::BehindEarlier`]), the agent is working
/// ([`WaitReason::AgentBusy`]), it waits at a dialog or has not shown its
/// ready box ([`WaitReason::AgentNotReady`]), the deck may not type into it
/// ([`WaitReason::CannotType`]), a paste is open ([`WaitReason::PasteOpen`]),
/// the box holds text ([`WaitReason::InputNotEmpty`]), the box cannot be
/// checked ([`WaitReason::CannotCheckInput`]). Only an idle agent whose box
/// is proved empty is typed into.
pub fn admit(facts: &AdmissionFacts) -> Admission {
    let reason = if facts.behind_earlier {
        WaitReason::BehindEarlier
    } else if facts.status == StatusClass::Busy {
        WaitReason::AgentBusy
    } else if facts.status == StatusClass::NotReady {
        WaitReason::AgentNotReady
    } else if !facts.may_type {
        WaitReason::CannotType
    } else if facts.paste_open {
        WaitReason::PasteOpen
    } else {
        match facts.composer {
            ComposerReading::ProvenEmpty => return Admission::Type,
            ComposerReading::NotEmpty => WaitReason::InputNotEmpty,
            ComposerReading::CannotCheck => WaitReason::CannotCheckInput,
        }
    };
    Admission::Wait(reason)
}

/// The exact text a press types, from what its source shows: a Fleet
/// control's or message's text followed by one newline and
/// [`crate::fleet_view_store::UPDATED_VIEW_LINE`]; a card action's text as
/// it is. No marker, no token, nothing the user was not shown.
pub fn typed_text(press: &PressSource, shown: &str) -> String {
    match press {
        PressSource::FleetControl { .. } | PressSource::FleetMessage { .. } => {
            crate::fleet_view_store::with_updated_view_line(shown)
        }
        PressSource::CardAction { .. } => shown.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Who wrote the text, and what agent-written text may start with
// ---------------------------------------------------------------------------

/// Who wrote the text a press delivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAuthor {
    /// The user typed it (the "Message the dispatcher" field, a card's
    /// reply): delivered verbatim, whatever it starts with.
    User,
    /// An agent wrote it (a Fleet PromptButton, a card action's or a card
    /// suggestion's prompt), and the user pressed the control that shows it.
    Agent,
}

/// The characters agent-written text may not start with, after leading
/// whitespace: in an agent's input box they turn the text into something
/// other than a message — `/` a slash command, `!` a shell command run
/// without the agent's permission check (Claude Code's shell mode), `#` a
/// memory note.
pub const COMMAND_LEADERS: [char; 3] = ['/', '!', '#'];

/// Who wrote what `press` delivers. A card action that carries `text` is a
/// reply the user typed; one without is the action's own prompt, which an
/// agent or the user's catalog wrote and the press-time check reads from the
/// card entry ([`agent_text_refusal`]).
pub fn author_of(press: &PressSource) -> TextAuthor {
    match press {
        PressSource::FleetMessage { .. } => TextAuthor::User,
        PressSource::CardAction { text: Some(_), .. } => TextAuthor::User,
        PressSource::FleetControl { .. } | PressSource::CardAction { text: None, .. } => {
            TextAuthor::Agent
        }
    }
}

/// The command leader agent-written `text` starts with after leading
/// whitespace, if it starts with one ([`COMMAND_LEADERS`]).
pub fn leading_command(text: &str) -> Option<char> {
    text.trim_start()
        .chars()
        .next()
        .filter(|c| COMMAND_LEADERS.contains(c))
}

/// Why agent-written text may not be delivered, naming `what` (for example
/// "action \"merge\"'s prompt"), or `None` when it may. The same check runs
/// where the text is composed (the Fleet validator, the card publish
/// validator) and again when the press is taken (a [`CODE_TEXT_INVALID`]
/// refusal), so text stored before the check existed is refused too.
pub fn agent_text_refusal(what: &str, text: &str) -> Option<String> {
    leading_command(text).map(|leader| {
        format!(
            "{what} starts with `{leader}`; text an agent writes for the user to press is typed into an agent's input box, where a leading `/`, `!` or `#` runs a command instead of sending a message, so start it with a word"
        )
    })
}

/// The press-time check on the text a press would deliver: `None` when it
/// may be delivered, or the [`CODE_TEXT_INVALID`] reason. User-written text
/// is never refused here; agent-written text is refused when
/// [`agent_text_refusal`] refuses it.
pub fn press_text_refusal(author: TextAuthor, text: &str) -> Option<String> {
    match author {
        TextAuthor::User => None,
        TextAuthor::Agent => agent_text_refusal("the text this control sends", text),
    }
}

// ---------------------------------------------------------------------------
// The ledger fields clients read
// ---------------------------------------------------------------------------

/// What a Fleet delivery and a card delivery record carry beside their
/// inbox-worded `state` once a press went the typed way: flattened into
/// [`crate::fleet_view_store::FleetDelivery`] and
/// [`crate::agent_cards::CardDeliveryRecord`], every field optional, so an
/// older client reads the same object it always did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypedLedger {
    /// How the press reached its agent; absent for a press made with an
    /// inbox verb.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<Route>,
    /// The typed or native route's state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_state: Option<TypedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<WaitReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<FailReason>,
    /// Exactly what is typed, or handed to the agent's integration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_text: Option<String>,
}

impl TypedLedger {
    /// The fields of a press on the inbox route: the route alone.
    pub fn inbox() -> Self {
        TypedLedger {
            route: Some(Route::Inbox),
            ..TypedLedger::default()
        }
    }
}

// ---------------------------------------------------------------------------
// A card press's answer, for a client that reads the card verbs' results
// ---------------------------------------------------------------------------

/// Issue #2620: the typed verb refused the press because its action sends
/// no text, so it keeps the inbox verb (a close, an open).
pub fn sends_no_text(result: &TypedPressResult) -> bool {
    result.outcome == OUTCOME_REFUSED
        && result.code.as_deref() == Some(CODE_CARD_REFUSED)
        && result.message.as_deref().is_some_and(|m| {
            m.starts_with(&format!("{}:", crate::agent_cards::CODE_CLIENT_SIDE_ACTION))
        })
}

/// Issue #2620: a typed press's answer as `invoke-card-action` answers, for
/// a client that reads the card verb's result (the desktop): accepted is
/// `sent`, with the delivery's id as the message id (an inbox message's id on
/// the inbox route), and a refusal carries the card path's own code where it
/// has one. The press's state is read from the card's deliveries.
pub fn typed_card_result(result: &TypedPressResult) -> crate::agent_cards::CardActionResult {
    if result.outcome == OUTCOME_ACCEPTED {
        return crate::agent_cards::CardActionResult {
            request_id: result.request_id.clone(),
            outcome: "sent".into(),
            message_id: result.delivery_id.clone(),
            kept_worktree: None,
            code: None,
            message: result.message.clone(),
            entry_revision: result.entry_revision,
        };
    }
    let message = result.message.as_deref().unwrap_or("refused");
    let (code, message) = match result.code.as_deref() {
        Some(CODE_CARD_REFUSED) => message
            .split_once(": ")
            .unwrap_or((CODE_CARD_REFUSED, message)),
        Some(code) => (code, message),
        None => ("refused", message),
    };
    crate::agent_cards::CardActionResult::refused(&result.request_id, code, message)
}

/// Issue #2620: an executed `typed-card-action-batch` refused its entries
/// because the action sends no text (a close), and delivered none, so the
/// whole request keeps the inbox verb, `invoke-card-action-batch`.
pub fn typed_batch_sends_no_text(result: &crate::agent_cards::CardBatchResult) -> bool {
    let client_side = format!("{}:", crate::agent_cards::CODE_CLIENT_SIDE_ACTION);
    !result
        .entries
        .iter()
        .any(|e| e.outcome == crate::agent_cards::BATCH_DELIVERED)
        && result.entries.iter().any(|e| {
            e.outcome == crate::agent_cards::BATCH_FAILED
                && e.code.as_deref() == Some(CODE_CARD_REFUSED)
                && e.message
                    .as_deref()
                    .is_some_and(|m| m.starts_with(&client_side))
        })
}

// ---------------------------------------------------------------------------
// The store: one FIFO per agent generation, in memory only
// ---------------------------------------------------------------------------

/// How many ended deliveries the store keeps for the ledgers to read, after
/// which the oldest ended one is forgotten (the ledgers keep their last
/// reading of it).
pub const MAX_ENDED: usize = 1024;

/// How many typed request ids the store remembers at once.
pub const MAX_REMEMBERED_REQUESTS: usize = 1024;

/// Issue #2620: what a press on the native route is posted to its agent's
/// inbox as once the agent is idle: the inbox verb's reason and subject, and
/// whether its body is framed as another agent's text should anything read
/// it as an ordinary block (a receiver that predates the verbatim mark, a
/// marked repeat).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePost {
    pub reason: &'static str,
    pub subject: String,
    pub untrusted: bool,
}

/// One press on the typed or the native route, from its queueing to its end.
///
/// On the native route [`TypedState::Typing`] means handed over: posted to
/// the agent's inbox marked verbatim ([`Self::inbox_id`]), for its
/// integration to submit as a user message; it is
/// [`TypedState::Delivered`] once the integration reports the agent started
/// on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub id: String,
    pub pane_id: String,
    /// The agent generation the press is bound to: never typed into another.
    pub agent_id: String,
    pub state: TypedState,
    pub wait_reason: Option<WaitReason>,
    pub fail_reason: Option<FailReason>,
    /// Exactly what is typed.
    pub text: String,
    /// A Fleet control's view: a newer view stored before the press is
    /// typed fails it ([`FailReason::ViewReplaced`]).
    pub view_id: Option<String>,
    /// When the deck pressed Enter after the text, for the submit evidence.
    pub submitted_at: Option<std::time::Instant>,
    /// [`Route::Typed`] or [`Route::Native`].
    pub route: Route,
    /// On the native route, what the press is posted as.
    pub native: Option<NativePost>,
    /// On the native route, the inbox message it was handed over as.
    pub inbox_id: Option<String>,
}

impl Delivery {
    /// The ledger fields this delivery shows.
    pub fn ledger(&self) -> TypedLedger {
        TypedLedger {
            route: Some(self.route),
            typed_state: Some(self.state),
            wait_reason: (self.state == TypedState::Waiting)
                .then_some(self.wait_reason)
                .flatten(),
            fail_reason: (self.state == TypedState::Failed)
                .then_some(self.fail_reason)
                .flatten(),
            typed_text: Some(self.text.clone()),
        }
    }

    fn ended(&self) -> bool {
        !matches!(self.state, TypedState::Waiting | TypedState::Typing)
    }

    /// A native press handed over and not yet taken: it waits on the inbox,
    /// not on the deck.
    pub fn handed_native(&self) -> bool {
        self.route == Route::Native && self.state == TypedState::Typing
    }
}

struct Remembered {
    fingerprint: String,
    result: TypedPressResult,
    at: std::time::Instant,
}

#[derive(Default)]
struct StoreInner {
    deliveries: std::collections::HashMap<String, Delivery>,
    /// Every delivery id, oldest first: the FIFO order of each generation's
    /// queue, and the eviction order of ended ones.
    order: std::collections::VecDeque<String>,
    requests: std::collections::HashMap<String, Remembered>,
    /// Executed `typed-card-action-batch` requests, by batch id.
    batches: std::collections::HashMap<
        String,
        (
            String,
            crate::agent_cards::CardBatchResult,
            std::time::Instant,
        ),
    >,
    /// Issue #2620: per generation, the pane event epoch at its latest
    /// native hand-over the agent took. The next native press waits until
    /// the epoch has moved past it (the agent's status changed since, so the
    /// idle it reads is the end of that turn, not the moment before it
    /// started).
    native_gates: std::collections::HashMap<(String, String), u64>,
}

/// The daemon's typed presses, held on
/// [`crate::agent_pty::AgentPtyRegistry`]. In memory only: a daemon restart
/// forgets every press, and nothing is typed later.
#[derive(Default)]
pub struct TypedDeliveryStore {
    inner: std::sync::Mutex<StoreInner>,
    /// Woken when a press is queued or cancelled, so the driver looks at
    /// once rather than at its next tick.
    wake: tokio::sync::Notify,
}

impl std::fmt::Debug for TypedDeliveryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedDeliveryStore").finish_non_exhaustive()
    }
}

/// A new delivery id: `t-` and sixteen hex digits from the OS, so no other
/// daemon run mints the same one.
fn new_delivery_id() -> String {
    let mut nonce = [0u8; 8];
    if getrandom::fill(&mut nonce).is_err() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        nonce = now.to_le_bytes();
    }
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    format!("t-{hex}")
}

impl TypedDeliveryStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, StoreInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wait until a press is queued or cancelled, or `at_most` passes.
    pub async fn changed(&self, at_most: std::time::Duration) {
        let _ = tokio::time::timeout(at_most, self.wake.notified()).await;
    }

    /// The answer remembered for `request_id`: `Ok` with the first press's
    /// result when `fingerprint` is the same press, `Err` when the id was
    /// used for another, `None` when it is new (or forgotten).
    pub fn recall(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Option<Result<TypedPressResult, ()>> {
        let mut inner = self.lock();
        let now = std::time::Instant::now();
        inner.requests.retain(|_, r| {
            now.saturating_duration_since(r.at) < crate::fleet_view_store::REQUEST_ID_MEMORY
        });
        inner.requests.get(request_id).map(|r| {
            if r.fingerprint == fingerprint {
                Ok(r.result.clone())
            } else {
                Err(())
            }
        })
    }

    /// Remember what `request_id` answered.
    pub fn remember(&self, request_id: &str, fingerprint: String, result: TypedPressResult) {
        let mut inner = self.lock();
        if !inner.requests.contains_key(request_id) {
            while inner.requests.len() >= MAX_REMEMBERED_REQUESTS {
                let Some(oldest) = inner
                    .requests
                    .iter()
                    .min_by_key(|(_, r)| r.at)
                    .map(|(id, _)| id.clone())
                else {
                    break;
                };
                inner.requests.remove(&oldest);
            }
        }
        inner.requests.insert(
            request_id.to_string(),
            Remembered {
                fingerprint,
                result,
                at: std::time::Instant::now(),
            },
        );
    }

    /// [`Self::recall`] for an executed batch's id.
    pub fn recall_batch(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Option<Result<crate::agent_cards::CardBatchResult, ()>> {
        let mut inner = self.lock();
        let now = std::time::Instant::now();
        inner.batches.retain(|_, (_, _, at)| {
            now.saturating_duration_since(*at) < crate::fleet_view_store::REQUEST_ID_MEMORY
        });
        inner.batches.get(request_id).map(|(seen, result, _)| {
            if seen == fingerprint {
                Ok(result.clone())
            } else {
                Err(())
            }
        })
    }

    /// Remember an executed batch's answer.
    pub fn remember_batch(
        &self,
        request_id: &str,
        fingerprint: String,
        result: crate::agent_cards::CardBatchResult,
    ) {
        let mut inner = self.lock();
        while inner.batches.len() >= MAX_REMEMBERED_REQUESTS {
            let Some(oldest) = inner
                .batches
                .iter()
                .min_by_key(|(_, (_, _, at))| *at)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            inner.batches.remove(&oldest);
        }
        inner.batches.insert(
            request_id.to_string(),
            (fingerprint, result, std::time::Instant::now()),
        );
    }

    /// Queue `text` for `agent_id`'s generation in `pane_id`, behind its
    /// earlier presses: the new delivery, or [`CODE_QUEUE_FULL`] when that
    /// generation already holds [`MAX_WAITING_PER_AGENT`] that have not
    /// ended.
    pub fn enqueue(
        &self,
        pane_id: &str,
        agent_id: &str,
        text: String,
        view_id: Option<String>,
    ) -> Result<Delivery, &'static str> {
        self.enqueue_on(pane_id, agent_id, text, view_id, None)
    }

    /// [`Self::enqueue`] on the native route: once the agent is idle the
    /// driver posts `text` to its inbox as `post` says, marked verbatim.
    pub fn enqueue_native(
        &self,
        pane_id: &str,
        agent_id: &str,
        text: String,
        view_id: Option<String>,
        post: NativePost,
    ) -> Result<Delivery, &'static str> {
        self.enqueue_on(pane_id, agent_id, text, view_id, Some(post))
    }

    fn enqueue_on(
        &self,
        pane_id: &str,
        agent_id: &str,
        text: String,
        view_id: Option<String>,
        native: Option<NativePost>,
    ) -> Result<Delivery, &'static str> {
        let mut inner = self.lock();
        let open = inner
            .deliveries
            .values()
            .filter(|d| d.pane_id == pane_id && d.agent_id == agent_id && !d.ended())
            .count();
        if open >= MAX_WAITING_PER_AGENT {
            return Err(CODE_QUEUE_FULL);
        }
        let ahead = open > 0;
        let delivery = Delivery {
            id: new_delivery_id(),
            pane_id: pane_id.to_string(),
            agent_id: agent_id.to_string(),
            state: TypedState::Waiting,
            wait_reason: Some(if ahead {
                WaitReason::BehindEarlier
            } else {
                WaitReason::AgentBusy
            }),
            fail_reason: None,
            text,
            view_id,
            submitted_at: None,
            route: if native.is_some() {
                Route::Native
            } else {
                Route::Typed
            },
            native,
            inbox_id: None,
        };
        inner
            .deliveries
            .insert(delivery.id.clone(), delivery.clone());
        inner.order.push_back(delivery.id.clone());
        Self::evict(&mut inner);
        drop(inner);
        self.wake.notify_one();
        Ok(delivery)
    }

    fn evict(inner: &mut StoreInner) {
        let ended = inner
            .order
            .iter()
            .filter(|id| inner.deliveries.get(*id).is_none_or(Delivery::ended))
            .count();
        let mut excess = ended.saturating_sub(MAX_ENDED);
        if excess == 0 {
            return;
        }
        let deliveries = &mut inner.deliveries;
        inner.order.retain(|id| {
            if excess > 0 && deliveries.get(id).is_none_or(Delivery::ended) {
                deliveries.remove(id);
                excess -= 1;
                false
            } else {
                true
            }
        });
        let held: std::collections::HashSet<(&str, &str)> = inner
            .deliveries
            .values()
            .map(|d| (d.pane_id.as_str(), d.agent_id.as_str()))
            .collect();
        let gates: Vec<(String, String)> = inner
            .native_gates
            .keys()
            .filter(|(p, a)| !held.contains(&(p.as_str(), a.as_str())))
            .cloned()
            .collect();
        for key in gates {
            inner.native_gates.remove(&key);
        }
    }

    /// A copy of delivery `id`, while the store keeps it.
    pub fn get(&self, id: &str) -> Option<Delivery> {
        self.lock().deliveries.get(id).cloned()
    }

    /// The generations with a press that has not ended, oldest press first.
    pub fn open_generations(&self) -> Vec<(String, String)> {
        let inner = self.lock();
        let mut out: Vec<(String, String)> = Vec::new();
        for id in &inner.order {
            if let Some(d) = inner.deliveries.get(id).filter(|d| !d.ended()) {
                let key = (d.pane_id.clone(), d.agent_id.clone());
                if !out.contains(&key) {
                    out.push(key);
                }
            }
        }
        out
    }

    /// Whether `agent_id`'s generation in `pane_id` has a press the deck
    /// still holds: the doorbell does not ring it meanwhile (typed presses go
    /// first). A native press already handed over is the inbox's message
    /// now, so it holds nothing.
    pub fn has_open(&self, pane_id: &str, agent_id: &str) -> bool {
        self.lock().deliveries.values().any(|d| {
            d.pane_id == pane_id && d.agent_id == agent_id && !d.ended() && !d.handed_native()
        })
    }

    /// Issue #2620: a native press `id`, taken up by [`Self::start_typing`],
    /// was posted to the agent's inbox as `inbox_id`.
    pub fn hand_native(&self, id: &str, inbox_id: String) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Native && d.state == TypedState::Typing)
        {
            d.inbox_id = Some(inbox_id);
        }
    }

    /// Issue #2620: the agent took native press `id` at pane event epoch
    /// `epoch`: it is delivered, and the generation's next native press
    /// waits for the epoch to move past it ([`Self::native_gate`]).
    pub fn native_taken(&self, id: &str, epoch: u64) {
        let mut inner = self.lock();
        let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Native && !d.ended())
        else {
            return;
        };
        d.state = TypedState::Delivered;
        d.wait_reason = None;
        d.fail_reason = None;
        d.submitted_at.get_or_insert_with(std::time::Instant::now);
        let key = (d.pane_id.clone(), d.agent_id.clone());
        inner.native_gates.insert(key, epoch);
        Self::evict(&mut inner);
    }

    /// Issue #2620: the pane event epoch the generation's next native press
    /// waits to see passed, if any.
    pub fn native_gate(&self, pane_id: &str, agent_id: &str) -> Option<u64> {
        self.lock()
            .native_gates
            .get(&(pane_id.to_string(), agent_id.to_string()))
            .copied()
    }

    /// The generation's presses that have not ended, oldest first.
    pub fn open_of(&self, pane_id: &str, agent_id: &str) -> Vec<Delivery> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter_map(|id| inner.deliveries.get(id))
            .filter(|d| d.pane_id == pane_id && d.agent_id == agent_id && !d.ended())
            .cloned()
            .collect()
    }

    /// Every press that has not ended in `pane_id`, for whatever generation.
    pub fn open_in_pane(&self, pane_id: &str) -> Vec<Delivery> {
        let inner = self.lock();
        inner
            .order
            .iter()
            .filter_map(|id| inner.deliveries.get(id))
            .filter(|d| d.pane_id == pane_id && !d.ended())
            .cloned()
            .collect()
    }

    /// Mark the generation's oldest waiting press waiting for `reason`, and
    /// every later one behind it. Whether anything changed.
    pub fn set_waiting(&self, pane_id: &str, agent_id: &str, reason: WaitReason) -> bool {
        let mut inner = self.lock();
        let ids: Vec<String> = inner
            .order
            .iter()
            .filter(|id| {
                inner
                    .deliveries
                    .get(*id)
                    .is_some_and(|d| d.pane_id == pane_id && d.agent_id == agent_id && !d.ended())
            })
            .cloned()
            .collect();
        let mut changed = false;
        for (n, id) in ids.iter().enumerate() {
            let Some(d) = inner.deliveries.get_mut(id) else {
                continue;
            };
            if d.state != TypedState::Waiting {
                continue;
            }
            let want = if n == 0 {
                reason
            } else {
                WaitReason::BehindEarlier
            };
            if d.wait_reason != Some(want) {
                d.wait_reason = Some(want);
                changed = true;
            }
        }
        changed
    }

    /// Move `id` from waiting to typing; `false` when it is no longer
    /// waiting (cancelled, failed).
    pub fn start_typing(&self, id: &str) -> bool {
        let mut inner = self.lock();
        match inner.deliveries.get_mut(id) {
            Some(d) if d.state == TypedState::Waiting => {
                d.state = TypedState::Typing;
                d.wait_reason = None;
                true
            }
            _ => false,
        }
    }

    /// Put a press the deck took up but typed nothing of back to waiting.
    pub fn back_to_waiting(&self, id: &str, reason: WaitReason) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.state == TypedState::Typing)
        {
            d.state = TypedState::Waiting;
            d.wait_reason = Some(reason);
        }
    }

    /// End `id` in `state` (with `fail` for [`TypedState::Failed`]).
    pub fn finish(&self, id: &str, state: TypedState, fail: Option<FailReason>) {
        let mut inner = self.lock();
        if let Some(d) = inner.deliveries.get_mut(id) {
            d.state = state;
            d.wait_reason = None;
            d.fail_reason = fail;
            if matches!(state, TypedState::Unconfirmed | TypedState::Delivered) {
                d.submitted_at.get_or_insert_with(std::time::Instant::now);
            }
        }
        Self::evict(&mut inner);
    }

    /// Cancel `id` while it waits: the cancelled delivery, or the refusal
    /// code ([`CODE_UNKNOWN_DELIVERY`], [`CODE_NOT_WAITING`]) with its
    /// current state and failure reason.
    #[allow(clippy::type_complexity)]
    pub fn cancel(
        &self,
        id: &str,
    ) -> Result<Delivery, (&'static str, Option<(TypedState, Option<FailReason>)>)> {
        let mut inner = self.lock();
        let Some(d) = inner.deliveries.get_mut(id) else {
            return Err((CODE_UNKNOWN_DELIVERY, None));
        };
        if d.state != TypedState::Waiting {
            return Err((CODE_NOT_WAITING, Some((d.state, d.fail_reason))));
        }
        d.state = TypedState::Cancelled;
        d.wait_reason = None;
        let copy = d.clone();
        Self::evict(&mut inner);
        drop(inner);
        self.wake.notify_one();
        Ok(copy)
    }

    /// Fail every waiting press of `agent_id` in `pane_id` with `reason`;
    /// with `only_view_not`, only the Fleet controls pressed in another view
    /// than that one. The ids failed.
    pub fn fail_waiting(
        &self,
        pane_id: &str,
        agent_id: &str,
        reason: FailReason,
        only_view_not: Option<&str>,
    ) -> Vec<String> {
        let mut inner = self.lock();
        let mut failed = Vec::new();
        for d in inner.deliveries.values_mut() {
            if d.pane_id != pane_id || d.agent_id != agent_id || d.state != TypedState::Waiting {
                continue;
            }
            if let Some(current) = only_view_not {
                match d.view_id.as_deref() {
                    Some(view) if view != current => {}
                    _ => continue,
                }
            }
            d.state = TypedState::Failed;
            d.wait_reason = None;
            d.fail_reason = Some(reason);
            failed.push(d.id.clone());
        }
        Self::evict(&mut inner);
        failed
    }

    /// The agent's prompt hook reported `prompt` as submitted by
    /// `agent_id`: a typed delivery to it whose text that is, typing or
    /// unconfirmed, is delivered. Whether one was. A native press's evidence
    /// is its integration's report instead, read from the inbox.
    pub fn note_prompt(&self, agent_id: &str, prompt: &str) -> bool {
        let mut inner = self.lock();
        let mut hit = false;
        for d in inner.deliveries.values_mut() {
            if d.agent_id == agent_id
                && d.route == Route::Typed
                && matches!(d.state, TypedState::Typing | TypedState::Unconfirmed)
                && crate::submitted_prompt::prompt_submission_matches(&d.text, prompt)
            {
                d.state = TypedState::Delivered;
                d.fail_reason = None;
                hit = true;
                break;
            }
        }
        hit
    }
}

/// The fingerprint a typed request id is remembered under: the press as it
/// arrived, so a repeat of the same press answers the first result and any
/// other press under the same id is refused.
pub fn fingerprint(press: &PressSource) -> String {
    serde_json::to_string(press).unwrap_or_default()
}

/// A refusal answer: nothing was queued or typed.
pub fn refused(request_id: &str, code: &str, message: impl Into<String>) -> TypedPressResult {
    TypedPressResult {
        request_id: request_id.to_string(),
        outcome: OUTCOME_REFUSED.to_string(),
        code: Some(code.to_string()),
        message: Some(message.into()),
        ..TypedPressResult::default()
    }
}

/// The answer for a press the deck took on the typed or the native route.
pub fn accepted_typed(request_id: &str, delivery: &Delivery) -> TypedPressResult {
    TypedPressResult {
        request_id: request_id.to_string(),
        outcome: OUTCOME_ACCEPTED.to_string(),
        delivery_id: Some(delivery.id.clone()),
        route: Some(delivery.route),
        state: Some(delivery.state),
        wait_reason: delivery.wait_reason,
        fail_reason: delivery.fail_reason,
        typed_text: Some(delivery.text.clone()),
        ..TypedPressResult::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::AgentType;
    use crate::fleet_view_store::{MESSAGE_MARKER, UPDATED_VIEW_LINE};

    fn idle_empty() -> AdmissionFacts {
        AdmissionFacts {
            status: StatusClass::Idle,
            composer: ComposerReading::ProvenEmpty,
            may_type: true,
            paste_open: false,
            behind_earlier: false,
        }
    }

    fn control(text: &str) -> PressSource {
        PressSource::FleetControl {
            dispatcher_pane_id: "p".into(),
            revision: 1,
            view_id: "v".into(),
            source_component_id: "go".into(),
            text: text.into(),
            values: BTreeMap::new(),
        }
    }

    fn message(text: &str) -> PressSource {
        PressSource::FleetMessage {
            dispatcher_pane_id: "p".into(),
            expected_agent_id: "a".into(),
            text: text.into(),
        }
    }

    fn card(text: Option<&str>) -> PressSource {
        PressSource::CardAction {
            pane_id: "p".into(),
            agent_id: "a".into(),
            action_id: "merge".into(),
            action_token: "t".into(),
            instance_id: "i".into(),
            confirm: false,
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn route_types_into_measured_agents_hands_to_integrations_and_posts_the_rest() {
        for agent in [
            AgentType::ClaudeCode,
            AgentType::Codex,
            AgentType::Antigravity,
        ] {
            assert_eq!(route_for(Some(agent.clone())), Route::Typed, "{agent:?}");
        }
        for agent in [AgentType::OpenCode, AgentType::Pi] {
            assert_eq!(route_for(Some(agent.clone())), Route::Native, "{agent:?}");
        }
        assert_eq!(route_for(Some(AgentType::Devin)), Route::Inbox);
        assert_eq!(route_for(Some(AgentType::None)), Route::Inbox);
        assert_eq!(route_for(None), Route::Inbox);
    }

    #[test]
    fn every_agent_with_doorbell_facts_is_typed_into() {
        for facts in &crate::doorbell_activation::AGENT_FACTS {
            assert_eq!(route_for(Some(facts.agent.clone())), Route::Typed);
        }
    }

    #[test]
    fn route_serialises_snake_case_and_an_unknown_route_decodes() {
        assert_eq!(serde_json::to_string(&Route::Native).unwrap(), "\"native\"");
        assert_eq!(
            serde_json::from_str::<Route>("\"carrier_pigeon\"").unwrap(),
            Route::Unknown
        );
    }

    #[test]
    fn admit_types_only_an_idle_agent_with_a_proved_empty_box() {
        assert_eq!(admit(&idle_empty()), Admission::Type);
        let wait = |f: AdmissionFacts| match admit(&f) {
            Admission::Wait(reason) => reason,
            Admission::Type => panic!("typed into {f:?}"),
        };
        let mut f = idle_empty();
        f.composer = ComposerReading::NotEmpty;
        assert_eq!(wait(f), WaitReason::InputNotEmpty);
        f.composer = ComposerReading::CannotCheck;
        assert_eq!(wait(f), WaitReason::CannotCheckInput);
        let mut f = idle_empty();
        f.paste_open = true;
        assert_eq!(wait(f), WaitReason::PasteOpen);
        let mut f = idle_empty();
        f.may_type = false;
        assert_eq!(wait(f), WaitReason::CannotType);
        let mut f = idle_empty();
        f.status = StatusClass::NotReady;
        assert_eq!(wait(f), WaitReason::AgentNotReady);
        f.status = StatusClass::Busy;
        assert_eq!(wait(f), WaitReason::AgentBusy);
        let mut f = idle_empty();
        f.behind_earlier = true;
        assert_eq!(wait(f), WaitReason::BehindEarlier);
    }

    /// Every combination of facts: `Type` exactly when every fact allows it,
    /// and otherwise the first reason in the documented order.
    #[test]
    fn admit_reports_the_first_reason_in_order_over_every_combination() {
        let statuses = [StatusClass::Idle, StatusClass::Busy, StatusClass::NotReady];
        let composers = [
            ComposerReading::ProvenEmpty,
            ComposerReading::NotEmpty,
            ComposerReading::CannotCheck,
        ];
        for status in statuses {
            for composer in composers {
                for bits in 0..8u8 {
                    let f = AdmissionFacts {
                        status,
                        composer,
                        may_type: bits & 1 != 0,
                        paste_open: bits & 2 != 0,
                        behind_earlier: bits & 4 != 0,
                    };
                    let expected = if f.behind_earlier {
                        Admission::Wait(WaitReason::BehindEarlier)
                    } else if status == StatusClass::Busy {
                        Admission::Wait(WaitReason::AgentBusy)
                    } else if status == StatusClass::NotReady {
                        Admission::Wait(WaitReason::AgentNotReady)
                    } else if !f.may_type {
                        Admission::Wait(WaitReason::CannotType)
                    } else if f.paste_open {
                        Admission::Wait(WaitReason::PasteOpen)
                    } else if composer == ComposerReading::NotEmpty {
                        Admission::Wait(WaitReason::InputNotEmpty)
                    } else if composer == ComposerReading::CannotCheck {
                        Admission::Wait(WaitReason::CannotCheckInput)
                    } else {
                        Admission::Type
                    };
                    assert_eq!(admit(&f), expected, "{f:?}");
                }
            }
        }
    }

    #[test]
    fn fleet_text_gets_the_updated_view_line_and_no_marker() {
        for press in [control("Merge #41"), message("Merge #41")] {
            let typed = typed_text(&press, "Merge #41\nthen tag");
            assert_eq!(typed, format!("Merge #41\nthen tag\n{UPDATED_VIEW_LINE}"));
            assert!(!typed.contains(MESSAGE_MARKER), "{typed}");
        }
    }

    #[test]
    fn card_text_is_typed_as_shown() {
        assert_eq!(typed_text(&card(None), "Merge it"), "Merge it");
        assert_eq!(typed_text(&card(Some("yes")), "yes"), "yes");
    }

    #[test]
    fn who_wrote_a_press() {
        assert_eq!(author_of(&message("x")), TextAuthor::User);
        assert_eq!(author_of(&card(Some("x"))), TextAuthor::User);
        assert_eq!(author_of(&control("x")), TextAuthor::Agent);
        assert_eq!(author_of(&card(None)), TextAuthor::Agent);
    }

    #[test]
    fn agent_text_may_not_start_with_a_command_leader_after_whitespace() {
        for text in ["/prd-next", "!gh pr merge 41", "# note", "  \n\t/x", "!"] {
            assert!(leading_command(text).is_some(), "{text:?}");
            let reason = agent_text_refusal("action \"go\"'s prompt", text).unwrap();
            assert!(
                reason.starts_with("action \"go\"'s prompt starts with `"),
                "{reason}"
            );
            assert!(
                press_text_refusal(TextAuthor::Agent, text).is_some(),
                "{text:?}"
            );
        }
        for text in ["Merge #41", "Run /prd-next", "a!b", "", "   ", "-/x"] {
            assert_eq!(leading_command(text), None, "{text:?}");
            assert_eq!(agent_text_refusal("x", text), None, "{text:?}");
        }
    }

    #[test]
    fn user_text_is_never_refused_whatever_it_starts_with() {
        for text in ["/prd-next", "!ls", "# keep this", "plain"] {
            assert_eq!(press_text_refusal(TextAuthor::User, text), None, "{text:?}");
        }
    }
    #[test]
    fn the_store_queues_per_generation_in_order_and_refuses_past_the_cap() {
        let store = TypedDeliveryStore::default();
        let first = store.enqueue("p", "1", "one".into(), None).unwrap();
        assert_eq!(first.state, TypedState::Waiting);
        assert!(first.id.starts_with("t-"), "{}", first.id);
        let second = store.enqueue("p", "1", "two".into(), None).unwrap();
        assert_eq!(second.wait_reason, Some(WaitReason::BehindEarlier));
        // Another generation in the same pane has its own queue.
        assert!(store.enqueue("p", "2", "other".into(), None).is_ok());
        assert!(store.set_waiting("p", "1", WaitReason::InputNotEmpty));
        let open = store.open_of("p", "1");
        assert_eq!(open.len(), 2);
        assert_eq!(open[0].id, first.id);
        assert_eq!(open[0].wait_reason, Some(WaitReason::InputNotEmpty));
        assert_eq!(open[1].wait_reason, Some(WaitReason::BehindEarlier));
        assert!(
            !store.set_waiting("p", "1", WaitReason::InputNotEmpty),
            "unchanged"
        );
        for n in 2..MAX_WAITING_PER_AGENT {
            store.enqueue("p", "1", format!("n{n}"), None).unwrap();
        }
        assert_eq!(
            store.enqueue("p", "1", "too many".into(), None),
            Err(CODE_QUEUE_FULL)
        );
        assert_eq!(
            store.open_generations(),
            vec![
                ("p".to_string(), "1".to_string()),
                ("p".to_string(), "2".to_string())
            ]
        );
    }

    #[test]
    fn a_press_is_cancelled_only_while_it_waits() {
        let store = TypedDeliveryStore::default();
        let d = store.enqueue("p", "1", "x".into(), None).unwrap();
        assert_eq!(store.cancel(&d.id).unwrap().state, TypedState::Cancelled);
        assert_eq!(store.cancel(&d.id).unwrap_err().0, CODE_NOT_WAITING);
        assert_eq!(store.cancel("t-none").unwrap_err().0, CODE_UNKNOWN_DELIVERY);
        let typing = store.enqueue("p", "1", "y".into(), None).unwrap();
        assert!(store.start_typing(&typing.id));
        assert!(!store.start_typing(&typing.id), "typed once");
        assert_eq!(store.cancel(&typing.id).unwrap_err().0, CODE_NOT_WAITING);
        assert!(!store.has_open("p", "2"));
        assert!(store.has_open("p", "1"));
        store.finish(&typing.id, TypedState::Unconfirmed, None);
        assert!(!store.has_open("p", "1"));
    }

    #[test]
    fn a_generation_gone_or_a_newer_view_fails_only_the_waiting_presses_it_names() {
        let store = TypedDeliveryStore::default();
        let old_view = store
            .enqueue("p", "1", "a".into(), Some("v1".into()))
            .unwrap();
        let this_view = store
            .enqueue("p", "1", "b".into(), Some("v2".into()))
            .unwrap();
        let message = store.enqueue("p", "1", "c".into(), None).unwrap();
        assert_eq!(
            store.fail_waiting("p", "1", FailReason::ViewReplaced, Some("v2")),
            vec![old_view.id.clone()]
        );
        let failed = store.get(&old_view.id).unwrap();
        assert_eq!(failed.state, TypedState::Failed);
        assert_eq!(failed.ledger().fail_reason, Some(FailReason::ViewReplaced));
        assert_eq!(legacy_state(failed.state), "not_delivered");
        let mut gone = store.fail_waiting("p", "1", FailReason::AgentGone, None);
        gone.sort();
        let mut expected = vec![this_view.id, message.id];
        expected.sort();
        assert_eq!(gone, expected);
        assert!(store.open_generations().is_empty());
    }

    #[test]
    fn the_prompt_hook_delivers_the_typed_press_whose_text_it_reports() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue("p", "1", "Merge it\nthen report".into(), None)
            .unwrap();
        assert!(
            !store.note_prompt("1", "Merge it\nthen report"),
            "not typed yet"
        );
        assert!(store.start_typing(&d.id));
        store.finish(&d.id, TypedState::Unconfirmed, None);
        assert!(
            !store.note_prompt("2", "Merge it\nthen report"),
            "another agent"
        );
        assert!(!store.note_prompt("1", "something else"));
        assert!(store.note_prompt("1", "Merge it\nthen report"));
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Delivered);
    }

    #[test]
    fn a_request_id_answers_its_first_press_and_refuses_another() {
        let store = TypedDeliveryStore::default();
        assert!(store.recall("r", "press-a").is_none());
        let result = TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_ACCEPTED.into(),
            delivery_id: Some("t-1".into()),
            ..TypedPressResult::default()
        };
        store.remember("r", "press-a".into(), result.clone());
        assert_eq!(store.recall("r", "press-a"), Some(Ok(result)));
        assert_eq!(store.recall("r", "press-b"), Some(Err(())));
    }

    #[test]
    fn the_ledger_fields_are_absent_for_an_inbox_press_and_read_back() {
        let none = serde_json::to_value(TypedLedger::default()).unwrap();
        assert_eq!(none, serde_json::json!({}));
        let inbox = serde_json::to_value(TypedLedger::inbox()).unwrap();
        assert_eq!(inbox, serde_json::json!({"route": "inbox"}));
    }

    fn post() -> NativePost {
        NativePost {
            reason: "fleet_control",
            subject: "fleet control: b".into(),
            untrusted: false,
        }
    }

    #[test]
    fn a_native_press_queues_on_its_route_and_its_ledger_says_so() {
        let store = TypedDeliveryStore::default();
        let typed = store.enqueue("p", "a", "first".into(), None).unwrap();
        let native = store
            .enqueue_native("p", "a", "second".into(), None, post())
            .unwrap();
        assert_eq!(typed.route, Route::Typed);
        assert_eq!(native.route, Route::Native);
        assert_eq!(native.ledger().route, Some(Route::Native));
        assert_eq!(native.wait_reason, Some(WaitReason::BehindEarlier));
        assert_eq!(accepted_typed("r", &native).route, Some(Route::Native));
        let open: Vec<String> = store.open_of("p", "a").into_iter().map(|d| d.id).collect();
        assert_eq!(open, vec![typed.id, native.id], "one FIFO for both routes");
    }

    #[test]
    fn a_handed_native_press_holds_no_doorbell_and_is_not_cancellable() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi".into(), None, post())
            .unwrap();
        assert!(
            store.has_open("p", "a"),
            "a waiting native press holds the doorbell"
        );
        assert!(store.start_typing(&d.id));
        store.hand_native(&d.id, "m-1".into());
        let handed = store.get(&d.id).unwrap();
        assert!(handed.handed_native());
        assert_eq!(handed.inbox_id.as_deref(), Some("m-1"));
        assert!(
            !store.has_open("p", "a"),
            "once handed over it is the inbox's message"
        );
        assert_eq!(
            store.cancel(&d.id).unwrap_err().0,
            CODE_NOT_WAITING,
            "a press handed over is not withdrawn"
        );
    }

    #[test]
    fn a_taken_native_press_is_delivered_and_gates_the_next_until_the_epoch_moves() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi".into(), None, post())
            .unwrap();
        assert_eq!(store.native_gate("p", "a"), None);
        assert!(store.start_typing(&d.id));
        store.hand_native(&d.id, "m-1".into());
        store.native_taken(&d.id, 7);
        let taken = store.get(&d.id).unwrap();
        assert_eq!(taken.state, TypedState::Delivered);
        assert_eq!(taken.ledger().typed_state, Some(TypedState::Delivered));
        assert_eq!(store.native_gate("p", "a"), Some(7));
        assert!(store.open_of("p", "a").is_empty());
    }

    #[test]
    fn the_prompt_hook_delivers_typed_presses_only() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi there".into(), None, post())
            .unwrap();
        assert!(store.start_typing(&d.id));
        assert!(!store.note_prompt("a", "hi there"));
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Typing);
    }

    /// Scenario: read a typed card press's answers as a card client does. An accepted press reads as `sent` with the delivery id; a refusal keeps the card path's own code; a refusal because the action sends no text (a close) is told apart, and so is a batch whose entries were all refused for it with none delivered (issue #2620).
    #[test]
    fn typed_delivery_a_card_client_reads_a_typed_answer_as_the_card_verb_s() {
        use crate::agent_cards::{
            BATCH_DELIVERED, BATCH_FAILED, CODE_CLIENT_SIDE_ACTION, CardBatchOutcome,
            CardBatchResult,
        };
        let accepted = TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_ACCEPTED.into(),
            delivery_id: Some("t-1".into()),
            message: Some("checkout-retry".into()),
            ..TypedPressResult::default()
        };
        let card = typed_card_result(&accepted);
        assert_eq!(card.outcome, "sent");
        assert_eq!(card.message_id.as_deref(), Some("t-1"));
        assert!(!sends_no_text(&accepted));
        let stale = TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_REFUSED.into(),
            code: Some(CODE_CARD_REFUSED.into()),
            message: Some("stale_action: the action changed".into()),
            ..TypedPressResult::default()
        };
        let card = typed_card_result(&stale);
        assert_eq!(card.code.as_deref(), Some("stale_action"));
        assert_eq!(card.message.as_deref(), Some("the action changed"));
        assert!(!sends_no_text(&stale));
        let close = TypedPressResult {
            message: Some(format!("{CODE_CLIENT_SIDE_ACTION}: Close sends no text")),
            ..stale
        };
        assert!(sends_no_text(&close));
        let entry = |outcome: &str, code: &str, message: &str| CardBatchOutcome {
            outcome: outcome.into(),
            code: Some(code.into()),
            message: Some(message.into()),
            ..CardBatchOutcome::default()
        };
        let client_side = format!("{CODE_CLIENT_SIDE_ACTION}: Close sends no text");
        let closes = CardBatchResult {
            request_id: "b".into(),
            entries: vec![
                entry(BATCH_FAILED, CODE_CARD_REFUSED, "stale_action: changed"),
                entry(BATCH_FAILED, CODE_CARD_REFUSED, &client_side),
            ],
        };
        assert!(typed_batch_sends_no_text(&closes));
        let mixed = CardBatchResult {
            entries: vec![
                entry(BATCH_DELIVERED, "", ""),
                entry(BATCH_FAILED, CODE_CARD_REFUSED, &client_side),
            ],
            ..closes
        };
        assert!(!typed_batch_sends_no_text(&mixed));
    }
}
