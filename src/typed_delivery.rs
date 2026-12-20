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

/// Issue #2736: how long the oldest press of an agent generation may wait
/// because the deck can't check that its input box is empty
/// ([`WaitReason::CannotCheckInput`]) before the deck posts it to the
/// agent's inbox instead, as the inbox verb it replaces would have
/// ([`TypedDeliveryStore::sent_to_inbox`]). The doorbell's wake-stall bound
/// ([`crate::doorbell::DEFAULT_WAKE_STALL_AFTER`]): long enough for the
/// composer probe's quick rechecks and its first backoff retry, so a box
/// the deck can still check is typed into, and short enough that a press
/// whose box it cannot check does not sit on a line nobody can act on. A
/// draft the deck read in the box ([`WaitReason::InputNotEmpty`]) never
/// starts this clock: it holds the press for as long as it is there.
pub const CANNOT_CHECK_INBOX_AFTER: std::time::Duration = std::time::Duration::from_secs(120);

/// Issue #2736: the daemon's environment variable that replaces
/// [`CANNOT_CHECK_INBOX_AFTER`], in milliseconds, the way
/// [`crate::doorbell::ENV_WAKE_STALL_AFTER_MS`] replaces the doorbell's
/// wake-stall bound, so an end-to-end test can watch the inbox fallback
/// without waiting two minutes. Zero or a value that is not a number is
/// ignored.
pub const ENV_CANNOT_CHECK_INBOX_AFTER_MS: &str =
    "DOT_AGENT_DECK_TYPED_CANNOT_CHECK_INBOX_AFTER_MS";

/// [`CANNOT_CHECK_INBOX_AFTER`], or what [`ENV_CANNOT_CHECK_INBOX_AFTER_MS`]
/// says, read once per process.
pub fn cannot_check_inbox_after() -> std::time::Duration {
    static AFTER: std::sync::OnceLock<std::time::Duration> = std::sync::OnceLock::new();
    *AFTER.get_or_init(|| {
        cannot_check_inbox_after_from(std::env::var(ENV_CANNOT_CHECK_INBOX_AFTER_MS).ok())
    })
}

/// [`cannot_check_inbox_after`] for the environment value `raw`.
fn cannot_check_inbox_after_from(raw: Option<String>) -> std::time::Duration {
    match raw.and_then(|raw| raw.trim().parse::<u64>().ok()) {
        Some(ms) if ms > 0 => std::time::Duration::from_millis(ms),
        _ => CANNOT_CHECK_INBOX_AFTER,
    }
}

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
/// Issue #2620 (review D1): a status lookup named a request id the deck
/// holds no answer for: it never took that press, or it has forgotten it.
pub const CODE_UNKNOWN_REQUEST: &str = "unknown_request";

/// `TypedPressResult::outcome` when the deck took the press.
pub const OUTCOME_ACCEPTED: &str = "accepted";
/// `TypedPressResult::outcome` when the deck refused it; nothing was typed.
pub const OUTCOME_REFUSED: &str = "refused";
/// Issue #2620 (review D1): `TypedPressResult::outcome` of a status lookup
/// whose request id the deck holds no answer for
/// ([`CODE_UNKNOWN_REQUEST`]). The lookup itself typed and queued nothing.
pub const OUTCOME_UNKNOWN: &str = "unknown";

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

/// Issue #2620 (ruling 1): why a press took the inbox route rather than
/// being typed or handed to the agent's integration, so the view can say so.
/// Additive and optional on the answer and the ledgers: a client that does
/// not know it reads the inbox route as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxReason {
    /// The agent (Devin, or one the deck cannot identify) has no signal the
    /// deck can read to prove its input box empty, and no integration that
    /// submits a message as the user's.
    NoInputSignal,
    /// An OpenCode or Pi agent whose deck integration predates presses
    /// arriving as the user's message: it was started with an earlier
    /// deck's OpenCode plugin or Pi extension. Restarting it from the deck
    /// updates the integration.
    IntegrationOutdated,
    /// An OpenCode or Pi agent whose deck integration has not connected to
    /// the deck (yet).
    IntegrationNotConnected,
    /// An agent the deck types into, but whose start-up screen it did not
    /// recognise, so it will not type into this one.
    ScreenNotRecognised,
    /// Issue #2736: a typed press waited [`CANNOT_CHECK_INBOX_AFTER`]
    /// because the deck could not check that the agent's input box was
    /// empty, so the deck posted it to the agent's inbox instead.
    CannotCheckInput,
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
    /// On the inbox route, why the press was not typed or handed to the
    /// agent's integration. Issue #2736: also
    /// [`InboxReason::CannotCheckInput`] beside [`Route::Typed`] while the
    /// deck is posting a typed press to the agent's inbox (its state
    /// [`TypedState::Typing`]), because it could not check the input box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_reason: Option<InboxReason>,
    /// The typed route's state as the answer leaves the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<TypedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_reason: Option<WaitReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_reason: Option<FailReason>,
    /// Exactly what is typed: the shown text, and for Fleet the press's or
    /// the message's own line after one newline ([`typed_text`]).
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
    /// found it empty; or (issue #2620) the screen shows text in the ready
    /// box that a check of the box itself found is not input, with nothing
    /// typed since (Claude Code's dim next-prompt suggestion).
    ProvenEmpty,
    /// The box shows text no check has found is not input, or something was
    /// typed since it was last known empty and no check has found it empty
    /// since.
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

/// The exact text a press of something on a page types, or a message to a
/// dispatcher with one, from what its source shows: the text, one newline and
/// [`crate::fleet_view_store::PRESS_VIEW_LINE`] or
/// [`crate::fleet_view_store::MESSAGE_VIEW_LINE`]; a card action's text as it
/// is. No marker, no token, nothing the user was not shown. A Fleet press or
/// message the deck accepts gets the line that fits the view it holds
/// ([`crate::fleet_view_store::ViewLine::under`]).
pub fn typed_text(press: &PressSource, shown: &str) -> String {
    use crate::fleet_view_store::ViewLine;
    match press {
        PressSource::FleetControl { .. } => ViewLine::PressPage.under(shown),
        PressSource::FleetMessage { .. } => ViewLine::MessagePage.under(shown),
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

/// Issue #2620 (audit A1): why `text`, which a press would send as the
/// user's turn, may not be sent because it does not show as itself, naming
/// `what`, or `None` when it does. Fleet's visibility rule
/// ([`crate::fleet_view::first_forbidden_char`]): no control character but a
/// tab or a line break, no text-direction or line-separator character, and
/// no invisible one (Unicode tags, default-ignorable characters), with a
/// joiner accepted only inside a word or an emoji sequence and a variation
/// selector only after what it styles. A user who presses a button sees its
/// text; text that hides characters, or reorders what is shown, would send
/// something other than what the user saw.
pub fn invisible_text_refusal(what: &str, text: &str) -> Option<String> {
    crate::fleet_view::first_forbidden_char(text).map(|c| {
        format!(
            "{what} {}; text sent as the user's turn must show as itself, so it may hold no control, text-direction or invisible character",
            crate::fleet_view::forbidden_char_named(c)
        )
    })
}

/// Issue #2620 (audit S2C-2): a card's prompt as a press types it, settled
/// where the card is drawn so the review, the hover, the batch quotation,
/// the delivery history and the typed payload are one string: line breaks
/// other than LF become LF ([`crate::pane_input::normalize_line_breaks`])
/// and trailing line breaks, spaces and tabs go, as
/// [`crate::agent_pty::press_paste`] would otherwise drop them only after the
/// user reviewed the text.
pub fn settled_card_text(text: &str) -> String {
    crate::submitted_prompt::normalize_for_match(&crate::pane_input::normalize_line_breaks(text))
        .to_string()
}

/// The press-time check on the text a press would deliver, on every route:
/// `None` when it may be delivered, or the [`CODE_TEXT_INVALID`] reason. Any
/// text that does not show as itself is refused
/// ([`invisible_text_refusal`]); agent-written text is refused too when
/// [`agent_text_refusal`] refuses it. User-written text may start with
/// anything.
pub fn press_text_refusal(author: TextAuthor, text: &str) -> Option<String> {
    let what = "the text this control sends";
    invisible_text_refusal(what, text).or_else(|| match author {
        TextAuthor::User => None,
        TextAuthor::Agent => agent_text_refusal(what, text),
    })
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
    /// On the inbox route, why ([`InboxReason`]). Issue #2736: also
    /// [`InboxReason::CannotCheckInput`] beside [`Route::Typed`] while the
    /// deck is posting a typed press to the agent's inbox (its state
    /// [`TypedState::Typing`]), because it could not check the input box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_reason: Option<InboxReason>,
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
    /// The fields of a press on the inbox route: the route, and why.
    pub fn inbox(reason: Option<InboxReason>) -> Self {
        TypedLedger {
            route: Some(Route::Inbox),
            inbox_reason: reason,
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

/// Issue #2620 (`fleet-view/typed/017`): how long a generation's next press
/// waits for the turn its latest press should have started, when the agent
/// reports no turn at all, before the deck takes it that the submission
/// started none and lets the next press go.
///
/// The gate is set only once the deck has evidence the press was consumed
/// (its input box read empty after the deck's Enter, or the integration's
/// receipt for a native press), so what is missing is only the agent's busy
/// report. Some submissions never produce one: a local command such as
/// Claude Code's `/cost` runs without an agent turn, and a hook report can
/// be lost. Without a bound the generation would take no press again.
///
/// 10 s is the window [`SUBMIT_CONFIRM_WAIT`] already gives a typed press's
/// evidence and the doorbell gives a native wake-up
/// ([`crate::doorbell::DEFAULT_ARM_GRACE`]): an agent that starts a turn
/// reports it as the turn begins, from its prompt hook, so a report that has
/// not come in that long is taken as no turn.
///
/// That is an accepted trade (ruling 9), and its cost is real: the deck
/// cannot tell a submission that started no turn from a turn whose busy
/// report is more than about 10 s late, or lost, so in that case the next
/// press can be typed or handed over into the turn that is running. Nothing
/// later catches it: the admission re-check at the writer reads the same
/// hook status, which still says idle until the busy report lands, and on
/// the native route OpenCode's plugin only serialises its own calls (OpenCode
/// may fold queued user messages into one turn), while Pi queues the message
/// as a follow-up.
pub const TURN_START_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// Issue #2620 (reviews R2, R3, R7): what a generation's latest press is
/// measured against to tell whether the turn it started is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnMark {
    /// A pane event epoch ([`crate::state::AppState::pane_event_epoch`]):
    /// a typed press's admission, which still held at its Enter, or a native
    /// press's hand-over when no approval of its submission was recorded.
    /// The turn started once the agent was seen busy after it.
    Epoch(u64),
    /// When the agent's integration was approved to submit a native press
    /// ([`crate::inbox_hub::InboxHub::verbatim_approved_at`]): the
    /// submission follows it, so a turn seen before it (between the post
    /// and the submission) is not the press's (review R7). The turn started
    /// once the agent was seen busy after it.
    At(std::time::Instant),
}

/// Issue #2620: one generation's one-press-per-turn gate: what its latest
/// press is measured against, and when the deck set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnGate {
    pub mark: TurnMark,
    pub since: std::time::Instant,
}

impl TurnGate {
    /// Whether the generation is still waiting for the turn its latest press
    /// started, given when and at what epoch its agent was last seen busy
    /// ([`crate::state::AppState::agent_busy_epoch`],
    /// [`crate::state::AppState::agent_busy_at`]): no busy report after the
    /// mark, and less than [`TURN_START_GRACE`] since the gate was set.
    pub fn unfinished(
        &self,
        busy_epoch: u64,
        busy_at: Option<std::time::Instant>,
        now: std::time::Instant,
    ) -> bool {
        let started = match self.mark {
            TurnMark::Epoch(epoch) => busy_epoch > epoch,
            TurnMark::At(at) => busy_at.is_some_and(|busy| busy > at),
        };
        !started && now.saturating_duration_since(self.since) < TURN_START_GRACE
    }
}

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

/// Issue #2736: what a press on the typed route is posted to its agent's
/// inbox as if the deck can't check its input box for
/// [`CANNOT_CHECK_INBOX_AFTER`]: exactly what the inbox verb it replaces
/// posts, its reason, subject and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxPost {
    pub reason: &'static str,
    pub subject: String,
    pub body: String,
}

/// Issue #2736 (third review, auditor B1, reviewer S3): how far an
/// [`InboxClaim`] got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClaimPhase {
    /// Claimed; the inbox has not been asked to take the post.
    Claimed,
    /// The inbox is being asked to take the post, with no answer yet.
    Posting,
    /// The inbox took the post as this message.
    Posted(String),
    /// Ended by its holder ([`InboxClaim::refused`]).
    Settled,
}

/// Issue #2736 (third review, auditor B1, reviewer S3): typed press `id`,
/// claimed to be posted to its agent's inbox
/// ([`TypedDeliveryStore::claim_inbox_post`]). The claim is owned: however
/// its holder ends, it settles the press by how far the post got, so no
/// claimed press is left typing with nothing to finish it.
///
/// - Ended before the inbox was asked ([`Self::posting`] not called): the
///   press waits again, due at once, and nothing was posted.
/// - Ended while the inbox was taking the post in, with no answer: the
///   post may have gone in, so the press ends unconfirmed
///   ([`TypedDeliveryStore::inbox_claim_uncertain`]): never posted again on
///   its own, never read as unsent, and read on the inbox route
///   ([`Delivery::ledger`]). Fourth review (auditor S1): only a panic inside
///   the insertion itself ends here, since the id is recorded as soon as the
///   message is in, before any file work.
/// - Ended once the inbox took it ([`Self::accepted`]): the press ends on
///   the inbox route with that message's id
///   ([`TypedDeliveryStore::sent_to_inbox`]).
///
/// Each step is a no-op once the press is no longer claimed, so a claim
/// settled by other means is left as it is.
#[must_use = "a claim dropped before its post returns the press to waiting"]
#[derive(Debug)]
pub struct InboxClaim<'a> {
    store: &'a TypedDeliveryStore,
    id: String,
    /// The can't-check clock the press had when it was claimed.
    since: Option<std::time::Instant>,
    post: InboxPost,
    phase: ClaimPhase,
}

