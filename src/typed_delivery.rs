//! Issue #2620: typed delivery of what the user pressed or wrote — a Fleet
//! control, a "Message the dispatcher" message, an agent card's action — into
//! the receiving agent's input box, submitted as the user's own keystrokes
//! are, so the agent receives an ordinary user turn rather than an inbox
//! message its harness labels as automated.
//!
//! **Skeleton.** This module holds the wire of
//! [`crate::daemon_protocol::AttachRequest::TypedPress`],
//! [`crate::daemon_protocol::AttachRequest::TypedCardActionBatch`] and
//! [`crate::daemon_protocol::AttachRequest::CancelTypedPress`], and the
//! signatures of the pure policy the daemon will run. The daemon answers all
//! three with [`NOT_IMPLEMENTED`] until the delivery itself lands; nothing here
//! writes to a pane yet.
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

/// What the daemon answers each typed verb with until typed delivery is
/// implemented.
pub const NOT_IMPLEMENTED: &str =
    "typed delivery is not implemented yet (issue #2620); nothing was sent";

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
}