impl InboxClaim<'_> {
    /// What the press is posted as.
    pub fn post(&self) -> &InboxPost {
        &self.post
    }

    /// The inbox is about to take the post in: from now until
    /// [`Self::accepted`] or [`Self::refused`], an end cannot tell whether it
    /// went in. Call it right before the insertion, and [`Self::accepted`]
    /// right after it, before any other work.
    pub fn posting(&mut self) {
        self.phase = ClaimPhase::Posting;
    }

    /// The inbox took the post as `inbox_id`. Recorded before anything else
    /// is done, so the press ends on the inbox route with this id however
    /// the claim ends from now on.
    pub fn accepted(&mut self, inbox_id: String) {
        self.phase = ClaimPhase::Posted(inbox_id);
    }

    /// The inbox refused the post: the press ends failed with `reason`.
    pub fn refused(mut self, reason: FailReason) -> bool {
        self.phase = ClaimPhase::Settled;
        self.store.fail_inbox_claim(&self.id, reason)
    }
}

impl Drop for InboxClaim<'_> {
    fn drop(&mut self) {
        match std::mem::replace(&mut self.phase, ClaimPhase::Settled) {
            ClaimPhase::Claimed => {
                self.store.release_inbox_claim(&self.id, self.since);
            }
            ClaimPhase::Posting => {
                self.store.inbox_claim_uncertain(&self.id);
            }
            ClaimPhase::Posted(inbox_id) => {
                self.store.sent_to_inbox(&self.id, inbox_id);
            }
            ClaimPhase::Settled => {}
        }
    }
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
    /// When the deck pressed Enter after the text, for the submit evidence:
    /// on the typed route, set right before the Enter is queued
    /// ([`TypedDeliveryStore::enter_queued`]), so a prompt hook read before
    /// it cannot be this press's ([`TypedDeliveryStore::note_prompt`]).
    pub submitted_at: Option<std::time::Instant>,
    /// [`Route::Typed`] or [`Route::Native`].
    pub route: Route,
    /// On the native route, what the press is posted as.
    pub native: Option<NativePost>,
    /// On the native route, the inbox message it was handed over as.
    pub inbox_id: Option<String>,
    /// Issue #2620 (review R2): on the native route, the pane event epoch
    /// when it was handed over, with the agent idle. Once the agent takes
    /// it, the generation's next press waits for the agent to be seen busy
    /// after this epoch and idle again ([`TypedDeliveryStore::turn_gate`]).
    pub turn_epoch: Option<u64>,
    /// Issue #2736: on the typed route, what it is posted to the agent's
    /// inbox as should the deck not manage to check the input box
    /// ([`TypedDeliveryStore::set_inbox_post`]).
    pub inbox_post: Option<InboxPost>,
    /// Issue #2736: since when this press has waited, without a break, as
    /// the oldest of its generation because the deck can't check the box
    /// ([`WaitReason::CannotCheckInput`]).
    pub cannot_check_since: Option<std::time::Instant>,
    /// Issue #2736 (second review, auditor B1): the deck claimed this press
    /// to post it to the agent's inbox ([`TypedDeliveryStore::claim_inbox_post`]):
    /// it reads [`TypedState::Typing`] until the post ends it either way, so
    /// a cancel and every waiting-only change refuse it meanwhile. Third
    /// review (auditor S2): its ledger names the inbox handoff
    /// ([`InboxReason::CannotCheckInput`] beside the typing state) rather
    /// than reading as typed into the box. A press whose post ended
    /// uncertain ([`TypedDeliveryStore::inbox_claim_uncertain`]) keeps the
    /// mark and reads on the inbox route ([`Self::inbox_uncertain`]).
    pub inbox_claimed: bool,
}

impl Delivery {
    /// The ledger fields this delivery shows.
    pub fn ledger(&self) -> TypedLedger {
        if self.route == Route::Inbox || self.inbox_uncertain() {
            // Issue #2736: posted to the inbox once the deck could not check
            // the box; the inbox's state is what the ledger shows now.
            // Fourth review (auditor B1): so is a press whose post ended
            // without an answer, with no typed state: beside the legacy
            // `uncertain` it reads as an inbox delivery not confirmed, to
            // every client, and never as text typed into the pane.
            return TypedLedger::inbox(Some(InboxReason::CannotCheckInput));
        }
        TypedLedger {
            route: Some(self.route),
            // Issue #2736 (third review, auditor S2): claimed to be posted
            // to the inbox, so not being typed into the box. Additive: a
            // client that does not read it shows the typing state's words.
            inbox_reason: self.inbox_claimed.then_some(InboxReason::CannotCheckInput),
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

    /// Issue #2736: claimed to be posted to the inbox and not yet ended
    /// ([`TypedDeliveryStore::claim_inbox_post`]).
    pub fn claimed_for_inbox(&self) -> bool {
        self.inbox_claimed && self.route == Route::Typed && self.state == TypedState::Typing
    }

    /// Issue #2736 (fourth review, auditor B1 and S3): its post to the
    /// inbox ended without an answer
    /// ([`TypedDeliveryStore::inbox_claim_uncertain`]): it may be in the
    /// agent's inbox.
    pub fn inbox_uncertain(&self) -> bool {
        self.inbox_claimed && self.route == Route::Typed && self.state == TypedState::Unconfirmed
    }

    /// A native press handed over and not yet taken: it waits on the inbox,
    /// not on the deck.
    pub fn handed_native(&self) -> bool {
        self.route == Route::Native && self.state == TypedState::Typing
    }
}

/// Issue #2620 (review R1): one request id a verb was given, from the moment
/// a caller reserved it ([`TypedDeliveryStore::claim_press`]) to the end of
/// its memory.
enum RequestEntry<T> {
    /// A caller is acting on it now: a caller with the same fingerprint waits
    /// for `done` and shares its answer; one with another is refused.
    InFlight {
        fingerprint: String,
        token: u64,
        done: tokio::sync::watch::Receiver<Option<T>>,
    },
    /// Answered, and remembered until [`crate::fleet_view_store::REQUEST_ID_MEMORY`]
    /// passes.
    Done {
        fingerprint: String,
        result: T,
        at: std::time::Instant,
    },
}

/// The request ids of one verb, reserved before anything is done for them.
struct RequestTable<T> {
    entries: std::collections::HashMap<String, RequestEntry<T>>,
}

impl<T> Default for RequestTable<T> {
    fn default() -> Self {
        RequestTable {
            entries: std::collections::HashMap::new(),
        }
    }
}

impl<T> RequestTable<T> {
    /// Forget the answers older than the memory. An id in flight is never
    /// forgotten, and no answer still within the memory is: a lookup, a
    /// repeat or a conflicting reuse of a remembered id reads it as it is
    /// (review R6).
    fn expire(&mut self, now: std::time::Instant) {
        self.entries.retain(|_, entry| match entry {
            RequestEntry::Done { at, .. } => {
                now.saturating_duration_since(*at) < crate::fleet_view_store::REQUEST_ID_MEMORY
            }
            RequestEntry::InFlight { .. } => true,
        });
    }

    /// Make room for one new id: while the table is at its cap, forget the
    /// oldest answer. Called only right before a genuinely new id is
    /// reserved, never for an id the table already holds (review R6), so
    /// retrying the oldest remembered id cannot evict its own answer. An id
    /// in flight is never forgotten.
    fn make_room(&mut self) {
        while self.entries.len() >= MAX_REMEMBERED_REQUESTS {
            let oldest = self
                .entries
                .iter()
                .filter_map(|(id, entry)| match entry {
                    RequestEntry::Done { at, .. } => Some((id.clone(), *at)),
                    RequestEntry::InFlight { .. } => None,
                })
                .min_by_key(|(_, at)| *at)
                .map(|(id, _)| id);
            let Some(oldest) = oldest else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn in_flight_is(&self, request_id: &str, token: u64) -> bool {
        matches!(
            self.entries.get(request_id),
            Some(RequestEntry::InFlight { token: t, .. }) if *t == token
        )
    }
}

/// What reserving a request id answered ([`TypedDeliveryStore::claim_press`],
/// [`TypedDeliveryStore::claim_batch`]).
#[must_use]
pub enum Claim<'a, T: Clone> {
    /// The id is new, and is now this caller's: act on it, then
    /// [`Reservation::complete`]. Until then every other caller of the same
    /// id waits for, and shares, this caller's answer.
    Run(Reservation<'a, T>),
    /// The same request was answered, by an earlier caller or a concurrent
    /// one this caller waited for: its answer, and nothing to do.
    Answer(T),
    /// The id was used, or is in use, for a different request.
    Conflict,
}

/// A request id one caller reserved. Completing it answers every caller
/// waiting on it; dropping it uncompleted (the caller went away) frees the
/// id, and a waiting caller reserves it again.
pub struct Reservation<'a, T: Clone> {
    store: &'a TypedDeliveryStore,
    table: fn(&mut StoreInner) -> &mut RequestTable<T>,
    request_id: String,
    fingerprint: String,
    token: u64,
    sender: Option<tokio::sync::watch::Sender<Option<T>>>,
}

impl<T: Clone> Reservation<'_, T> {
    /// Answer the request with `result`. With `keep`, a later repeat of the
    /// same request is answered `result` too (while the memory keeps it);
    /// without, the id is free again once the callers waiting now have
    /// `result` (a refused press may be retried under its id).
    pub fn complete(mut self, result: T, keep: bool) {
        let sender = self.sender.take();
        {
            let mut inner = self.store.lock();
            let table = (self.table)(&mut inner);
            if table.in_flight_is(&self.request_id, self.token) {
                if keep {
                    table.entries.insert(
                        self.request_id.clone(),
                        RequestEntry::Done {
                            fingerprint: std::mem::take(&mut self.fingerprint),
                            result: result.clone(),
                            at: std::time::Instant::now(),
                        },
                    );
                } else {
                    table.entries.remove(&self.request_id);
                }
            }
        }
        if let Some(sender) = sender {
            let _ = sender.send(Some(result));
        }
    }
}

impl<T: Clone> Drop for Reservation<'_, T> {
    fn drop(&mut self) {
        if self.sender.is_none() {
            return;
        }
        let mut inner = self.store.lock();
        let table = (self.table)(&mut inner);
        if table.in_flight_is(&self.request_id, self.token) {
            table.entries.remove(&self.request_id);
        }
        drop(inner);
        // Dropping the sender wakes the waiting callers, which reserve again.
        self.sender.take();
    }
}

#[derive(Default)]
struct StoreInner {
    deliveries: std::collections::HashMap<String, Delivery>,
    /// Every delivery id, oldest first: the FIFO order of each generation's
    /// queue, and the eviction order of ended ones.
    order: std::collections::VecDeque<String>,
    /// `typed-press` request ids (review R1: reserved before any effect).
    requests: RequestTable<TypedPressResult>,
    /// Executed `typed-card-action-batch` requests, by batch id.
    batches: RequestTable<crate::agent_cards::CardBatchResult>,
    /// The next reservation's token.
    next_token: u64,
    /// Issue #2620 (reviews R2, R3, R7): per generation, what its latest
    /// press that reached the agent is measured against: a typed press's
    /// admission epoch, which still held at its Enter, or the approval of a
    /// native press's submission the agent then took. One press per agent
    /// turn: the next press waits until the agent was seen busy after that
    /// mark and is idle again, however late the evidence that the press was
    /// taken is read, or until [`TURN_START_GRACE`] shows the submission
    /// started no turn ([`TypedDeliveryStore::turn_gate`]).
    turn_gates: std::collections::HashMap<(String, String), TurnGate>,
    /// Issue #2736 (fifth review, auditor S2-A): each press handed to its
    /// agent's inbox ([`TypedDeliveryStore::sent_to_inbox`]) and the inbox
    /// message it became, oldest first, kept apart from the ended history
    /// [`MAX_ENDED`] bounds: a card's record of the press moves onto the
    /// inbox message at the cards' next refresh, which may come after the
    /// press itself rolled out of that history. The cards' refresh forgets
    /// an entry once no card record names the press
    /// ([`TypedDeliveryStore::keep_handoffs_named`]), and at most
    /// [`MAX_HANDED_OFF`] are kept between refreshes.
    handed_off: std::collections::VecDeque<(String, String)>,
}

/// Issue #2736 (fifth review, auditor S2-A): how many inbox handoffs the
/// store remembers for the cards' next refresh
/// ([`TypedDeliveryStore::handed_off_to`]). Only a handoff, which a press
/// reaches after waiting [`CANNOT_CHECK_INBOX_AFTER`], adds one, and every
/// refresh of the cards forgets the ones no card names, so ordinary presses
/// ending do not push them out.
pub const MAX_HANDED_OFF: usize = 1024;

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

    /// Issue #2620 (review R1): reserve `request_id` for a `typed-press`
    /// whose press is `fingerprint`, before anything is checked, queued or
    /// posted for it. A new id is this caller's to run ([`Claim::Run`]); a
    /// repeat of an answered press, or of one a concurrent caller is running
    /// now (waited for), is that press's answer ([`Claim::Answer`]); another
    /// press under the id is [`Claim::Conflict`].
    pub async fn claim_press(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Claim<'_, TypedPressResult> {
        self.claim(|inner| &mut inner.requests, request_id, fingerprint)
            .await
    }

    /// Issue #2620 (review D1): the answer the deck gave `request_id`'s
    /// `typed-press`, while it remembers it; a press another caller is
    /// running now is waited for. `None` when the deck holds no answer: it
    /// never took that press (a refused press is not remembered), its memory
    /// of it ran out ([`crate::fleet_view_store::REQUEST_ID_MEMORY`],
    /// [`MAX_REMEMBERED_REQUESTS`]), or the daemon restarted. A lookup only:
    /// it reserves nothing, so it never queues, types or posts anything.
    pub async fn recall_press(&self, request_id: &str) -> Option<TypedPressResult> {
        loop {
            let mut done = {
                let mut inner = self.lock();
                let table = &mut inner.requests;
                table.expire(std::time::Instant::now());
                match table.entries.get(request_id) {
                    None => return None,
                    Some(RequestEntry::Done { result, .. }) => return Some(result.clone()),
                    Some(RequestEntry::InFlight { done, .. }) => done.clone(),
                }
            };
            let answered = done
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|v| v.clone());
            if let Some(result) = answered {
                return Some(result);
            }
            // The caller running it went away without answering: look again.
        }
    }

    /// Issue #2620 (reviews D1, D8): `result`, an answer [`Self::recall_press`]
    /// read, with the state its typed or native delivery is in now. The
    /// remembered answer carries the state at admission, normally waiting;
    /// once the delivery itself has rolled out of the history (past
    /// [`MAX_ENDED`] ended deliveries) the deck no longer knows its state, so
    /// the state, wait reason and failure reason are left out rather than
    /// answering that admission snapshot as current. The outcome and the
    /// delivery id stay: the deck did take the press.
    pub fn current_status(&self, mut result: TypedPressResult) -> TypedPressResult {
        let Some(id) = result
            .delivery_id
            .as_deref()
            .filter(|_| matches!(result.route, Some(Route::Typed | Route::Native)))
        else {
            return result;
        };
        match self.get(id) {
            Some(delivery) if delivery.route == Route::Inbox => {
                // Issue #2736: posted to the inbox once the deck could not
                // check the box: the answer is the inbox route's.
                result.route = Some(Route::Inbox);
                result.inbox_reason = Some(InboxReason::CannotCheckInput);
                result.delivery_id = delivery.inbox_id.clone().or(result.delivery_id);
                result.state = None;
                result.wait_reason = None;
                result.fail_reason = None;
            }
            Some(delivery) => {
                let ledger = delivery.ledger();
                // Issue #2736 (third review, auditor S2): a press claimed for
                // the inbox says so; fourth review (auditor B1): one whose
                // post ended without an answer reads on the inbox route.
                result.route = ledger.route.or(result.route);
                result.inbox_reason = ledger.inbox_reason;
                result.state = ledger.typed_state;
                result.wait_reason = ledger.wait_reason;
                result.fail_reason = ledger.fail_reason;
            }
            None => {
                result.state = None;
                result.wait_reason = None;
                result.fail_reason = None;
            }
        }
        result
    }

    /// [`Self::claim_press`] for an executed `typed-card-action-batch`.
    pub async fn claim_batch(
        &self,
        request_id: &str,
        fingerprint: &str,
    ) -> Claim<'_, crate::agent_cards::CardBatchResult> {
        self.claim(|inner| &mut inner.batches, request_id, fingerprint)
            .await
    }

    async fn claim<T: Clone>(
        &self,
        table: fn(&mut StoreInner) -> &mut RequestTable<T>,
        request_id: &str,
        fingerprint: &str,
    ) -> Claim<'_, T> {
        loop {
            let mut done = {
                let mut inner = self.lock();
                inner.next_token += 1;
                let token = inner.next_token;
                let entries = table(&mut inner);
                entries.expire(std::time::Instant::now());
                match entries.entries.get(request_id) {
                    None => {
                        // Review R6: only a genuinely new id evicts, and
                        // only to make its own room.
                        entries.make_room();
                        let (sender, done) = tokio::sync::watch::channel(None);
                        entries.entries.insert(
                            request_id.to_string(),
                            RequestEntry::InFlight {
                                fingerprint: fingerprint.to_string(),
                                token,
                                done,
                            },
                        );
                        return Claim::Run(Reservation {
                            store: self,
                            table,
                            request_id: request_id.to_string(),
                            fingerprint: fingerprint.to_string(),
                            token,
                            sender: Some(sender),
                        });
                    }
                    Some(RequestEntry::Done {
                        fingerprint: seen,
                        result,
                        ..
                    }) => {
                        return if seen == fingerprint {
                            Claim::Answer(result.clone())
                        } else {
                            Claim::Conflict
                        };
                    }
                    Some(RequestEntry::InFlight {
                        fingerprint: seen,
                        done,
                        ..
                    }) => {
                        if seen != fingerprint {
                            return Claim::Conflict;
                        }
                        done.clone()
                    }
                }
            };
            let answered = done
                .wait_for(Option::is_some)
                .await
                .ok()
                .and_then(|v| v.clone());
            if let Some(result) = answered {
                return Claim::Answer(result);
            }
            // The first caller went away without answering: reserve again.
        }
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
            turn_epoch: None,
            inbox_post: None,
            cannot_check_since: None,
            inbox_claimed: false,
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
            .turn_gates
            .keys()
            .filter(|(p, a)| !held.contains(&(p.as_str(), a.as_str())))
            .cloned()
            .collect();
        for key in gates {
            inner.turn_gates.remove(&key);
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

    /// The generations whose next typed press waits and has none being typed
    /// or posted to the inbox: the ones the doorbell's tick asks a redraw
    /// for, as it does for queued mail, when their screen went unread after a
    /// resize ([`crate::doorbell`]). A press of the native route is typed
    /// into no screen, so it counts for nothing here.
    pub fn awaiting_screen(&self) -> Vec<(String, String)> {
        let inner = self.lock();
        let mut waiting: Vec<(String, String)> = Vec::new();
        let mut under_way = Vec::new();
        for id in &inner.order {
            let Some(d) = inner
                .deliveries
                .get(id)
                .filter(|d| d.route == Route::Typed && !d.ended())
            else {
                continue;
            };
            let key = (d.pane_id.clone(), d.agent_id.clone());
            if d.state != TypedState::Waiting {
                under_way.push(key);
            } else if !waiting.contains(&key) {
                waiting.push(key);
            }
        }
        waiting.retain(|key| !under_way.contains(key));
        waiting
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
    /// was posted to the agent's inbox as `inbox_id` at pane event epoch
    /// `epoch`, with the agent idle (review R2: the turn it starts is bound
    /// to its hand-over, not to when its receipt is read).
    pub fn hand_native(&self, id: &str, inbox_id: String, epoch: u64) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Native && d.state == TypedState::Typing)
        {
            d.inbox_id = Some(inbox_id);
            d.turn_epoch = Some(epoch);
        }
    }

    /// Issue #2620: the agent took native press `id`: it is delivered, and
    /// the generation's next press waits for the turn it started to end
    /// ([`Self::turn_gate`]). That turn is the agent's first after
    /// `approved`, when its integration was last approved to submit it
    /// (review R7); without one, after the epoch it was handed over at.
    pub fn native_taken(&self, id: &str, approved: Option<std::time::Instant>) {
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
        let mark = match (approved, d.turn_epoch) {
            (Some(at), _) => Some(TurnMark::At(at)),
            (None, Some(epoch)) => Some(TurnMark::Epoch(epoch)),
            (None, None) => None,
        };
        if let Some(mark) = mark {
            inner.turn_gates.insert(
                key,
                TurnGate {
                    mark,
                    since: std::time::Instant::now(),
                },
            );
        }
        Self::evict(&mut inner);
    }

    /// Issue #2620 (review R3): typed press `id` was typed and Enter pressed,
    /// with its admission at pane event epoch `epoch` still holding at the
    /// Enter: it ends in `state` ([`TypedState::Delivered`] or
    /// [`TypedState::Unconfirmed`]), and the generation's next press waits
    /// for the turn it started to end ([`Self::turn_gate`]).
    pub fn submitted(&self, id: &str, state: TypedState, epoch: u64) {
        let mut inner = self.lock();
        let Some(d) = inner.deliveries.get_mut(id) else {
            return;
        };
        let key = (d.pane_id.clone(), d.agent_id.clone());
        // A prompt hook that already reported it made it delivered.
        if d.state == TypedState::Typing {
            d.state = state;
            d.wait_reason = None;
            d.fail_reason = None;
        }
        d.submitted_at.get_or_insert_with(std::time::Instant::now);
        inner.turn_gates.insert(
            key,
            TurnGate {
                mark: TurnMark::Epoch(epoch),
                since: std::time::Instant::now(),
            },
        );
        Self::evict(&mut inner);
    }

    /// Issue #2620 (reviews R2, R3, R7): what the generation's latest press
    /// that reached its agent is measured against, if one did. Its next
    /// press waits until the agent has been seen busy after it and is idle
    /// again, or [`TURN_START_GRACE`] passed with no busy report
    /// ([`TurnGate::unfinished`]).
    pub fn turn_gate(&self, pane_id: &str, agent_id: &str) -> Option<TurnGate> {
        self.lock()
            .turn_gates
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
            if want == WaitReason::CannotCheckInput {
                d.cannot_check_since
                    .get_or_insert_with(std::time::Instant::now);
            } else {
                d.cannot_check_since = None;
            }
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
            d.cannot_check_since = None;
        }
    }

    /// Issue #2736: fail typed press `id` with `reason` if it still waits.
    pub fn fail_waiting_one(&self, id: &str, reason: FailReason) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.state == TypedState::Waiting)
        {
            d.state = TypedState::Failed;
            d.wait_reason = None;
            d.cannot_check_since = None;
            d.fail_reason = Some(reason);
        }
        Self::evict(&mut inner);
    }

    /// Issue #2736: what typed press `id` is posted to its agent's inbox as
    /// should the deck not manage to check the box for
    /// [`CANNOT_CHECK_INBOX_AFTER`].
    pub fn set_inbox_post(&self, id: &str, post: InboxPost) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Typed)
        {
            d.inbox_post = Some(post);
        }
    }

    /// Issue #2736: what typed press `id` is to be posted to its agent's
    /// inbox as at `now`: it still waits, as its generation's oldest,
    /// because the deck can't check the box, and has done so without a
    /// break for at least [`cannot_check_inbox_after`]
    /// ([`CANNOT_CHECK_INBOX_AFTER`] unless a test set it). `None` otherwise.
    /// A look only: [`Self::claim_inbox_post`] is what takes the press.
    pub fn inbox_post_due(&self, id: &str, now: std::time::Instant) -> Option<InboxPost> {
        let inner = self.lock();
        Self::due(inner.deliveries.get(id)?, now)
    }

    fn due(d: &Delivery, now: std::time::Instant) -> Option<InboxPost> {
        let after = cannot_check_inbox_after();
        let overdue = d.route == Route::Typed
            && d.state == TypedState::Waiting
            && d.wait_reason == Some(WaitReason::CannotCheckInput)
            && d.cannot_check_since
                .is_some_and(|since| now.saturating_duration_since(since) >= after);
        overdue.then(|| d.inbox_post.clone()).flatten()
    }

    /// Issue #2736 (second review, auditor B1 and reviewer B2): take typed
    /// press `id` to post it to its agent's inbox, if it is due at `now`
    /// ([`Self::inbox_post_due`]), in one step under the store's lock, the
    /// way [`Self::start_typing`] takes a press before typing it: the press
    /// moves to [`TypedState::Typing`], so a cancel from now on is refused
    /// with [`CODE_NOT_WAITING`] and no waiting-only change touches it, and
    /// a cancel that came first makes this return `None`, so nothing is
    /// posted.
    ///
    /// Third review (auditor B1, reviewer S3): the claim is an owned
    /// [`InboxClaim`], which settles the press however its holder ends, a
    /// panic or a dropped task included: see [`InboxClaim`].
    pub fn claim_inbox_post(&self, id: &str, now: std::time::Instant) -> Option<InboxClaim<'_>> {
        let mut inner = self.lock();
        let d = inner.deliveries.get_mut(id)?;
        let post = Self::due(d, now)?;
        let since = d.cannot_check_since;
        d.state = TypedState::Typing;
        d.wait_reason = None;
        d.cannot_check_since = None;
        d.inbox_claimed = true;
        Some(InboxClaim {
            store: self,
            id: id.to_string(),
            since,
            post,
            phase: ClaimPhase::Claimed,
        })
    }

    /// Issue #2736 (third review, auditor B1): a claim on press `id` ended
    /// before the inbox was asked to take it: the press waits again as it
    /// did, with the can't-check clock it had (`since`), so it is due again
    /// at once and the driver's next turn tries again. Nothing was posted.
    fn release_inbox_claim(&self, id: &str, since: Option<std::time::Instant>) -> bool {
        let mut inner = self.lock();
        let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.claimed_for_inbox())
        else {
            return false;
        };
        d.state = TypedState::Waiting;
        d.wait_reason = Some(WaitReason::CannotCheckInput);
        d.cannot_check_since = since;
        d.inbox_claimed = false;
        drop(inner);
        self.wake.notify_one();
        true
    }

    /// Issue #2736 (third review, auditor B1): a claim on press `id` ended
    /// while the inbox was being asked to take it, without an answer: the
    /// post may have gone in. The press ends [`TypedState::Unconfirmed`],
    /// still marked as the inbox handoff ([`Delivery::inbox_claimed`]), so it
    /// is never posted again on its own and never reads as unsent: the user
    /// checks the agent's inbox before sending it again. Only
    /// [`InboxClaim`]'s end calls it.
    fn inbox_claim_uncertain(&self, id: &str) -> bool {
        let mut inner = self.lock();
        let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.claimed_for_inbox())
        else {
            return false;
        };
        d.state = TypedState::Unconfirmed;
        Self::evict(&mut inner);
        drop(inner);
        self.wake.notify_one();
        true
    }

    /// Issue #2736: move press `id`'s can't-check clock `by` into the past,
    /// for a test of what happens once it is overdue.
    #[cfg(test)]
    pub(crate) fn backdate_cannot_check(&self, id: &str, by: std::time::Duration) {
        if let Some(since) = self
            .lock()
            .deliveries
            .get_mut(id)
            .and_then(|d| d.cannot_check_since.as_mut())
        {
            *since = since
                .checked_sub(by)
                .expect("the clock reaches back that far");
        }
    }

    /// Issue #2736: typed press `id`, claimed by [`Self::claim_inbox_post`],
    /// was posted to its agent's inbox as `inbox_id`: it ends, and its ledger
    /// shows the inbox route from now on ([`Delivery::ledger`]). Whether it
    /// was so claimed. Third review (auditor B1): this is the authoritative
    /// end, recorded as soon as the inbox took the post; the Fleet and card
    /// records of the press follow it onto the inbox message afterwards, and
    /// a reader that meets the press ended while a record still names it
    /// moves that record itself (`follow_to_inbox` in the Fleet store, the
    /// card store's commit), so it never reads as delivered.
    pub fn sent_to_inbox(&self, id: &str, inbox_id: String) -> bool {
        let mut inner = self.lock();
        let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.claimed_for_inbox())
        else {
            return false;
        };
        d.route = Route::Inbox;
        // Ended: what happens to it now is the inbox message's.
        d.state = TypedState::Delivered;
        d.inbox_claimed = false;
        d.inbox_id = Some(inbox_id.clone());
        // Fifth review (auditor S2-A): remembered past the ended history's
        // bound, for a card's record of it to follow.
        inner.handed_off.push_back((id.to_string(), inbox_id));
        while inner.handed_off.len() > MAX_HANDED_OFF {
            inner.handed_off.pop_front();
        }
        Self::evict(&mut inner);
        drop(inner);
        self.wake.notify_one();
        true
    }

    /// Issue #2736 (fifth review, auditor S2-A): the inbox message typed
    /// press `id` was handed over as ([`Self::sent_to_inbox`]), while the
    /// store remembers the handoff, which it does after the press itself
    /// rolled out of the ended history ([`MAX_ENDED`]) until the cards'
    /// refresh no longer needs it ([`Self::keep_handoffs_named`]).
    pub fn handed_off_to(&self, id: &str) -> Option<String> {
        let inner = self.lock();
        inner
            .handed_off
            .iter()
            .rev()
            .find(|(typed, _)| typed == id)
            .map(|(_, inbox)| inbox.clone())
            .or_else(|| {
                inner
                    .deliveries
                    .get(id)
                    .filter(|d| d.route == Route::Inbox)
                    .and_then(|d| d.inbox_id.clone())
            })
    }

    /// Issue #2736 (fifth review, auditor S2-A): forget each remembered
    /// handoff whose press no card record names: the cards' refresh moved
    /// the record onto the inbox message, or the record was pruned, or no
    /// card recorded the press (a Fleet control's). Called by the cards'
    /// refresh once it has committed, with every message id a card record
    /// names.
    pub fn keep_handoffs_named(&self, named: &std::collections::HashSet<String>) {
        self.lock()
            .handed_off
            .retain(|(typed, _)| named.contains(typed));
    }

    /// Issue #2736: the inbox did not take typed press `id`, claimed by
    /// [`Self::claim_inbox_post`]: it ends failed with `reason`. Whether it
    /// was so claimed.
    pub fn fail_inbox_claim(&self, id: &str, reason: FailReason) -> bool {
        let mut inner = self.lock();
        let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.claimed_for_inbox())
        else {
            return false;
        };
        d.state = TypedState::Failed;
        d.inbox_claimed = false;
        d.fail_reason = Some(reason);
        Self::evict(&mut inner);
        drop(inner);
        self.wake.notify_one();
        true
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
    /// code ([`CODE_UNKNOWN_DELIVERY`], [`CODE_NOT_WAITING`]) with the
    /// delivery as the refusal found it, read under the same lock (issue
    /// #2736, fourth review, reviewer S2), so every field of a refusal comes
    /// from one state.
    pub fn cancel(&self, id: &str) -> Result<Delivery, (&'static str, Option<Box<Delivery>>)> {
        let mut inner = self.lock();
        let Some(d) = inner.deliveries.get_mut(id) else {
            return Err((CODE_UNKNOWN_DELIVERY, None));
        };
        if d.state != TypedState::Waiting {
            return Err((CODE_NOT_WAITING, Some(Box::new(d.clone()))));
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

    /// Issue #2620 (PR #2639 review): typed press `id`'s Enter is about to
    /// be queued, so from now on it may have been submitted, and a prompt
    /// hook read from now on may be its own ([`Self::note_prompt`]).
    pub fn enter_queued(&self, id: &str) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Typed && d.state == TypedState::Typing)
        {
            d.submitted_at = Some(std::time::Instant::now());
        }
    }

    /// Typed press `id`'s Enter, queued after [`Self::enter_queued`], wrote
    /// nothing: the press was not submitted, so no prompt hook is its own.
    pub fn enter_withdrawn(&self, id: &str) {
        let mut inner = self.lock();
        if let Some(d) = inner
            .deliveries
            .get_mut(id)
            .filter(|d| d.route == Route::Typed && d.state == TypedState::Typing)
        {
            d.submitted_at = None;
        }
    }

    /// The agent's prompt hook, read at `read_at`, reported `prompt` as
    /// submitted by `agent_id`: a typed delivery to it whose text that is,
    /// typing or unconfirmed, is delivered. Whether one was. A native press's
    /// evidence is its integration's report instead, read from the inbox.
    ///
    /// Issue #2620 (PR #2639 review): the hook carries the prompt's text and
    /// nothing that names the press, and two deliveries can carry equal text,
    /// a deliberate Press again after "Not confirmed" being the usual way. So
    /// a hook is evidence only for a press whose Enter was queued before the
    /// hook was read ([`Delivery::submitted_at`]): a press still being typed,
    /// its Enter not yet queued, is never settled by a hook, whoever's late
    /// hook it is. When more than one submitted press matches, the hook could
    /// be any of theirs, so it settles none of them: each keeps what its own
    /// evidence says (the press in flight its screen check, an older one
    /// unconfirmed), rather than one being reported delivered on another's
    /// receipt. An older unconfirmed press is therefore never settled ahead of
    /// the one in flight.
    pub fn note_prompt(&self, agent_id: &str, prompt: &str, read_at: std::time::Instant) -> bool {
        let mut inner = self.lock();
        let mut candidates = inner.deliveries.values_mut().filter(|d| {
            d.agent_id == agent_id
                && d.route == Route::Typed
                && matches!(d.state, TypedState::Typing | TypedState::Unconfirmed)
                && d.submitted_at.is_some_and(|at| at <= read_at)
                && crate::submitted_prompt::prompt_submission_matches(&d.text, prompt)
        });
        let Some(d) = candidates.next() else {
            return false;
        };
        if candidates.next().is_some() {
            tracing::info!(
                target: "doorbell",
                agent_id,
                "typed press: a prompt hook matches more than one submitted press; settling none"
            );
            return false;
        }
        d.state = TypedState::Delivered;
        d.fail_reason = None;
        true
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
    use crate::fleet_view_store::{MESSAGE_MARKER, MESSAGE_VIEW_LINE, PRESS_VIEW_LINE};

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
    fn fleet_text_gets_its_own_view_line_and_no_marker() {
        for (press, line) in [
            (control("Merge #41"), PRESS_VIEW_LINE),
            (message("Merge #41"), MESSAGE_VIEW_LINE),
        ] {
            let typed = typed_text(&press, "Merge #41\nthen tag");
            assert_eq!(typed, format!("Merge #41\nthen tag\n{line}"));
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

    /// Hidden or reordering characters, for audit A1: a bidi override, an
    /// isolate, Unicode tags spelling hidden words, invisible separators and
    /// a stray joiner or selector.
    pub(crate) const HIDING: [&str; 8] = [
        "Merge \u{202E}1# RP\u{202C}",
        "Merge \u{2067}#1\u{2069}",
        "Review only\u{E0001}\u{E004D}\u{E0065}\u{E0072}\u{E0067}\u{E0065}",
        "Review\u{2063}only",
        "Review\u{2060}only",
        "Review\u{200B}only",
        "Review\u{2028}only",
        "\u{200D}Review",
    ];

    /// Scenario: Check the text a press would send for characters that do not show as themselves (audit A1). A bidi override or isolate, Unicode tags spelling hidden words, invisible separators, a line separator and a stray joiner are refused on every press, whoever wrote the text, naming the character; plain text, line breaks, tabs, emoji sequences and the command-leader rule for agent text keep working (issue #2620).
    #[test]
    fn typed_delivery_a_press_never_sends_text_that_hides_characters() {
        for text in HIDING {
            for author in [TextAuthor::Agent, TextAuthor::User] {
                let why = press_text_refusal(author, text)
                    .unwrap_or_else(|| panic!("{author:?} {text:?} passed"));
                assert!(why.contains("U+"), "{why}");
                assert!(why.contains("must show as itself"), "{why}");
            }
            assert!(invisible_text_refusal("x", text).is_some(), "{text:?}");
        }
        for text in [
            "Merge #41\nthen tag",
            "a\tb",
            "Ship it 🏳️‍🌈",
            "Approve 👍🏽",
            "Привет, שלום",
        ] {
            assert_eq!(
                press_text_refusal(TextAuthor::Agent, text),
                None,
                "{text:?}"
            );
            assert_eq!(invisible_text_refusal("x", text), None, "{text:?}");
        }
        assert!(
            press_text_refusal(TextAuthor::Agent, "!rm -rf /")
                .unwrap()
                .contains("starts with `!`"),
            "the command-leader rule still holds"
        );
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

    /// PR #2918: a generation's screen is asked for only while its next
    /// typed press waits with none under way: not before a press, not while
    /// one is typed or posted to the inbox, though a later one waits behind
    /// it, not for a press handed to an agent's integration, and not for
    /// another generation in the pane.
    #[test]
    fn a_screen_is_awaited_only_by_a_waiting_typed_press() {
        let store = TypedDeliveryStore::default();
        let key = |agent: &str| ("p".to_string(), agent.to_string());
        assert_eq!(store.awaiting_screen(), []);
        let first = store.enqueue("p", "1", "x".into(), None).unwrap();
        let second = store.enqueue("p", "1", "y".into(), None).unwrap();
        assert_eq!(store.awaiting_screen(), [key("1")]);
        assert!(store.start_typing(&first.id));
        assert_eq!(store.awaiting_screen(), [], "one is being typed");
        store.back_to_waiting(&first.id, WaitReason::AgentBusy);
        assert_eq!(store.awaiting_screen(), [key("1")]);
        store.finish(&first.id, TypedState::Delivered, None);
        assert_eq!(store.awaiting_screen(), [key("1")], "the second waits");
        store.cancel(&second.id).unwrap();
        assert_eq!(store.awaiting_screen(), []);
        store
            .enqueue_native("p", "2", "z".into(), None, post())
            .unwrap();
        assert_eq!(store.awaiting_screen(), [], "typed into no screen");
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

    /// A prompt hook for `agent` reporting `text`, read now.
    fn hook(store: &TypedDeliveryStore, agent: &str, text: &str) -> bool {
        store.note_prompt(agent, text, std::time::Instant::now())
    }

    /// A typed press of `text` to agent "1", taken up and its Enter queued.
    fn entered(store: &TypedDeliveryStore, text: &str) -> Delivery {
        let d = store.enqueue("p", "1", text.into(), None).unwrap();
        assert!(store.start_typing(&d.id));
        store.enter_queued(&d.id);
        d
    }

    #[test]
    fn the_prompt_hook_delivers_the_typed_press_whose_text_it_reports() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue("p", "1", "Merge it\nthen report".into(), None)
            .unwrap();
        assert!(!hook(&store, "1", "Merge it\nthen report"), "not typed yet");
        assert!(store.start_typing(&d.id));
        assert!(
            !hook(&store, "1", "Merge it\nthen report"),
            "typing, its Enter not queued"
        );
        store.enter_queued(&d.id);
        store.finish(&d.id, TypedState::Unconfirmed, None);
        assert!(!hook(&store, "2", "Merge it\nthen report"), "another agent");
        assert!(!hook(&store, "1", "something else"));
        assert!(hook(&store, "1", "Merge it\nthen report"));
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Delivered);
    }

    /// Scenario: a press ends unconfirmed, and a deliberate Press again of
    /// the same text is being typed, its Enter not yet queued, when the old
    /// press's late prompt hook arrives. The retry stays typing (a hook can
    /// be evidence only for a press already submitted) and the old press,
    /// the only submitted one, is settled; a hook read before a press's
    /// Enter was queued never settles it, even once it is queued (PR #2639
    /// review, issue #2620).
    #[test]
    fn typed_delivery_a_late_hook_never_settles_a_retry_still_being_typed() {
        let store = TypedDeliveryStore::default();
        let old = entered(&store, "Ship it");
        store.submitted(&old.id, TypedState::Unconfirmed, 1);
        let again = store.enqueue("p", "1", "Ship it".into(), None).unwrap();
        assert!(store.start_typing(&again.id));

        // The old press's hook, read while the retry is still being typed.
        let late = std::time::Instant::now();
        assert!(store.note_prompt("1", "Ship it", late));
        assert_eq!(store.get(&again.id).unwrap().state, TypedState::Typing);
        assert_eq!(store.get(&old.id).unwrap().state, TypedState::Delivered);

        // Its Enter queued after that hook was read: that hook is still not
        // the retry's, however late it is processed.
        store.enter_queued(&again.id);
        assert!(!store.note_prompt("1", "Ship it", late));
        assert_eq!(store.get(&again.id).unwrap().state, TypedState::Typing);

        // An Enter that wrote nothing submitted nothing.
        let withdrawn = store.enqueue("p", "1", "Hold it".into(), None).unwrap();
        assert!(store.start_typing(&withdrawn.id));
        store.enter_queued(&withdrawn.id);
        store.enter_withdrawn(&withdrawn.id);
        assert!(!hook(&store, "1", "Hold it"));
        assert_eq!(store.get(&withdrawn.id).unwrap().state, TypedState::Typing);
    }

    /// Scenario: a deliberate Press again types the same text as an earlier
    /// press that ended unconfirmed, and a prompt hook for that text arrives
    /// once both have been submitted. It could be either press's, so it
    /// settles neither: the older press is never settled ahead of the one in
    /// flight, and the one in flight ends on its own screen check. Once a
    /// single submitted press matches, its hook settles it (PR #2639 review,
    /// issue #2620; it replaces the newest-typing-first rule, which a late
    /// hook from the older press could make settle a retry before its
    /// Enter).
    #[test]
    fn the_prompt_hook_settles_no_press_it_cannot_tell_apart() {
        let store = TypedDeliveryStore::default();
        let old = entered(&store, "Ship it");
        store.submitted(&old.id, TypedState::Unconfirmed, 1);
        let again = entered(&store, "Ship it");

        assert!(!hook(&store, "1", "Ship it"));
        assert_eq!(store.get(&again.id).unwrap().state, TypedState::Typing);
        assert_eq!(store.get(&old.id).unwrap().state, TypedState::Unconfirmed);
        store.submitted(&again.id, TypedState::Delivered, 2);
        assert_eq!(store.get(&again.id).unwrap().state, TypedState::Delivered);

        // Two unconfirmed equal presses: still neither.
        let third = entered(&store, "Ship it");
        store.submitted(&third.id, TypedState::Unconfirmed, 3);
        assert!(!hook(&store, "1", "Ship it"));
        assert_eq!(store.get(&third.id).unwrap().state, TypedState::Unconfirmed);
        assert_eq!(store.get(&old.id).unwrap().state, TypedState::Unconfirmed);

        // A press of other text has one submitted match: it is settled.
        let other = entered(&store, "Deploy");
        assert!(hook(&store, "1", "Deploy"));
        assert_eq!(store.get(&other.id).unwrap().state, TypedState::Delivered);
    }

    fn answer(delivery: &str) -> TypedPressResult {
        TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_ACCEPTED.into(),
            delivery_id: Some(delivery.into()),
            ..TypedPressResult::default()
        }
    }

    fn run<T: Clone>(claim: Claim<'_, T>) -> Reservation<'_, T> {
        match claim {
            Claim::Run(reservation) => reservation,
            Claim::Answer(_) => panic!("answered, not reserved"),
            Claim::Conflict => panic!("conflict, not reserved"),
        }
    }

    fn now<F: std::future::Future>(future: F) -> F::Output {
        use futures_util::FutureExt;
        future.now_or_never().expect("the claim did not wait")
    }

    /// Scenario: Reserve a typed-press request id, then ask for it again while the first caller is still acting on it (review R1). A caller with the same press waits and then shares the first answer, nothing else running for it; a caller with a different press is refused at once, while the first is in flight and after it answered; a repeat after the answer is answered from memory (issue #2620).
    #[tokio::test]
    async fn typed_delivery_a_request_id_is_reserved_before_any_effect_and_shared() {
        use futures_util::FutureExt;
        let store = TypedDeliveryStore::default();
        let first = run(now(store.claim_press("r", "press-a")));
        let mut waiting = Box::pin(store.claim_press("r", "press-a"));
        assert!(
            (&mut waiting).now_or_never().is_none(),
            "a concurrent repeat waits for the first caller"
        );
        assert!(
            matches!(now(store.claim_press("r", "press-b")), Claim::Conflict),
            "another press under an id in flight is refused"
        );
        first.complete(answer("t-1"), true);
        match now(waiting) {
            Claim::Answer(shared) => assert_eq!(shared, answer("t-1")),
            _ => panic!("the waiting repeat shares the first answer"),
        }
        match now(store.claim_press("r", "press-a")) {
            Claim::Answer(again) => assert_eq!(again, answer("t-1")),
            _ => panic!("a later repeat is answered from memory"),
        }
        assert!(matches!(
            now(store.claim_press("r", "press-b")),
            Claim::Conflict
        ));
    }

    /// Scenario: Look up a typed-press request id the deck never took, one another caller is still running, one it answered, and one pushed out of its memory by newer presses (review D1). An unknown or forgotten id reads unknown and reserves nothing, so a later press under it still runs; an id in flight is waited for and then reads the first answer; an answered id reads that answer (issue #2620).
    #[tokio::test]
    async fn typed_delivery_a_status_lookup_reads_an_answer_and_reserves_nothing() {
        use futures_util::FutureExt;
        let store = TypedDeliveryStore::default();
        assert_eq!(now(store.recall_press("r")), None, "never taken");
        let first = run(now(store.claim_press("r", "press-a")));
        let mut looking = Box::pin(store.recall_press("r"));
        assert!(
            (&mut looking).now_or_never().is_none(),
            "a lookup of a press in flight waits for its answer"
        );
        first.complete(answer("t-1"), true);
        assert_eq!(now(looking), Some(answer("t-1")));
        assert_eq!(now(store.recall_press("r")), Some(answer("t-1")));
        assert_eq!(now(store.recall_press("other")), None);
        let later = run(now(store.claim_press("other", "press-b")));
        later.complete(answer("t-2"), true);
        for n in 0..MAX_REMEMBERED_REQUESTS {
            let id = format!("filler-{n}");
            run(now(store.claim_press(&id, "press"))).complete(answer("t-x"), true);
        }
        assert_eq!(
            now(store.recall_press("r")),
            None,
            "an answer pushed out of the memory reads unknown"
        );
        assert!(
            matches!(now(store.claim_press("r", "press-a")), Claim::Run(_)),
            "the lookup reserved nothing"
        );
    }

    /// Scenario: A typed press is taken while its agent is busy, so the deck's remembered answer says waiting; it is then delivered, and more than the deck's history of ended deliveries follow it (review D8). A status lookup reads waiting while it waits and delivered once it is, and after its delivery has rolled out of the history it still reads accepted with its delivery id but no state, wait reason or failure reason, rather than the waiting it was admitted with (issue #2620).
    #[test]
    fn typed_delivery_a_status_lookup_after_its_delivery_rolled_out_claims_no_state() {
        let store = TypedDeliveryStore::default();
        let d = store.enqueue("p", "1", "one".into(), None).unwrap();
        store.set_waiting("p", "1", WaitReason::AgentBusy);
        let d = store.get(&d.id).unwrap();
        let remembered = accepted_typed("r", &d);
        assert_eq!(remembered.state, Some(TypedState::Waiting));
        assert_eq!(remembered.wait_reason, Some(WaitReason::AgentBusy));
        let waiting = store.current_status(remembered.clone());
        assert_eq!(waiting.state, Some(TypedState::Waiting));
        assert_eq!(waiting.wait_reason, Some(WaitReason::AgentBusy));
        store.finish(&d.id, TypedState::Delivered, None);
        let delivered = store.current_status(remembered.clone());
        assert_eq!(delivered.state, Some(TypedState::Delivered));
        assert_eq!(delivered.wait_reason, None);
        for n in 0..MAX_ENDED {
            let later = store
                .enqueue("q", &format!("a{n}"), format!("n{n}"), None)
                .unwrap();
            store.finish(&later.id, TypedState::Delivered, None);
        }
        assert!(
            store.get(&d.id).is_none(),
            "the delivery rolled out of the history"
        );
        let gone = store.current_status(remembered);
        assert_eq!(gone.outcome, OUTCOME_ACCEPTED);
        assert_eq!(gone.delivery_id.as_deref(), Some(d.id.as_str()));
        assert_eq!(gone.route, Some(Route::Typed));
        assert_eq!(
            (gone.state, gone.wait_reason, gone.fail_reason),
            (None, None, None),
            "no admission-time state read as current"
        );
    }

    fn fleet_inbox_post() -> InboxPost {
        InboxPost {
            reason: "fleet-view-message",
            subject: "fleet view message".into(),
            body: "Message from the user in Fleet: hi".into(),
        }
    }

    /// Scenario: Read the inbox-fallback bound from the daemon's environment value. A positive number of milliseconds replaces the two-minute default; no value, zero or a value that is not a number leaves the default (issue #2736).
    #[test]
    fn typed_delivery_the_cannot_check_bound_reads_its_environment_override() {
        assert_eq!(
            cannot_check_inbox_after_from(Some("1500".into())),
            std::time::Duration::from_millis(1500)
        );
        for ignored in [
            None,
            Some("0".into()),
            Some("soon".into()),
            Some(String::new()),
        ] {
            assert_eq!(
                cannot_check_inbox_after_from(ignored.clone()),
                CANNOT_CHECK_INBOX_AFTER,
                "{ignored:?}"
            );
        }
    }

    /// Scenario: A typed press waits because the deck can't check that the agent's input box is empty. Before the bound it is not due for the inbox; once it has waited the bound without a break it is, with the post it was given; a wait for a draft the deck read in the box restarts the clock (issue #2736).
    #[test]
    fn typed_delivery_a_press_the_deck_cannot_check_for_the_bound_is_due_for_the_inbox() {
        let store = TypedDeliveryStore::default();
        let d = store.enqueue("p", "1", "hi".into(), None).unwrap();
        store.set_inbox_post(&d.id, fleet_inbox_post());
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        let since = store.get(&d.id).unwrap().cannot_check_since.unwrap();
        assert_eq!(store.inbox_post_due(&d.id, since), None, "not yet");
        assert_eq!(
            store.inbox_post_due(
                &d.id,
                since + CANNOT_CHECK_INBOX_AFTER - std::time::Duration::from_millis(1)
            ),
            None,
            "just short of the bound"
        );
        assert_eq!(
            store.inbox_post_due(&d.id, since + CANNOT_CHECK_INBOX_AFTER),
            Some(fleet_inbox_post())
        );
        // Asking again for the same reason keeps the clock.
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        assert_eq!(store.get(&d.id).unwrap().cannot_check_since, Some(since));
        // A draft the deck read holds the press as long as it is there: the
        // clock stops, and starts again from the next can't-check wait.
        store.set_waiting("p", "1", WaitReason::InputNotEmpty);
        assert_eq!(store.get(&d.id).unwrap().cannot_check_since, None);
        assert_eq!(
            store.inbox_post_due(&d.id, since + 10 * CANNOT_CHECK_INBOX_AFTER),
            None,
            "a draft never sends the press to the inbox"
        );
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        assert!(store.get(&d.id).unwrap().cannot_check_since.unwrap() >= since);
    }

    /// Scenario: Two presses wait behind each other for an agent whose box the deck can't check, and the earlier one has no inbox post (a native press, or one queued without it). Only the oldest press's clock runs, the later one waits behind it, and a press with no post is never due (issue #2736).
    #[test]
    fn typed_delivery_only_the_oldest_press_with_a_post_runs_the_inbox_clock() {
        let store = TypedDeliveryStore::default();
        let first = store.enqueue("p", "1", "one".into(), None).unwrap();
        let second = store.enqueue("p", "1", "two".into(), None).unwrap();
        store.set_inbox_post(&second.id, fleet_inbox_post());
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        let later = std::time::Instant::now() + 2 * CANNOT_CHECK_INBOX_AFTER;
        assert_eq!(store.inbox_post_due(&first.id, later), None, "no post");
        assert_eq!(store.get(&second.id).unwrap().cannot_check_since, None);
        assert_eq!(store.inbox_post_due(&second.id, later), None, "behind");
    }

    /// Scenario: A typed press the deck could not check for the bound is posted to the inbox. It ends, its ledger and a status lookup read the inbox route with the can't-check reason and the inbox message's id, it can no longer be cancelled, and the generation holds no open press, so the doorbell may ring for the inbox message (issue #2736).
    #[test]
    fn typed_delivery_a_press_sent_to_the_inbox_reads_as_the_inbox_route() {
        let store = TypedDeliveryStore::default();
        let d = store.enqueue("p", "1", "hi".into(), None).unwrap();
        store.set_inbox_post(&d.id, fleet_inbox_post());
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        let remembered = accepted_typed("r", &store.get(&d.id).unwrap());
        assert!(
            !store.sent_to_inbox(&d.id, "m-unclaimed".into()),
            "only a claimed press ends on the inbox"
        );
        let since = store.get(&d.id).unwrap().cannot_check_since.unwrap();
        let claim = store
            .claim_inbox_post(&d.id, since + CANNOT_CHECK_INBOX_AFTER)
            .expect("due");
        assert_eq!(claim.post(), &fleet_inbox_post());
        assert!(store.sent_to_inbox(&d.id, "m-inbox".into()));
        drop(claim);
        assert!(!store.sent_to_inbox(&d.id, "m-again".into()), "once");
        assert!(!store.has_open("p", "1"));
        assert_eq!(
            store.get(&d.id).unwrap().ledger(),
            TypedLedger::inbox(Some(InboxReason::CannotCheckInput))
        );
        let status = store.current_status(remembered);
        assert_eq!(status.route, Some(Route::Inbox));
        assert_eq!(status.inbox_reason, Some(InboxReason::CannotCheckInput));
        assert_eq!(status.delivery_id.as_deref(), Some("m-inbox"));
        assert_eq!((status.state, status.wait_reason), (None, None));
        assert_eq!(store.cancel(&d.id).unwrap_err().0, CODE_NOT_WAITING);
        assert_eq!(
            serde_json::to_value(InboxReason::CannotCheckInput).unwrap(),
            "cannot_check_input"
        );
    }

    /// A typed press to pane `p`, agent `1`, waiting with an inbox post
    /// because the deck can't check its box, and the instant it is overdue.
    fn overdue_press(store: &TypedDeliveryStore) -> (Delivery, std::time::Instant) {
        let d = store.enqueue("p", "1", "hi".into(), None).unwrap();
        store.set_inbox_post(&d.id, fleet_inbox_post());
        store.set_waiting("p", "1", WaitReason::CannotCheckInput);
        let since = store.get(&d.id).unwrap().cannot_check_since.unwrap();
        (d, since + CANNOT_CHECK_INBOX_AFTER)
    }

    /// Scenario: The user cancels a typed press that has waited past the inbox bound, before the deck claims it for the inbox. The claim then finds nothing to take, so nothing is posted, and the press stays cancelled (issue #2736, second review: auditor B1, reviewer B2.2).
    #[test]
    fn typed_delivery_a_cancel_before_the_inbox_claim_means_nothing_is_posted() {
        let store = TypedDeliveryStore::default();
        let (d, overdue) = overdue_press(&store);
        assert_eq!(
            store.inbox_post_due(&d.id, overdue),
            Some(fleet_inbox_post())
        );
        assert!(store.cancel(&d.id).is_ok(), "the cancel wins");
        assert!(
            store.claim_inbox_post(&d.id, overdue).is_none(),
            "nothing to post"
        );
        assert!(!store.sent_to_inbox(&d.id, "m-inbox".into()));
        assert!(!store.fail_inbox_claim(&d.id, FailReason::NotTaken));
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Cancelled);
    }

    /// Scenario: The deck claims an overdue typed press for the inbox, and the user then presses Cancel, while the agent's other waiting presses fail and the driver asks to type it. The cancel is refused as no longer waiting, nothing else moves the claimed press, and it ends on the inbox route with the inbox message's id (issue #2736, second review: auditor B1, reviewer B2.2).
    #[test]
    fn typed_delivery_a_claimed_inbox_handoff_refuses_a_cancel() {
        let store = TypedDeliveryStore::default();
        let (d, overdue) = overdue_press(&store);
        let _claim = store.claim_inbox_post(&d.id, overdue).expect("due");
        assert!(
            store.claim_inbox_post(&d.id, overdue).is_none(),
            "claimed once"
        );
        let (code, current) = store.cancel(&d.id).unwrap_err();
        assert_eq!(code, CODE_NOT_WAITING);
        assert_eq!(
            current.map(|d| (d.state, d.fail_reason)),
            Some((TypedState::Typing, None))
        );
        assert!(!store.start_typing(&d.id), "not typed as well");
        assert!(
            store
                .fail_waiting("p", "1", FailReason::AgentGone, None)
                .is_empty(),
            "no waiting-only change takes it"
        );
        store.fail_waiting_one(&d.id, FailReason::ViewReplaced);
        store.set_waiting("p", "1", WaitReason::AgentBusy);
        let claimed = store.get(&d.id).unwrap();
        assert_eq!(
            (claimed.state, claimed.wait_reason),
            (TypedState::Typing, None)
        );
        assert!(store.sent_to_inbox(&d.id, "m-inbox".into()));
        let ended = store.get(&d.id).unwrap();
        assert_eq!(ended.route, Route::Inbox);
        assert_eq!(ended.inbox_id.as_deref(), Some("m-inbox"));
        assert!(!ended.inbox_claimed);
        assert!(!store.has_open("p", "1"));
    }

    /// Scenario: The deck claims an overdue typed press for the inbox and the inbox refuses the post. The claimed press ends failed with the reason given, stays on the typed route with no inbox message, and a press the deck never claimed cannot be failed this way (issue #2736, second review: auditor B1).
    #[test]
    fn typed_delivery_a_failed_inbox_post_fails_the_claimed_press() {
        let store = TypedDeliveryStore::default();
        let (d, overdue) = overdue_press(&store);
        assert!(
            !store.fail_inbox_claim(&d.id, FailReason::NotTaken),
            "a waiting press is not the claim's"
        );
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Waiting);
        let _claim = store.claim_inbox_post(&d.id, overdue).expect("due");
        assert!(store.fail_inbox_claim(&d.id, FailReason::AgentGone));
        let failed = store.get(&d.id).unwrap();
        assert_eq!(
            (failed.state, failed.fail_reason, failed.route),
            (
                TypedState::Failed,
                Some(FailReason::AgentGone),
                Route::Typed
            )
        );
        assert_eq!(failed.inbox_id, None);
        assert!(!store.sent_to_inbox(&d.id, "m-late".into()), "ended once");
        assert!(!store.has_open("p", "1"));
    }

    /// Fill a request table to exactly [`MAX_REMEMBERED_REQUESTS`] answered
    /// ids, `oldest` first.
    fn fill_to_the_cap<'s, T: Clone>(
        claim: impl Fn(&str) -> Claim<'s, T>,
        oldest: &str,
        result: impl Fn() -> T,
    ) -> Vec<String> {
        let mut ids = vec![oldest.to_string()];
        ids.extend((1..MAX_REMEMBERED_REQUESTS).map(|n| format!("filler-{n}")));
        for id in &ids {
            run(now(std::future::ready(claim(id)))).complete(result(), true);
        }
        ids
    }

    /// Scenario: Answer exactly as many typed presses as the deck remembers, then repeat the oldest one's request id with the same press and with a different one, and look it up (review R6). The repeat is answered from memory, the different press is a conflict and nothing runs again, the lookup reads the answer, and every other remembered id keeps its answer: a lookup or a repeat never evicts the id it is about (issue #2620).
    #[tokio::test]
    async fn typed_delivery_retrying_the_oldest_press_at_the_cap_evicts_nothing() {
        let store = TypedDeliveryStore::default();
        let ids = fill_to_the_cap(
            |id| {
                use futures_util::FutureExt;
                store
                    .claim_press(id, "press-a")
                    .now_or_never()
                    .expect("the claim did not wait")
            },
            "oldest",
            || answer("t-1"),
        );
        for _ in 0..3 {
            match now(store.claim_press("oldest", "press-a")) {
                Claim::Answer(again) => assert_eq!(again, answer("t-1")),
                _ => panic!("the oldest id at the cap is answered from memory, not run again"),
            }
            assert!(
                matches!(now(store.claim_press("oldest", "press-b")), Claim::Conflict),
                "a different press under the oldest id at the cap is a conflict"
            );
            assert_eq!(now(store.recall_press("oldest")), Some(answer("t-1")));
        }
        for id in &ids {
            assert_eq!(
                now(store.recall_press(id)),
                Some(answer("t-1")),
                "{id} was evicted by a lookup or a repeat"
            );
        }
        // Only a genuinely new id makes room, by forgetting the oldest.
        run(now(store.claim_press("new", "press-c"))).complete(answer("t-2"), true);
        assert_eq!(now(store.recall_press("oldest")), None);
        assert_eq!(now(store.recall_press("filler-1")), Some(answer("t-1")));
    }

    /// Scenario: Execute exactly as many typed card batches as the deck remembers, then repeat the oldest batch id with the same cards and with different ones (review R6). The repeat is answered from memory and the different batch is a conflict, and no remembered batch is evicted by either (issue #2620).
    #[tokio::test]
    async fn typed_delivery_retrying_the_oldest_batch_at_the_cap_evicts_nothing() {
        let store = TypedDeliveryStore::default();
        let batch = || crate::agent_cards::CardBatchResult {
            request_id: "b".into(),
            entries: Vec::new(),
        };
        let ids = fill_to_the_cap(
            |id| {
                use futures_util::FutureExt;
                store
                    .claim_batch(id, "cards-a")
                    .now_or_never()
                    .expect("the claim did not wait")
            },
            "oldest",
            batch,
        );
        for _ in 0..3 {
            match now(store.claim_batch("oldest", "cards-a")) {
                Claim::Answer(again) => assert_eq!(again, batch()),
                _ => panic!("the oldest batch at the cap is answered from memory"),
            }
            assert!(matches!(
                now(store.claim_batch("oldest", "cards-b")),
                Claim::Conflict
            ));
        }
        for id in &ids {
            assert!(
                matches!(now(store.claim_batch(id, "cards-a")), Claim::Answer(_)),
                "{id} was evicted by a repeat"
            );
        }
    }

    /// Scenario: A reserved request id whose press was refused, or whose caller went away before answering, is free again (review R1): a caller waiting on it gets the refusal, and a later repeat runs afresh; a waiting caller whose first caller vanished reserves the id itself (issue #2620).
    #[tokio::test]
    async fn typed_delivery_a_refused_or_abandoned_reservation_frees_its_id() {
        use futures_util::FutureExt;
        let store = TypedDeliveryStore::default();
        let first = run(now(store.claim_press("r", "press-a")));
        let mut waiting = Box::pin(store.claim_press("r", "press-a"));
        assert!((&mut waiting).now_or_never().is_none());
        let no = refused("r", CODE_QUEUE_FULL, "full");
        first.complete(no.clone(), false);
        match now(waiting) {
            Claim::Answer(shared) => assert_eq!(shared, no),
            _ => panic!("the waiting repeat shares the refusal"),
        }
        let retry = run(now(store.claim_press("r", "press-b")));
        let mut waiting = Box::pin(store.claim_press("r", "press-b"));
        assert!((&mut waiting).now_or_never().is_none());
        drop(retry);
        let taken_over = run(now(waiting));
        taken_over.complete(answer("t-2"), true);
        assert!(matches!(
            now(store.claim_press("r", "press-b")),
            Claim::Answer(_)
        ));
    }

    /// Scenario: An executed typed card batch reserves its batch id before any entry is pressed (review R1): a concurrent repeat of the same batch waits and shares the first answer, a different batch under the id is refused, and the batch ids are their own namespace beside the press ids (issue #2620).
    #[tokio::test]
    async fn typed_delivery_a_batch_id_is_reserved_and_shared() {
        use futures_util::FutureExt;
        let store = TypedDeliveryStore::default();
        let first = run(now(store.claim_batch("b", "cards-a")));
        let mut waiting = Box::pin(store.claim_batch("b", "cards-a"));
        assert!((&mut waiting).now_or_never().is_none());
        assert!(matches!(
            now(store.claim_batch("b", "cards-b")),
            Claim::Conflict
        ));
        let press = run(now(store.claim_press("b", "press")));
        drop(press);
        let result = crate::agent_cards::CardBatchResult {
            request_id: "b".into(),
            entries: Vec::new(),
        };
        first.complete(result.clone(), true);
        match now(waiting) {
            Claim::Answer(shared) => assert_eq!(shared, result),
            _ => panic!("the waiting repeat shares the first batch's answer"),
        }
    }

    #[test]
    fn the_ledger_fields_are_absent_for_an_inbox_press_and_read_back() {
        let none = serde_json::to_value(TypedLedger::default()).unwrap();
        assert_eq!(none, serde_json::json!({}));
        let inbox = serde_json::to_value(TypedLedger::inbox(None)).unwrap();
        assert_eq!(inbox, serde_json::json!({"route": "inbox"}));
        let why = serde_json::to_value(TypedLedger::inbox(Some(InboxReason::IntegrationOutdated)))
            .unwrap();
        assert_eq!(
            why,
            serde_json::json!({"route": "inbox", "inbox_reason": "integration_outdated"})
        );
        let newer: TypedLedger = serde_json::from_value(
            serde_json::json!({"route": "inbox", "inbox_reason": "from_a_newer_deck"}),
        )
        .unwrap();
        assert_eq!(newer.inbox_reason, Some(InboxReason::Unknown));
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
        store.hand_native(&d.id, "m-1".into(), 3);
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

    /// Scenario: Hand a native press over at one pane event epoch, and let the agent's receipt for it be read only later, after the agent's turn already ended (review R2). The press is delivered, and the generation's turn gate is the hand-over's epoch, not the epoch when the receipt was read, so a turn that ended before the receipt still releases the next press (issue #2620).
    #[test]
    fn typed_delivery_a_taken_native_press_gates_the_next_from_its_hand_over() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi".into(), None, post())
            .unwrap();
        assert_eq!(store.turn_gate("p", "a"), None);
        assert!(store.start_typing(&d.id));
        store.hand_native(&d.id, "m-1".into(), 7);
        assert_eq!(store.turn_gate("p", "a"), None, "not taken yet");
        store.native_taken(&d.id, None);
        let taken = store.get(&d.id).unwrap();
        assert_eq!(taken.state, TypedState::Delivered);
        assert_eq!(taken.ledger().typed_state, Some(TypedState::Delivered));
        assert_eq!(mark(&store), Some(TurnMark::Epoch(7)));
        assert!(store.open_of("p", "a").is_empty());
    }

    /// Scenario: Submit a typed press whose admission held at epoch 4 (review R3). It ends in the state given (or stays delivered when its prompt hook already said so), and the generation's turn gate is epoch 4, so the next typed press waits for the turn it started; a press that typed nothing sets no gate (issue #2620).
    #[test]
    fn typed_delivery_a_submitted_typed_press_gates_the_next_turn() {
        let store = TypedDeliveryStore::default();
        let d = store.enqueue("p", "a", "one".into(), None).unwrap();
        assert!(store.start_typing(&d.id));
        store.back_to_waiting(&d.id, WaitReason::AgentBusy);
        assert_eq!(store.turn_gate("p", "a"), None, "nothing typed, no gate");
        assert!(store.start_typing(&d.id));
        store.submitted(&d.id, TypedState::Unconfirmed, 4);
        assert_eq!(store.get(&d.id).unwrap().state, TypedState::Unconfirmed);
        assert_eq!(mark(&store), Some(TurnMark::Epoch(4)));
        let e = store.enqueue("p", "a", "two".into(), None).unwrap();
        assert!(store.start_typing(&e.id));
        // A hook settles only a press whose Enter was queued before it was
        // read (PR #2639 review).
        store.enter_queued(&e.id);
        assert!(store.note_prompt("a", "two", std::time::Instant::now()));
        store.submitted(&e.id, TypedState::Unconfirmed, 6);
        assert_eq!(store.get(&e.id).unwrap().state, TypedState::Delivered);
        assert_eq!(mark(&store), Some(TurnMark::Epoch(6)));
    }

    fn mark(store: &TypedDeliveryStore) -> Option<TurnMark> {
        store.turn_gate("p", "a").map(|gate| gate.mark)
    }

    /// Scenario: A native press is posted at one epoch, an unrelated turn runs, and only then does the agent's integration get approval to submit it (review R7). Once the agent takes it, the next press is measured against the approval, so a busy report from before it (the unrelated turn) does not count and one after it does; with no approval recorded the hand-over's epoch is used (issue #2620).
    #[test]
    fn typed_delivery_a_taken_native_press_is_measured_from_its_approved_submission() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi".into(), None, post())
            .unwrap();
        assert!(store.start_typing(&d.id));
        store.hand_native(&d.id, "m-1".into(), 2);
        let unrelated_busy = std::time::Instant::now();
        let approved = unrelated_busy + std::time::Duration::from_millis(5);
        store.native_taken(&d.id, Some(approved));
        let gate = store.turn_gate("p", "a").unwrap();
        assert_eq!(gate.mark, TurnMark::At(approved));
        let now = gate.since;
        assert!(
            gate.unfinished(9, Some(unrelated_busy), now),
            "a turn seen before the submission's approval is not the press's"
        );
        assert!(gate.unfinished(9, None, now));
        assert!(
            !gate.unfinished(9, Some(approved + std::time::Duration::from_millis(1)), now),
            "a turn seen after the approval is"
        );
    }

    /// Scenario: A press starts a real turn, but the agent's busy report for it arrives only after TURN_START_GRACE (review R9, A5-4). This pins the accepted trade of ruling 9: at the grace the gate reads finished, so the next press may go into that running turn; nothing in the gate sees the turn until the late report lands, and only then does the agent's own busy status hold the next press (issue #2620).
    #[test]
    fn typed_delivery_a_late_busy_report_past_the_grace_lets_the_next_press_in() {
        let since = std::time::Instant::now();
        let gate = TurnGate {
            mark: TurnMark::At(since),
            since,
        };
        let grace_over = since + TURN_START_GRACE;
        assert!(
            !gate.unfinished(0, None, grace_over),
            "the documented trade: a busy report later than the grace is not waited for"
        );
        let late_busy = grace_over + std::time::Duration::from_secs(1);
        assert!(
            !gate.unfinished(1, Some(late_busy), late_busy),
            "once the late report lands the turn reads started; the agent's busy status holds the next press from then"
        );
    }

    /// Scenario: A press's submission was consumed, but the agent never reports a busy turn for it, as a local command like /cost does (typed/017). The next press waits only TURN_START_GRACE from when the gate was set, for both kinds of mark, and a busy report after the mark ends the wait at once (issue #2620).
    #[test]
    fn typed_delivery_a_submission_with_no_turn_releases_the_gate_after_the_grace() {
        let since = std::time::Instant::now();
        let at = since;
        for mark in [TurnMark::Epoch(4), TurnMark::At(at)] {
            let gate = TurnGate { mark, since };
            assert!(gate.unfinished(4, None, since));
            assert!(gate.unfinished(
                4,
                None,
                since + TURN_START_GRACE - std::time::Duration::from_millis(1)
            ));
            assert!(
                !gate.unfinished(4, None, since + TURN_START_GRACE),
                "{mark:?}: no busy report within the grace is no turn"
            );
        }
        let busy_later = at + std::time::Duration::from_millis(1);
        assert!(
            !TurnGate {
                mark: TurnMark::Epoch(4),
                since
            }
            .unfinished(5, None, since)
        );
        assert!(
            !TurnGate {
                mark: TurnMark::At(at),
                since
            }
            .unfinished(0, Some(busy_later), since)
        );
    }

    #[test]
    fn the_prompt_hook_delivers_typed_presses_only() {
        let store = TypedDeliveryStore::default();
        let d = store
            .enqueue_native("p", "a", "hi there".into(), None, post())
            .unwrap();
        assert!(store.start_typing(&d.id));
        assert!(!store.note_prompt("a", "hi there", std::time::Instant::now()));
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
