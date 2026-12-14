//! PRD #1631: the question an agent is waiting on, and the answer the deck
//! sends back.
//!
//! The daemon keeps one [`PendingQuestion`] per agent session
//! (`crate::state::SessionState::pending_question`) and carries it on the
//! snapshot (`crate::state::SessionSnapshot::pending_question`). It is built by
//! the agent's own PRODUCER — the deck's hook process, the OpenCode plugin's
//! `await-answer` child, the Pi extension — from what the agent reported, plus
//! the per-agent, per-version option tables in
//! [`crate::agent_registry::AgentSpec::questions`] for options an agent draws
//! on screen but never reports. The deck never reads the screen.
//!
//! A client answers with `AttachRequest::AnswerQuestion`, naming options by
//! index. The daemon validates the answer against the stored question
//! ([`PendingQuestion::validate`]) and answers through one of two channels
//! ([`AnswerChannel`]): **held** — a producer holds a hook-socket connection
//! open for this question and the daemon writes a [`QuestionReply`] down it,
//! which the producer turns into the agent's own decision format
//! ([`claude_decision`], [`opencode_reply`], [`pi_value`]) — or **keys** — the
//! daemon types the keys the option table names ([`answer_keys`]).
//!
//! **Every text field is untrusted agent or model output**
//! (`docs/develop/voice-first-design.md` §6): [`PendingQuestion::sanitized`]
//! caps and strips it on arrival, it is shown verbatim and never interpreted,
//! and a producer maps an answer back onto its OWN copy of the payload by index
//! rather than trusting a label that crossed the socket.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent_registry::{MenuKind, QuestionTables, TableOption, TableWhen};
use crate::event::AgentType;

/// Longest question prompt kept, in bytes.
pub const MAX_PROMPT_BYTES: usize = 500;
/// Longest header or option label kept, in bytes.
pub const MAX_LABEL_BYTES: usize = 120;
/// Longest option description, scope or tool detail kept, in bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 300;
/// Most questions one form may carry; a longer form shows its first ones and
/// is keyboard-only ([`PendingQuestion::sanitized`]).
pub const MAX_QUESTIONS: usize = 8;
/// Most options one question may carry of its own — the ones its agent's
/// payload lists, not the ones the deck appends from its tables. A question
/// with more makes its whole form keyboard-only ([`own_options_fit`]).
pub const MAX_OPTIONS: usize = 16;
/// Most options the deck appends to a question's own: Claude Code's
/// "Type something." and "Chat about this" (through 2.1.337).
pub const MAX_APPENDED_OPTIONS: usize = 2;
/// The options a Codex form question can be answered with by one digit,
/// `1`-`9` [read from Codex 0.160.0's `request_user_input` source].
pub const CODEX_DIGIT_OPTIONS: u32 = 9;
/// Whether a question of `own` options of its own fits [`MAX_OPTIONS`]. A
/// producer whose payload has a question that does not makes the whole form
/// keyboard-only (PR #1698 review): offering the first sixteen alone would let
/// a user who heard a partial list ask for an option that was never offered,
/// and answer by label the options they did hear while the rest stay hidden.
fn own_options_fit(own: usize) -> bool {
    own <= MAX_OPTIONS
}

/// Longest question id accepted. An id is a routing key, so an id that is too
/// long or carries anything outside `[A-Za-z0-9_-]` drops the whole question
/// rather than being repaired.
pub const MAX_ID_CHARS: usize = 128;
/// Longest free-text answer a client may send, in characters.
pub const MAX_ANSWER_TEXT_CHARS: usize = 2000;

/// The question an agent is waiting on. Every text field is UNTRUSTED agent or
/// model output: capped by [`Self::sanitized`], shown verbatim, never
/// interpreted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingQuestion {
    /// The agent's own id where it has one (OpenCode's request id, the
    /// `tool_use_id` of Codex's `request_user_input`), else minted by the
    /// producer with [`mint_question_id`] — the Claude hook and the Pi
    /// extension mint it, so the held channel and the snapshot agree on it
    /// without a round trip.
    pub id: String,
    pub kind: QuestionKind,
    /// At least one. One entry for a permission prompt or a single menu; one
    /// per question for a form.
    pub questions: Vec<Question>,
    /// When the producer saw the question, in milliseconds since the Unix
    /// epoch.
    pub raised_at_ms: i64,
    /// What a permission or plan prompt is about. `None` for a choice form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<QuestionTool>,
    /// How the daemon will answer. A client reads `Unsupported` as "this one is
    /// answered by keyboard".
    pub channel: AnswerChannel,
    /// Set when the question came from a subagent's event
    /// ([`crate::event::SUBAGENT_ID_METADATA_KEY`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_id: Option<String>,
    /// PRD #1631 (audit A4): the daemon's revision of this question — which
    /// registration of it on its pane an answer is bound to. Minted by the
    /// daemon when it ingests the question (a held question's is its hold's
    /// generation) and never taken from a producer, so a question replaced
    /// under the same id, by another registration or with other content,
    /// carries another revision. A repeat of the pending question with the same
    /// id and content keeps it. A client echoes it on `AnswerQuestion`; the
    /// daemon refuses an answer whose revision is not the pending one, and its
    /// own delivery — the held reply and every typed key — is checked against
    /// it. `None` on a producer's copy, and on the TUI's own state before the
    /// daemon's stamped frame arrives. Additive optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// PRD #1666 part 3 (Q35, OQ6): the daemon accepted an answer to this
    /// question and holds it until it can write it, so a client shows it as
    /// queued. Its outcome is an [`AnswerSettlement`] on the snapshot, never
    /// this flag clearing. Additive: an older reader ignores it and a
    /// newer one reads its absence as not queued. Set while a fence holds
    /// a key of the answer (Q35-17), and kept by a repeat of the question at
    /// the same revision.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answer_queued: bool,
}

/// PRD #1666 part 3 (Q35): how many [`AnswerSettlement`]s a pane's snapshot
/// keeps for one agent generation, newest first.
pub const MAX_ANSWER_SETTLEMENTS: usize = 8;

/// PRD #1666 part 3 (Q35): how long one [`AnswerSettlement`] stays on the
/// snapshot after its answer settled.
pub const ANSWER_SETTLEMENT_RETENTION: std::time::Duration = std::time::Duration::from_secs(120);

/// PRD #1666 part 3 (Q35): what became of an answer the daemon held, named by
/// the `client_token` its request carried
/// (`crate::daemon_protocol::AttachRequest::AnswerQuestion`), so a client
/// whose own request timed out learns the outcome of its own answer and of no
/// other. A request without a token settles no entry, and neither does an
/// answer no fence held (Q35-17).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerSettlement {
    pub question_id: String,
    /// The question's revision ([`PendingQuestion::revision`]) the answer was
    /// accepted against.
    pub revision: u64,
    pub client_token: u64,
    pub outcome: SettlementOutcome,
}

/// What an [`AnswerSettlement`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettlementOutcome {
    /// The whole answer was written to the agent.
    Written,
    /// Part of it was written before the write failed.
    Partial,
    /// A newer question replaced this one before the answer was written.
    Superseded,
    /// The agent generation ended before the answer was written.
    Retired,
    /// The write failed and nothing of it was written.
    WriteFailed,
    /// An outcome a newer daemon names: a client reads it as unconfirmed.
    #[serde(other)]
    Unknown,
}

/// The tool a permission or plan prompt asks about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionTool {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The `tool_use_id` of the call the question is about, so that call's
    /// own `ToolEnd` clears exactly this question: the producer's when it had
    /// one (Codex's `request_user_input`, OpenCode's `callID`), else the one
    /// the state tied the question to from the call's `ToolStart`
    /// ([`crate::state`]'s `question_call`, PR #1698 review).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    /// Allow, always allow or deny a tool use.
    Permission,
    /// Multiple choice: one question or a form.
    Choice,
    /// Claude Code's plan approval (`ExitPlanMode`).
    Plan,
    /// A yes/no confirmation (Pi's `ctx.ui.confirm`).
    Confirm,
    /// A kind this build does not know. Deserialize-only; a client treats it
    /// as keyboard-only.
    #[serde(other)]
    Unknown,
}

/// One question of a form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    /// In on-screen order.
    pub options: Vec<QuestionOption>,
    /// Several options may be chosen together (Claude's `multiSelect`,
    /// OpenCode's `multiple`). Codex reports no such field.
    #[serde(default)]
    pub multi_select: bool,
}

/// One option of a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    /// 1-based: the number the agent draws beside it, or the left-to-right
    /// position for a button row with no numbers (OpenCode's permission).
    pub index: u32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub role: OptionRole,
    /// The deck cannot pick this one — its keys are unknown, or the channel
    /// cannot express it. Shown, never sendable.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyboard_only: bool,
    /// For [`OptionRole::AllowAlways`]: what "always" covers, for the
    /// confirmation the client shows first. May embed untrusted path or
    /// pattern text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// PR #1698: the agent may or may not draw this option, on something the
    /// payload does not say — Claude Code's "Yes, and switch to auto mode".
    /// Where it is left out, every option after it is drawn one number lower
    /// than its `index`, so a client does not take those numbers as answers
    /// ([`Question::screen_numbers`]). Additive: a build that does not know
    /// it reads the option as before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maybe_hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionRole {
    AllowOnce,
    AllowAlways,
    Deny,
    Choice,
    /// The user's own words: the answer carries text.
    FreeText,
    /// Deserialize-only; never answerable.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerChannel {
    /// A producer holds a hook-socket connection open for this question.
    Held,
    /// The daemon types the keys the agent's option table names.
    Keys,
    /// The deck cannot answer this question.
    Unsupported,
    /// Deserialize-only; treated as unsupported.
    #[serde(other)]
    Unknown,
}

impl Question {
    /// PR #1698: every number the agent may draw beside `option`, lowest
    /// first — its `index`, and one lower for each option before it that the
    /// agent may leave out ([`QuestionOption::maybe_hidden`]).
    pub fn screen_numbers(&self, option: &QuestionOption) -> Vec<u32> {
        let hidden_before = self
            .options
            .iter()
            .filter(|o| o.maybe_hidden && o.index < option.index)
            .count() as u32;
        (option.index.saturating_sub(hidden_before).max(1)..=option.index).collect()
    }

    /// Whether the number beside `option` is its `index` whatever the agent
    /// draws: it is not an option the agent may leave out, and none before it
    /// is.
    pub fn number_certain(&self, option: &QuestionOption) -> bool {
        !option.maybe_hidden && self.screen_numbers(option).len() == 1
    }
}

impl QuestionOption {
    /// Whether a client may send this option, ignoring the channel.
    pub fn answerable(&self) -> bool {
        !self.keyboard_only && self.role != OptionRole::Unknown
    }
}

/// The answer to one question of a form, as a client sends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    /// 0-based into [`PendingQuestion::questions`].
    pub question_index: u32,
    /// [`QuestionOption::index`] values (1-based).
    pub option_indices: Vec<u32>,
    /// Only with a [`OptionRole::FreeText`] option, at most
    /// [`MAX_ANSWER_TEXT_CHARS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// An answer the daemon validated, resolved against the stored question. A
/// producer maps it back onto its own payload by `option_indices`; `labels`
/// and `roles` are the deck's copy, for logs and for producers with no
/// payload of their own to consult.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAnswer {
    pub question_index: u32,
    pub option_indices: Vec<u32>,
    pub labels: Vec<String>,
    pub roles: Vec<OptionRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// Why the daemon refused an `AnswerQuestion`. Carried on
/// `AttachResponse::answer_refusal`, so a client never branches on error text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum AnswerRefusal {
    AgentNotFound,
    NoPendingQuestion,
    /// The id named is not the question pending now.
    Stale {
        #[serde(default)]
        current_id: Option<String>,
    },
    /// The answer does not fit the question: an index out of range, a question
    /// missing or answered twice, a single-select question given other than
    /// one option, text without a free-text option or the other way round.
    InvalidAnswer {
        #[serde(default)]
        detail: String,
    },
    /// A chosen option is keyboard-only.
    KeyboardOnly,
    /// An "always" option without the client's confirmation.
    AlwaysNotConfirmed,
    /// The deck cannot answer this question.
    Unsupported,
    /// The held channel closed before the answer reached it.
    ChannelGone,
    /// Typing the keys failed or was refused part way. When at least one key
    /// went in, the question is left pending but keyboard-only.
    WriteFailed {
        #[serde(default)]
        detail: String,
    },
    /// The keys channel would type into a pane the user has typed into since
    /// the question arrived, so the keys could land on a prompt that has
    /// already moved on — a form partly answered by keyboard, or a prompt
    /// already dismissed. The user finishes it by keyboard.
    KeyboardStarted,
    /// The answer reached a producer that reports whether the agent took it
    /// (OpenCode's plugin), and no report came back in time: the agent may or
    /// may not have it. The user checks the agent before answering again.
    Unconfirmed,
    /// Another answer to the same agent is still being sent. Refused at once
    /// rather than queued behind it: once that answer lands, the question this
    /// one names is gone or changed. Nothing was sent.
    AnswerInProgress,
    #[serde(other)]
    Unknown,
}

impl std::fmt::Display for AnswerRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AgentNotFound => write!(f, "no such agent"),
            Self::NoPendingQuestion => write!(f, "no question is pending"),
            Self::Stale { .. } => write!(f, "that question is no longer the pending one"),
            Self::InvalidAnswer { detail } => write!(f, "invalid answer: {detail}"),
            Self::KeyboardOnly => write!(f, "that option has to be answered by keyboard"),
            Self::AlwaysNotConfirmed => write!(f, "always-allow was not confirmed"),
            Self::Unsupported => write!(f, "this question has to be answered by keyboard"),
            Self::ChannelGone => write!(f, "the agent stopped waiting for that answer"),
            Self::WriteFailed { detail } => write!(f, "could not send the answer: {detail}"),
            Self::KeyboardStarted => write!(
                f,
                "the agent's terminal was typed into after it asked; finish the answer by keyboard"
            ),
            Self::Unconfirmed => write!(
                f,
                "the agent did not confirm it took the answer; it may have — check the agent"
            ),
            Self::AnswerInProgress => write!(f, "another answer to this agent is being sent"),
            Self::Unknown => write!(f, "refused"),
        }
    }
}

/// What the daemon writes down a held connection: one JSON line, then close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionReply {
    pub question_id: String,
    pub outcome: ReplyOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<ResolvedAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ReleaseReason>,
}

/// PRD #1631: what a producer that asked to acknowledge (`QuestionSignal::ack`)
/// writes back after an answered [`QuestionReply`] — one JSON line saying
/// whether the agent accepted the answer it was handed (OpenCode's reply API
/// taking the POST), and if not, why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplyAck {
    pub delivered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// The longest acknowledgement detail the daemon passes on, in bytes.
pub const MAX_ACK_DETAIL_BYTES: usize = 200;

impl ReplyAck {
    /// The detail as the daemon passes it on: capped, stripped of control and
    /// bidi characters, and never empty.
    pub fn detail_for_client(&self) -> String {
        let detail = clean(
            self.detail.as_deref().unwrap_or_default(),
            MAX_ACK_DETAIL_BYTES,
            false,
        );
        if detail.is_empty() {
            "no reason given".to_string()
        } else {
            detail
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyOutcome {
    Answered,
    Released,
    /// The daemon holds the question: the reply that ends the hold follows on
    /// the same connection. Sent only to a producer that asked for it
    /// ([`crate::event::QuestionSignal::confirm_hold`]).
    Held,
    #[serde(other)]
    Unknown,
}

/// Why a held connection was let go without an answer. Every reason means the
/// same thing to a producer — exit with no decision — and is kept for logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseReason {
    /// A newer question replaced this one.
    Superseded,
    /// The agent moved on (a new turn, an idle, an end).
    Cleared,
    /// The agent reported the question answered by keyboard.
    AnsweredElsewhere,
    Shutdown,
    /// The question was not held: `hold` was false, or it did not survive
    /// sanitizing.
    NotHeld,
    /// The daemon's provenance gate refused the message (issue #1077), so the
    /// event was NOT applied. A producer falls back to sending it as a plain
    /// event, without the question, so the card still shows what happened.
    Refused,
    #[serde(other)]
    Unknown,
}

impl QuestionReply {
    pub fn answered(question_id: &str, answers: Vec<ResolvedAnswer>) -> Self {
        Self {
            question_id: question_id.to_string(),
            outcome: ReplyOutcome::Answered,
            answers,
            reason: None,
        }
    }

    pub fn released(question_id: &str, reason: ReleaseReason) -> Self {
        Self {
            question_id: question_id.to_string(),
            outcome: ReplyOutcome::Released,
            answers: Vec::new(),
            reason: Some(reason),
        }
    }

    /// The line a daemon writes when it starts holding `question_id` for a
    /// producer that asked to be told ([`ReplyOutcome::Held`]).
    pub fn held(question_id: &str) -> Self {
        Self {
            question_id: question_id.to_string(),
            outcome: ReplyOutcome::Held,
            answers: Vec::new(),
            reason: None,
        }
    }

    /// Whether the daemon refused the message outright, so the event it
    /// carried was not applied ([`ReleaseReason::Refused`]).
    pub fn refused(&self) -> bool {
        self.outcome == ReplyOutcome::Released && self.reason == Some(ReleaseReason::Refused)
    }

    /// The answers, when this reply answers `question_id` — `None` for a
    /// release, or for a reply naming another question, which a producer must
    /// never act on.
    pub fn answers_for(&self, question_id: &str) -> Option<&[ResolvedAnswer]> {
        (self.outcome == ReplyOutcome::Answered && self.question_id == question_id)
            .then_some(self.answers.as_slice())
    }
}

/// Whether `id` may name a question: 1 to [`MAX_ID_CHARS`] of `[A-Za-z0-9_-]`.
pub fn is_valid_question_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_CHARS
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A fresh deck-minted question id: `q-` and 32 lowercase hex digits.
pub fn mint_question_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        // No OS randomness: fall back to the clock and the pid. Uniqueness
        // among one pane's questions is all an id needs; it is not a secret.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        bytes[..16].copy_from_slice(&(nanos ^ u128::from(std::process::id())).to_le_bytes());
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("q-{hex}")
}

fn clean(raw: &str, max_bytes: usize, keep_newlines: bool) -> String {
    let stripped = crate::untrusted_text::strip_control_and_bidi(raw, keep_newlines);
    crate::submitted_prompt::truncate_on_char_boundary(stripped.trim(), max_bytes)
}

fn clean_opt(raw: Option<String>, max_bytes: usize) -> Option<String> {
    raw.map(|s| clean(&s, max_bytes, false))
        .filter(|s| !s.is_empty())
}

impl PendingQuestion {
    /// The question with every text field capped and stripped of control and
    /// bidi characters, or `None` when it cannot be used at all: a bad id, no
    /// questions, or a question with no options. Applied by the daemon on
    /// arrival, and by every reader of an event, so a hostile producer cannot
    /// put anything else on the snapshot.
    pub fn sanitized(self) -> Option<Self> {
        if !is_valid_question_id(&self.id) {
            return None;
        }
        // A form longer than the deck shows stays on the card, its first
        // questions shown, but keyboard-only: an answer to the questions shown
        // would be sent as the whole form's (PR #1698 review). So does a
        // question with more options than the deck shows: its producer has
        // already made the form keyboard-only past MAX_OPTIONS of its own
        // ([`own_options_fit`]), and this cap leaves room for the options the
        // deck appends, so a cut here only ever comes from a producer that
        // did not.
        let shown_options = MAX_OPTIONS + MAX_APPENDED_OPTIONS;
        let mut keyboard_only = self.questions.len() > MAX_QUESTIONS;
        let mut questions = Vec::new();
        for question in self.questions.into_iter().take(MAX_QUESTIONS) {
            keyboard_only |= question.options.len() > shown_options;
            let options: Vec<QuestionOption> = question
                .options
                .into_iter()
                .take(shown_options)
                .map(|option| QuestionOption {
                    index: option.index,
                    label: clean(&option.label, MAX_LABEL_BYTES, false),
                    description: clean_opt(option.description, MAX_DESCRIPTION_BYTES),
                    role: option.role,
                    keyboard_only: option.keyboard_only,
                    scope: clean_opt(option.scope, MAX_DESCRIPTION_BYTES),
                    maybe_hidden: option.maybe_hidden,
                })
                .collect();
            if options.is_empty() {
                return None;
            }
            // Option indices are routing keys too: each must be unique within
            // its question, or an answer could not name one unambiguously.
            let mut seen = std::collections::HashSet::new();
            if !options.iter().all(|o| o.index >= 1 && seen.insert(o.index)) {
                return None;
            }
            // An option numbered out of turn leaves a number the deck knows no
            // option for — a producer left one out, as [`PayloadOptions`] does
            // for an entry it could not read — so the whole form is
            // keyboard-only (PR #1698 review), whether or not the producer
            // already said so.
            keyboard_only |= options
                .iter()
                .enumerate()
                .any(|(i, o)| o.index != i as u32 + 1);
            questions.push(Question {
                prompt: clean(&question.prompt, MAX_PROMPT_BYTES, true),
                header: clean_opt(question.header, MAX_LABEL_BYTES),
                options,
                multi_select: question.multi_select,
            });
        }
        if questions.is_empty() {
            return None;
        }
        let tool = self.tool.map(|tool| QuestionTool {
            name: clean(&tool.name, MAX_LABEL_BYTES, false),
            detail: clean_opt(tool.detail, MAX_DESCRIPTION_BYTES),
            use_id: tool.use_id.filter(|id| is_valid_question_id(id)),
        });
        Some(Self {
            id: self.id,
            kind: self.kind,
            questions,
            raised_at_ms: self.raised_at_ms,
            tool,
            channel: if keyboard_only {
                AnswerChannel::Unsupported
            } else {
                self.channel
            },
            subagent_id: clean_opt(self.subagent_id, MAX_LABEL_BYTES),
            revision: self.revision,
            answer_queued: false,
        })
    }

    /// PRD #1631 (audit A4): whether `other` is this same question raised
    /// again — every field equal except when it was raised, how the deck would
    /// answer it, and its revision, none of which a repeat of one prompt
    /// changes. Nor is the call it is tied to ([`QuestionTool::use_id`]): the
    /// pending copy may carry the one the state tied it to, which the
    /// producer's repeat does not name (PR #1698 review).
    pub fn same_content(&self, other: &Self) -> bool {
        let bare = |q: &Self| Self {
            raised_at_ms: 0,
            channel: AnswerChannel::Unknown,
            revision: None,
            // The daemon's mark (Q35-17), not the producer's content.
            answer_queued: false,
            tool: q.tool.clone().map(|tool| QuestionTool {
                use_id: None,
                ..tool
            }),
            ..q.clone()
        };
        bare(self) == bare(other)
    }

    /// Whether any option of this question can be answered by the deck at all.
    pub fn has_answerable_option(&self) -> bool {
        matches!(self.channel, AnswerChannel::Held | AnswerChannel::Keys)
            && self
                .questions
                .iter()
                .any(|q| q.options.iter().any(QuestionOption::answerable))
    }

    /// Validate a client's answer against this question and resolve it.
    ///
    /// Refusal order, after the caller has matched the agent and the id: the
    /// whole form first (every question answered exactly once, each choice a
    /// real option of its question, single-select given exactly one, text
    /// only with a free-text option), then keyboard-only options, then the
    /// "always" confirmation, then the channel.
    pub fn validate(
        &self,
        answers: &[QuestionAnswer],
        confirmed_always: bool,
    ) -> Result<Vec<ResolvedAnswer>, AnswerRefusal> {
        let invalid = |detail: String| AnswerRefusal::InvalidAnswer { detail };
        let mut by_question: Vec<Option<&QuestionAnswer>> = vec![None; self.questions.len()];
        for answer in answers {
            let slot = by_question
                .get_mut(answer.question_index as usize)
                .ok_or_else(|| invalid(format!("no question {}", answer.question_index)))?;
            if slot.is_some() {
                return Err(invalid(format!(
                    "question {} answered twice",
                    answer.question_index
                )));
            }
            *slot = Some(answer);
        }
        let mut resolved = Vec::with_capacity(self.questions.len());
        let mut chosen = Vec::new();
        for (index, (question, answer)) in self.questions.iter().zip(&by_question).enumerate() {
            let answer = answer.ok_or_else(|| invalid(format!("question {index} not answered")))?;
            if answer.option_indices.is_empty() {
                return Err(invalid(format!("question {index}: no option chosen")));
            }
            if !question.multi_select && answer.option_indices.len() != 1 {
                return Err(invalid(format!(
                    "question {index} takes exactly one option"
                )));
            }
            let mut options = Vec::with_capacity(answer.option_indices.len());
            for option_index in &answer.option_indices {
                if options
                    .iter()
                    .any(|o: &&QuestionOption| o.index == *option_index)
                {
                    return Err(invalid(format!(
                        "question {index}: option {option_index} chosen twice"
                    )));
                }
                let option = question
                    .options
                    .iter()
                    .find(|o| o.index == *option_index)
                    .ok_or_else(|| {
                        invalid(format!("question {index} has no option {option_index}"))
                    })?;
                options.push(option);
            }
            let free_text = options.iter().any(|o| o.role == OptionRole::FreeText);
            if free_text && options.len() != 1 {
                return Err(invalid(format!(
                    "question {index}: a free-text option is chosen on its own"
                )));
            }
            let text = match (&answer.text, free_text) {
                (Some(text), true) => {
                    let text = crate::untrusted_text::strip_control_and_bidi(text, true);
                    let text = text.trim();
                    if text.is_empty() {
                        return Err(invalid(format!("question {index}: the free text is empty")));
                    }
                    if text.chars().count() > MAX_ANSWER_TEXT_CHARS {
                        return Err(invalid(format!(
                            "question {index}: the free text is over {MAX_ANSWER_TEXT_CHARS} characters"
                        )));
                    }
                    Some(text.to_string())
                }
                (None, true) => {
                    return Err(invalid(format!(
                        "question {index}: a free-text option needs the text"
                    )));
                }
                (Some(_), false) => {
                    return Err(invalid(format!(
                        "question {index}: text is only for a free-text option"
                    )));
                }
                (None, false) => None,
            };
            chosen.extend(options.iter().copied());
            resolved.push(ResolvedAnswer {
                question_index: index as u32,
                option_indices: options.iter().map(|o| o.index).collect(),
                labels: options.iter().map(|o| o.label.clone()).collect(),
                roles: options.iter().map(|o| o.role).collect(),
                text,
            });
        }
        if chosen.iter().any(|o| !o.answerable()) {
            return Err(AnswerRefusal::KeyboardOnly);
        }
        if !confirmed_always && chosen.iter().any(|o| o.role == OptionRole::AllowAlways) {
            return Err(AnswerRefusal::AlwaysNotConfirmed);
        }
        if !matches!(self.channel, AnswerChannel::Held | AnswerChannel::Keys) {
            return Err(AnswerRefusal::Unsupported);
        }
        Ok(resolved)
    }
}

// ---------------------------------------------------------------------------
// Option tables → options
// ---------------------------------------------------------------------------

/// The table options for `menu` that apply under `when`, as question options
/// numbered from `first_index`. When answers are typed, a table that does not
/// cover `version` lists its options keyboard-only. Held hook decisions and
/// plugin replies keep their answerability independently of menu keystrokes.
fn table_options(
    tables: Option<&QuestionTables>,
    menu: MenuKind,
    version: Option<(u64, u64, u64)>,
    channel: AnswerChannel,
    first_index: u32,
    when: &dyn Fn(TableWhen) -> bool,
    fill: &dyn Fn(&str) -> String,
) -> Vec<QuestionOption> {
    let Some(tables) = tables else {
        return Vec::new();
    };
    let covered = version.is_none_or(|v| v >= tables.verified_from)
        && (channel != AnswerChannel::Keys || tables.covers(version));
    tables
        .menu(menu)
        .iter()
        .filter(|option| when(option.when) && option.drawn_on(version))
        .enumerate()
        .map(|(i, option)| table_option(option, first_index + i as u32, covered, fill))
        .collect()
}

fn table_option(
    option: &TableOption,
    index: u32,
    covered: bool,
    fill: &dyn Fn(&str) -> String,
) -> QuestionOption {
    QuestionOption {
        index,
        label: fill(option.label),
        description: None,
        role: option.role,
        keyboard_only: option.keyboard_only || !covered,
        scope: option.scope.map(fill),
        maybe_hidden: option.maybe_hidden,
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The options a payload lists for one question.
struct PayloadOptions {
    /// Every entry the deck could read, numbered by its place in the list
    /// from 1 — so an entry it could not read leaves a gap rather than moving
    /// the number of every option after it.
    options: Vec<QuestionOption>,
    /// How many entries the payload lists, read or not.
    listed: usize,
}

impl PayloadOptions {
    /// Whether every entry was read. A question with one the deck could not
    /// read makes its whole form keyboard-only (PR #1698 review): the agent
    /// draws an option the deck does not know, so an answer could name the
    /// wrong one — Codex's digit, or the label a reply maps an index to.
    fn all_read(&self) -> bool {
        self.options.len() == self.listed
    }

    /// The labels by index from 1, or `None` when an entry was not read.
    fn labels(self) -> Option<Vec<String>> {
        self.all_read()
            .then(|| self.options.into_iter().map(|o| o.label).collect())
    }
}

/// The options a payload lists for one question: `options[] = {label,
/// description}`. An entry that is neither a string nor carries a string
/// `label` is not read ([`PayloadOptions::all_read`]).
fn payload_options(question: &Value) -> PayloadOptions {
    let listed = question
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let options = listed
        .iter()
        .enumerate()
        .filter_map(|(i, option)| {
            // OpenCode, Claude and Codex all send objects; a bare string is
            // accepted too, for Pi-shaped lists.
            let label = option
                .as_str()
                .or_else(|| str_field(option, "label"))?
                .to_string();
            Some(QuestionOption {
                index: i as u32 + 1,
                label,
                description: str_field(option, "description").map(str::to_string),
                role: OptionRole::Choice,
                keyboard_only: false,
                scope: None,
                maybe_hidden: false,
            })
        })
        .collect();
    PayloadOptions {
        options,
        listed: listed.len(),
    }
}

fn agent_tables(agent: &AgentType) -> Option<&'static QuestionTables> {
    crate::agent_registry::spec(agent).questions
}

/// When a table's version range does not cover the agent, a keys channel has
/// nothing verified to type.
fn channel_for(
    tables: Option<&QuestionTables>,
    version: Option<(u64, u64, u64)>,
    channel: AnswerChannel,
) -> AnswerChannel {
    match (channel, tables) {
        (AnswerChannel::Keys, Some(tables)) if !tables.covers(version) => {
            AnswerChannel::Unsupported
        }
        (AnswerChannel::Keys, None) => AnswerChannel::Unsupported,
        (channel, _) => channel,
    }
}

// ---------------------------------------------------------------------------
// Producers: Claude Code
// ---------------------------------------------------------------------------

/// What [`claude_permission_request`] built, and whether the hook should hold
/// its connection open for the answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltQuestion {
    pub question: PendingQuestion,
    pub hold: bool,
}

/// The suggestion kind that names Claude Code's option 2, from the first entry
/// of `permission_suggestions` — the one update that option applies.
fn claude_suggestion_when(suggestions: Option<&Value>) -> Option<(TableWhen, Value)> {
    let first = claude_always_update(suggestions)?;
    let when = match str_field(&first, "type") {
        Some("addDirectories") => TableWhen::SuggestionAddDirectories,
        Some("setMode") => TableWhen::SuggestionSetMode,
        _ => TableWhen::SuggestionOther,
    };
    Some((when, first))
}

/// PRD #1631 (audit A2): the ONE permission update Claude Code's "always"
/// option stands for — the first `permission_suggestions` entry, whose kind
/// also chooses the option's label. The held hook sends exactly this update
/// as `updatedPermissions` ([`claude_decision`]), and the confirmation the user
/// answers is written from it ([`claude_update_scope`]), so what is confirmed
/// and what is granted are the same thing. A later suggestion is never sent:
/// nothing on screen or in the confirmation describes it.
pub fn claude_always_update(suggestions: Option<&Value>) -> Option<Value> {
    suggestions?.as_array()?.first().cloned()
}

/// Where a Claude Code permission update is kept, as the end of a sentence —
/// `None` for a destination this build does not know, which the caller treats
/// as "cannot describe it".
fn claude_destination(update: &Value) -> Option<&'static str> {
    Some(match str_field(update, "destination")? {
        "session" => "for the rest of this session",
        "localSettings" => "in this project's local settings, for later sessions too",
        "projectSettings" => "in this project's shared settings, for everyone working in it",
        "userSettings" => "in your user settings, for every project",
        _ => return None,
    })
}

/// A Claude Code permission mode in words, for the label and the confirmation.
/// `None` for a mode this build does not know.
fn claude_mode(mode: &str) -> Option<(&'static str, &'static str)> {
    Some(match mode {
        "acceptEdits" => (
            "accept edits",
            "accept-edits mode: file edits without asking",
        ),
        "bypassPermissions" => (
            "bypass permissions",
            "bypass-permissions mode: every tool without asking",
        ),
        "plan" => ("plan mode", "plan mode"),
        "default" => ("the default mode", "the default permission mode"),
        "dontAsk" => (
            "don't ask",
            "don't-ask mode: anything not already allowed is denied",
        ),
        _ => return None,
    })
}

/// Whether `text` can be shown in a confirmation exactly as it is granted:
/// non-empty, already trimmed, nothing [`PendingQuestion::sanitized`] would
/// strip (control or bidi characters), and no `,` — the separator the scope
/// joins its targets with, so a target containing one would read as two.
fn scope_part_is_exact(text: &str) -> bool {
    !text.is_empty()
        && text.trim() == text
        && !text.contains(',')
        && crate::untrusted_text::strip_control_and_bidi(text, false) == text
}

/// PRD #1631 (audit A2): whether an "always" scope reaches the card exactly as
/// written — within [`MAX_DESCRIPTION_BYTES`] and unchanged by
/// [`PendingQuestion::sanitized`] — so the confirmation shows all of it.
fn scope_shown_whole(scope: &str) -> bool {
    scope.len() <= MAX_DESCRIPTION_BYTES && clean(scope, MAX_DESCRIPTION_BYTES, false) == scope
}

/// PRD #1631 (audit A2): give each "always" option the scope its producer
/// wrote from what the answer will grant, or — when there is none that can be
/// shown whole — make it keyboard-only with nothing to confirm.
fn settle_always_scope(options: &mut [QuestionOption], scope: Option<String>) {
    // A keyboard-only option is never sent, so it grants nothing to confirm:
    // Claude's "switch to auto mode" stays without the suggestion's scope.
    for option in options
        .iter_mut()
        .filter(|o| o.role == OptionRole::AllowAlways && !o.keyboard_only)
    {
        match &scope {
            Some(scope) => option.scope = Some(scope.clone()),
            None => {
                option.keyboard_only = true;
                option.scope = None;
            }
        }
    }
}

/// PRD #1631 (audit A2): what one Claude Code permission update grants, in
/// words, for the "always allow" confirmation — written from the update's own
/// `type`, `mode`, `destination`, `directories` and `rules`, never from a
/// table. `None` when the update is anything this build cannot describe
/// faithfully (an unknown type, mode or destination, a rule that is not an
/// allow, an empty list) or cannot show COMPLETELY: a target the snapshot's
/// sanitizing would alter or that reads ambiguously
/// ([`scope_part_is_exact`]), or a whole sentence longer than
/// [`MAX_DESCRIPTION_BYTES`], which the snapshot would cut. The option is then
/// keyboard-only, and [`claude_decision`] refuses to send it — so no grant
/// ever reaches past what the confirmation displayed.
pub fn claude_update_scope(update: &Value) -> Option<String> {
    let scope = claude_update_scope_words(update)?;
    scope_shown_whole(&scope).then_some(scope)
}

fn claude_update_scope_words(update: &Value) -> Option<String> {
    let destination = claude_destination(update)?;
    let list = |key: &str| -> Option<Vec<&str>> {
        let items: Vec<&str> = update
            .get(key)?
            .as_array()?
            .iter()
            .map(|item| item.as_str().filter(|s| scope_part_is_exact(s)))
            .collect::<Option<_>>()?;
        (!items.is_empty()).then_some(items)
    };
    match str_field(update, "type")? {
        "addDirectories" => Some(format!(
            "access to {} {destination}",
            list("directories")?.join(", ")
        )),
        "setMode" => {
            let (_, words) = claude_mode(str_field(update, "mode")?)?;
            Some(format!("switching to {words}, {destination}"))
        }
        "addRules" => {
            if str_field(update, "behavior")? != "allow" {
                return None;
            }
            let rules = update
                .get("rules")?
                .as_array()?
                .iter()
                .map(|rule| {
                    let tool = str_field(rule, "toolName").filter(|t| scope_part_is_exact(t))?;
                    Some(match str_field(rule, "ruleContent") {
                        Some(content) if scope_part_is_exact(content) => {
                            format!("{tool}({content})")
                        }
                        Some(_) => return None,
                        None => tool.to_string(),
                    })
                })
                .collect::<Option<Vec<_>>>()?;
            if rules.is_empty() {
                return None;
            }
            Some(format!(
                "{} without asking, {destination}",
                rules.join(", ")
            ))
        }
        _ => None,
    }
}

/// Fill a Claude permission label's `{dir}` / `{mode}` placeholders from the
/// suggestion that names it.
fn claude_suggestion_fill(suggestion: &Value, template: &str) -> String {
    let dirs = suggestion
        .get("directories")
        .and_then(Value::as_array)
        .map(|dirs| {
            dirs.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let mode = str_field(suggestion, "mode")
        .map(|mode| claude_mode(mode).map_or(mode, |(label, _)| label))
        .unwrap_or_default();
    template.replace("{dir}", &dirs).replace("{mode}", mode)
}

/// Whether Claude Code's prompt for `tool_name` draws "Yes, and switch to auto
/// mode" in `permission_mode`, as far as the payload can tell: its Bash prompt
/// offers it in the `default` and `acceptEdits` modes [read from 2.1.296's
/// bundle]. Whether auto mode is available to the account is not in the
/// payload, so this can say yes for a prompt that leaves it out (see the
/// table entry in [`crate::agent_registry::CLAUDE_CODE_QUESTIONS`]).
fn claude_offers_auto_mode(tool_name: &str, permission_mode: Option<&str>) -> bool {
    tool_name == "Bash" && matches!(permission_mode, Some("default" | "acceptEdits"))
}

/// PRD #1631: the question a Claude Code `PermissionRequest` hook payload asks.
///
/// - `AskUserQuestion` → a [`QuestionKind::Choice`] form, one question per
///   `tool_input.questions[]`, the payload's options followed by the options
///   Claude Code appends on screen; held, and keyboard-only when a question
///   has more than [`MAX_OPTIONS`] of its own ([`own_options_fit`]) or one
///   the deck cannot read ([`PayloadOptions::all_read`]).
/// - `ExitPlanMode` → [`QuestionKind::Plan`], options from the table; answered
///   by keys, NOT held — a hook decision does not dismiss the plan dialog
///   [observed on 2.1.289].
/// - any other tool → [`QuestionKind::Permission`]: Yes, the "always" option
///   named by the payload's first `permission_suggestions` entry when there is
///   one — its scope written from that entry, or keyboard-only when it cannot
///   be described — then, for `Bash` in the `default` or `acceptEdits`
///   `permission_mode`, Claude's keyboard-only "Yes, and switch to auto mode",
///   and No; held.
///
/// `version` is the Claude Code version when known, probed by the hook.
#[allow(clippy::too_many_arguments)]
pub fn claude_permission_request(
    id: String,
    tool_name: &str,
    tool_input: Option<&Value>,
    tool_detail: Option<String>,
    permission_suggestions: Option<&Value>,
    permission_mode: Option<&str>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> BuiltQuestion {
    let tables = agent_tables(&AgentType::ClaudeCode);
    let no_fill = |s: &str| s.to_string();
    match tool_name {
        "AskUserQuestion" => {
            let mut keyboard_only = false;
            let questions = tool_input
                .and_then(|input| input.get("questions"))
                .and_then(Value::as_array)
                .map(|questions| {
                    questions
                        .iter()
                        .map(|question| {
                            let payload = payload_options(question);
                            keyboard_only |=
                                !own_options_fit(payload.listed) || !payload.all_read();
                            let next = payload.listed as u32 + 1;
                            let mut options = payload.options;
                            options.extend(table_options(
                                tables,
                                MenuKind::ChoiceAppended,
                                version,
                                AnswerChannel::Held,
                                next,
                                &|_| true,
                                &no_fill,
                            ));
                            Question {
                                prompt: str_field(question, "question").unwrap_or("").to_string(),
                                header: str_field(question, "header").map(str::to_string),
                                options,
                                multi_select: question
                                    .get("multiSelect")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            BuiltQuestion {
                question: PendingQuestion {
                    id,
                    kind: QuestionKind::Choice,
                    questions,
                    raised_at_ms,
                    // Named so the tool's own `ToolEnd` clears the form when
                    // the keyboard answers it.
                    tool: Some(QuestionTool {
                        name: tool_name.to_string(),
                        detail: None,
                        use_id: None,
                    }),
                    channel: if keyboard_only {
                        AnswerChannel::Unsupported
                    } else {
                        AnswerChannel::Held
                    },
                    subagent_id: None,
                    revision: None,
                    answer_queued: false,
                },
                hold: true,
            }
        }
        "ExitPlanMode" => {
            let options = table_options(
                tables,
                MenuKind::Plan,
                version,
                AnswerChannel::Keys,
                1,
                &|_| true,
                &no_fill,
            );
            BuiltQuestion {
                question: PendingQuestion {
                    id,
                    kind: QuestionKind::Plan,
                    questions: vec![Question {
                        prompt: "Approve Claude's plan?".to_string(),
                        header: None,
                        options,
                        multi_select: false,
                    }],
                    raised_at_ms,
                    tool: Some(QuestionTool {
                        name: tool_name.to_string(),
                        detail: None,
                        use_id: None,
                    }),
                    channel: channel_for(tables, version, AnswerChannel::Keys),
                    subagent_id: None,
                    revision: None,
                    answer_queued: false,
                },
                hold: false,
            }
        }
        _ => {
            let suggestion = claude_suggestion_when(permission_suggestions);
            let suggestion_value = suggestion.as_ref().map(|(_, v)| v.clone());
            let wanted = suggestion.as_ref().map(|(when, _)| *when);
            let fill = |template: &str| match &suggestion_value {
                Some(value) => claude_suggestion_fill(value, template),
                None => template.to_string(),
            };
            let auto_mode = claude_offers_auto_mode(tool_name, permission_mode);
            let mut options = table_options(
                tables,
                MenuKind::Permission,
                version,
                AnswerChannel::Held,
                1,
                &|when| {
                    when == TableWhen::Always
                        || Some(when) == wanted
                        || (when == TableWhen::AutoModeOffer && auto_mode)
                },
                &fill,
            );
            // The confirmation names exactly what the decision will send, or
            // the option cannot be sent at all (audit A2).
            settle_always_scope(
                &mut options,
                suggestion_value.as_ref().and_then(claude_update_scope),
            );
            BuiltQuestion {
                question: PendingQuestion {
                    id,
                    kind: QuestionKind::Permission,
                    questions: vec![Question {
                        prompt: format!("Allow {tool_name}?"),
                        header: None,
                        options,
                        multi_select: false,
                    }],
                    raised_at_ms,
                    tool: Some(QuestionTool {
                        name: tool_name.to_string(),
                        detail: tool_detail,
                        use_id: None,
                    }),
                    channel: AnswerChannel::Held,
                    subagent_id: None,
                    revision: None,
                    answer_queued: false,
                },
                hold: true,
            }
        }
    }
}

/// The `hookSpecificOutput` a held Claude Code `PermissionRequest` hook prints
/// for `reply`, or `None` when it must print nothing (a release, a reply for
/// another question, or an answer it cannot map onto the payload).
///
/// - Permission: allow-once → `allow`; always → `allow` with
///   `updatedPermissions` = the ONE update the option stands for, the payload's
///   first `permission_suggestions` entry verbatim ([`claude_always_update`];
///   [observed for `setMode`]), and nothing when [`claude_update_scope`] cannot
///   describe it; deny → `deny` with a message.
/// - Choice: `allow` with `updatedInput` = the payload's `tool_input` with
///   `answers` added — `updatedInput` REPLACES the input, so `questions` must
///   ride along unchanged [observed]. A single-select answer is the label, a
///   multi-select one an array of labels, a free-text one the text; labels come
///   from the payload by index, never from the reply.
pub fn claude_decision(
    question: &PendingQuestion,
    tool_input: Option<&Value>,
    permission_suggestions: Option<&Value>,
    reply: &QuestionReply,
) -> Option<Value> {
    let answers = reply.answers_for(&question.id)?;
    let decision = match question.kind {
        QuestionKind::Permission => {
            let role = answers.first()?.roles.first().copied()?;
            match role {
                OptionRole::AllowOnce => serde_json::json!({"behavior": "allow"}),
                OptionRole::AllowAlways => {
                    // Exactly the one update the option stands for, and only
                    // one the confirmation could describe (audit A2).
                    let update = claude_always_update(permission_suggestions)?;
                    claude_update_scope(&update)?;
                    serde_json::json!({
                        "behavior": "allow",
                        "updatedPermissions": [update],
                    })
                }
                OptionRole::Deny => serde_json::json!({
                    "behavior": "deny",
                    "message": "The user declined this request.",
                }),
                _ => return None,
            }
        }
        QuestionKind::Choice => {
            let input = tool_input?.as_object()?;
            let payload_questions = input.get("questions")?.as_array()?;
            let mut map = serde_json::Map::new();
            for answer in answers {
                let payload_question = payload_questions.get(answer.question_index as usize)?;
                let key = str_field(payload_question, "question")?.to_string();
                let payload_labels = payload_options(payload_question).labels()?;
                let value = if let Some(text) = &answer.text {
                    Value::String(text.clone())
                } else {
                    let labels = answer
                        .option_indices
                        .iter()
                        .map(|i| payload_labels.get((*i as usize).checked_sub(1)?).cloned())
                        .collect::<Option<Vec<_>>>()?;
                    let multi = question
                        .questions
                        .get(answer.question_index as usize)
                        .is_some_and(|q| q.multi_select);
                    if multi {
                        Value::Array(labels.into_iter().map(Value::String).collect())
                    } else {
                        Value::String(labels.into_iter().next()?)
                    }
                };
                map.insert(key, value);
            }
            let mut updated = input.clone();
            updated.insert("answers".to_string(), Value::Object(map));
            serde_json::json!({"behavior": "allow", "updatedInput": Value::Object(updated)})
        }
        _ => return None,
    };
    Some(serde_json::json!({
        "hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": decision,
        }
    }))
}

// ---------------------------------------------------------------------------
// Producers: Codex
// ---------------------------------------------------------------------------

/// PRD #1631: a Codex `PermissionRequest` → a [`QuestionKind::Permission`]
/// answered by keys from Codex's command-approval table. Never held: a running
/// `PermissionRequest` hook hides Codex's prompt from a keyboard user
/// [observed on 0.160.0].
///
/// `command` is the whole command the call runs, not `tool_detail`'s first
/// line or cut: the "don't ask again" option's confirmation names it
/// ([`codex_prefix_scope`]), and that option is keyboard-only when there is
/// none or it cannot be shown whole (audit A2).
pub fn codex_permission_request(
    id: String,
    tool_name: &str,
    tool_detail: Option<String>,
    command: Option<&str>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> PendingQuestion {
    let tables = agent_tables(&AgentType::Codex);
    let mut options = table_options(
        tables,
        MenuKind::Permission,
        version,
        AnswerChannel::Keys,
        1,
        &|_| true,
        &|s: &str| s.to_string(),
    );
    settle_always_scope(&mut options, command.and_then(codex_prefix_scope));
    PendingQuestion {
        id,
        kind: QuestionKind::Permission,
        questions: vec![Question {
            prompt: format!("Allow {tool_name}?"),
            header: None,
            options,
            multi_select: false,
        }],
        raised_at_ms,
        tool: Some(QuestionTool {
            name: tool_name.to_string(),
            detail: tool_detail,
            use_id: None,
        }),
        channel: channel_for(tables, version, AnswerChannel::Keys),
        subagent_id: None,
        revision: None,
        answer_queued: false,
    }
}

/// PRD #1631 (audit A2, Codex): the confirmation for Codex's "don't ask again
/// for commands that start with the prefix shown", from the table's scope
/// template filled with the WHOLE command — the prefix Codex grants is cut
/// from it. `None` when the command is empty or untrimmed, or the sentence
/// cannot be shown whole ([`scope_shown_whole`]: too long, or a line break,
/// control or bidi character the snapshot would strip).
pub fn codex_prefix_scope(command: &str) -> Option<String> {
    if command.is_empty() || command.trim() != command {
        return None;
    }
    let template = agent_tables(&AgentType::Codex)?
        .menu(MenuKind::Permission)
        .iter()
        .find(|o| o.role == OptionRole::AllowAlways)?
        .scope?;
    let scope = template.replace("{detail}", command);
    scope_shown_whole(&scope).then_some(scope)
}

/// PRD #1631: Codex's `request_user_input` tool, from its `PreToolUse` →
/// a [`QuestionKind::Choice`] form answered by one digit per question. The id
/// is the call's `tool_use_id`, so its `PostToolUse` clears exactly this form.
/// Codex reports no multi-select field [observed], so none is single-select.
///
/// A question with more than [`CODEX_DIGIT_OPTIONS`] options of its own makes
/// the whole form keyboard-only (PR #1698 review): Codex takes an option by
/// digit only for `1`-`9`, and past that only by moving its highlight, which
/// the deck cannot see. Offering the first nine alone would let a user who
/// heard a partial list ask for an option that was never offered. So does a
/// question with an option the deck cannot read ([`PayloadOptions::all_read`]):
/// Codex draws an option there that the deck does not know.
pub fn codex_request_user_input(
    tool_use_id: Option<&str>,
    tool_input: Option<&Value>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> Option<PendingQuestion> {
    let tables = agent_tables(&AgentType::Codex);
    let mut keyboard_only = false;
    let questions = tool_input?
        .get("questions")?
        .as_array()?
        .iter()
        .map(|question| {
            let payload = payload_options(question);
            // Past nine options of its own the form is keyboard-only, which
            // also covers past MAX_OPTIONS ([`own_options_fit`]).
            keyboard_only |= payload.listed > CODEX_DIGIT_OPTIONS as usize || !payload.all_read();
            let next = payload.listed as u32 + 1;
            let mut options = payload.options;
            options.extend(table_options(
                tables,
                MenuKind::ChoiceAppended,
                version,
                AnswerChannel::Keys,
                next,
                &|_| true,
                &|s: &str| s.to_string(),
            ));
            Question {
                prompt: str_field(question, "question").unwrap_or("").to_string(),
                header: str_field(question, "header").map(str::to_string),
                options,
                multi_select: false,
            }
        })
        .collect();
    let id = tool_use_id
        .filter(|id| is_valid_question_id(id))
        .map(str::to_string)
        .unwrap_or_else(mint_question_id);
    Some(PendingQuestion {
        id,
        kind: QuestionKind::Choice,
        questions,
        raised_at_ms,
        tool: Some(QuestionTool {
            name: "request_user_input".to_string(),
            detail: None,
            use_id: tool_use_id.map(str::to_string),
        }),
        channel: if keyboard_only {
            AnswerChannel::Unsupported
        } else {
            channel_for(tables, version, AnswerChannel::Keys)
        },
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

// ---------------------------------------------------------------------------
// Producers: Devin (from its documentation; untested)
// ---------------------------------------------------------------------------

/// PRD #1631: a Devin `PermissionRequest` → a [`QuestionKind::Permission`]
/// whose options come from a table built from Devin's documentation. Only
/// Allow once and Deny are answerable, by keys that no logged-in Devin has
/// verified. Not held: whether a running hook hides Devin's prompt is unknown.
pub fn devin_permission_request(
    id: String,
    tool_name: &str,
    tool_detail: Option<String>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> PendingQuestion {
    let tables = agent_tables(&AgentType::Devin);
    let options = table_options(
        tables,
        MenuKind::Permission,
        version,
        AnswerChannel::Keys,
        1,
        &|_| true,
        &|s: &str| s.to_string(),
    );
    PendingQuestion {
        id,
        kind: QuestionKind::Permission,
        questions: vec![Question {
            prompt: format!("Allow {tool_name}?"),
            header: None,
            options,
            multi_select: false,
        }],
        raised_at_ms,
        tool: Some(QuestionTool {
            name: tool_name.to_string(),
            detail: tool_detail,
            use_id: None,
        }),
        channel: channel_for(tables, version, AnswerChannel::Keys),
        subagent_id: None,
        revision: None,
        answer_queued: false,
    }
}

// ---------------------------------------------------------------------------
// Producers: Antigravity (its OSC 7501 permission signal, bound to its hook)
// ---------------------------------------------------------------------------

/// The OSC message prefix of an Antigravity command approval, before the
/// command [measured on `agy` 1.5.9].
const ANTIGRAVITY_COMMAND_PROMPT: &str = "Approve Bash: ";
/// The OSC message prefix of an Antigravity file-write approval, before the
/// path [measured on `agy` 1.5.9]. A write that overwrites an existing file
/// draws the same creation menu [observed].
const ANTIGRAVITY_WRITE_PROMPT: &str = "Approve Edit: Write: ";

/// PRD #211 (audit, CWE-345): the tool call an Antigravity permission prompt
/// is bound to — what `agy`'s own `PreToolUse` said the call will do, still
/// outstanding (no `PostToolUse` yet) on the generation that raised the
/// prompt ([`crate::state::AppState::antigravity_call`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AntigravityCall<'a> {
    /// `agy`'s tool name: `run_command` or `write_file`.
    pub tool: &'a str,
    /// `agy`'s call id, when it gave one.
    pub use_id: Option<&'a str>,
    /// What the call acts on, unaltered: `run_command`'s `CommandLine` or
    /// `write_file`'s `Path` ([`crate::event::TOOL_SUBJECT_METADATA_KEY`]).
    pub subject: &'a str,
}

/// Why an Antigravity permission prompt raised no answerable question. The
/// card still shows Needs Input with the agent's message, answered at the
/// keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AntigravityUnbound {
    /// A prompt whose menu was not measured: the folder-trust dialog, or a
    /// tool other than a command or a file write.
    Unmeasured,
    /// No outstanding `PreToolUse` on the generation that raised the prompt.
    NoToolCall,
    /// The outstanding call is another kind of tool than the prompt names.
    OtherTool,
    /// The prompt's text is not the outstanding call's command or path.
    TextMismatch,
}

impl std::fmt::Display for AntigravityUnbound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unmeasured => "a prompt whose menu was not measured",
            Self::NoToolCall => "no outstanding tool call from the agent's hook",
            Self::OtherTool => "the outstanding tool call is another tool",
            Self::TextMismatch => "the prompt does not name the outstanding tool call",
        })
    }
}

/// PRD #211: an Antigravity `blocked:kind=permission` signal → a
/// [`QuestionKind::Permission`] answered by keys from
/// [`crate::agent_registry::ANTIGRAVITY_QUESTIONS`].
///
/// The signal only says that a prompt is up; it never by itself decides what
/// is being approved or which keys to send (audit, CWE-345). The question is
/// built from `call`, the pane's outstanding `PreToolUse`: its kind picks the
/// menu (`run_command` the four-option command menu, `write_file` the
/// two-option file-creation menu) and its original command or path is what the
/// options name. It is offered only when `prompt` is consistent with `call` —
/// the same kind, and the same command or path as the signal's cleaned copy
/// would show it. Anything else is an [`AntigravityUnbound`] and no question.
///
/// Display and authorization stay apart (audit, CWE-451): when the original
/// command or path cannot be shown faithfully — more than one line, control
/// characters, whitespace the card would fold, or longer than the card shows
/// ([`antigravity_shown_whole`]) — the grant options are keyboard-only and
/// only the deny can be sent. The "always" options are answerable only for a
/// command whose prefix `agy` is known to draw whole
/// ([`antigravity_prefix`], on the original command).
///
/// `version` is the release the pane's own `agy` drew in its header; `None`
/// (not seen, or two different ones) leaves every option keyboard-only, since
/// the measured digits are those of the measured release only.
pub fn antigravity_permission(
    id: String,
    prompt: &str,
    call: Option<&AntigravityCall<'_>>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> Result<PendingQuestion, AntigravityUnbound> {
    let tables = agent_tables(&AgentType::Antigravity);
    let (menu, tool, hook_tool, lead) = if prompt.starts_with(ANTIGRAVITY_COMMAND_PROMPT) {
        (
            MenuKind::Permission,
            "Bash",
            "run_command",
            ANTIGRAVITY_COMMAND_PROMPT,
        )
    } else if prompt.starts_with(ANTIGRAVITY_WRITE_PROMPT) {
        (
            MenuKind::FileCreation,
            "Write",
            "write_file",
            ANTIGRAVITY_WRITE_PROMPT,
        )
    } else {
        return Err(AntigravityUnbound::Unmeasured);
    };
    let call = call.ok_or(AntigravityUnbound::NoToolCall)?;
    if call.tool != hook_tool {
        return Err(AntigravityUnbound::OtherTool);
    }
    let subject = call.subject;
    if subject.is_empty() || crate::status_osc::clean_message(&format!("{lead}{subject}")) != prompt
    {
        return Err(AntigravityUnbound::TextMismatch);
    }
    let faithful = antigravity_shown_whole(lead, subject);
    // What the card names: the original when it can be shown whole, else the
    // signal's cleaned copy, which nothing is then granted on.
    let shown = if faithful {
        subject
    } else {
        &prompt[lead.len()..]
    };
    let mut options = table_options(
        tables,
        menu,
        version,
        AnswerChannel::Keys,
        1,
        &|_| true,
        &|s: &str| s.replace("{detail}", shown),
    );
    if !faithful {
        for option in options
            .iter_mut()
            .filter(|o| matches!(o.role, OptionRole::AllowOnce | OptionRole::AllowAlways))
        {
            // Never sent, so there is nothing to confirm either.
            option.keyboard_only = true;
            option.scope = None;
        }
    }
    // Two "always" options with two scopes: each keeps its own filled
    // template, and both go keyboard-only together when the prefix cannot be
    // trusted or either confirmation cannot be shown whole.
    let always_confirmable = faithful
        && antigravity_prefix(subject).is_some()
        && options
            .iter()
            .filter(|o| o.role == OptionRole::AllowAlways)
            .all(|o| o.scope.as_deref().is_some_and(scope_shown_whole));
    if !always_confirmable {
        settle_always_scope(&mut options, None);
    }
    let channel = match version {
        Some(_) => channel_for(tables, version, AnswerChannel::Keys),
        None => {
            for option in &mut options {
                option.keyboard_only = true;
            }
            AnswerChannel::Unsupported
        }
    };
    Ok(PendingQuestion {
        id,
        kind: QuestionKind::Permission,
        questions: vec![Question {
            prompt: prompt.to_string(),
            header: None,
            options,
            multi_select: false,
        }],
        raised_at_ms,
        tool: Some(QuestionTool {
            name: tool.to_string(),
            detail: Some(shown.to_string()),
            use_id: call.use_id.map(str::to_string),
        }),
        channel,
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

/// PRD #211 (audit, CWE-451): whether `subject`, after the prompt's `lead`, is
/// shown exactly as it is by everything that shows it — the OSC signal's
/// cleaned message ([`crate::status_osc::clean_message`]: no folded
/// whitespace, no dropped control characters, not cut at
/// [`crate::status_osc::MAX_MESSAGE_CHARS`]) and the question's own tool
/// detail ([`PendingQuestion::sanitized`]: no stripped control or bidi
/// characters, not cut at [`MAX_DESCRIPTION_BYTES`]).
pub fn antigravity_shown_whole(lead: &str, subject: &str) -> bool {
    let whole = format!("{lead}{subject}");
    crate::status_osc::clean_message(&whole) == whole
        && whole.len() <= MAX_PROMPT_BYTES
        && subject.len() <= MAX_DESCRIPTION_BYTES
        && clean(subject, MAX_DESCRIPTION_BYTES, false) == subject
}

/// PRD #211: the menu prefix of the prompt `agy` raises for a tool call
/// named `tool`, `None` for a tool whose menu was not measured.
pub fn antigravity_prompt_lead(tool: &str) -> Option<&'static str> {
    match tool {
        "run_command" => Some(ANTIGRAVITY_COMMAND_PROMPT),
        "write_file" => Some(ANTIGRAVITY_WRITE_PROMPT),
        _ => None,
    }
}

/// PRD #211 (audit A2, Antigravity): the prefix `agy`'s "always allow"
/// options grant, when the deck can be sure of it — `command` itself.
///
/// Measured on 1.5.9, every one-command line drew the whole command as the
/// prefix (`rm -f probe.txt` → `commands that start with 'rm -f probe.txt'`).
/// What `agy` draws for a pipeline, a chain, a quoted argument or a
/// substitution was not measured, so anything but a plain command of words
/// is `None`, and the "always" options are keyboard-only. Evaluated on the
/// original command from `agy`'s hook, never on a display copy.
pub fn antigravity_prefix(command: &str) -> Option<&str> {
    let plain = !command.is_empty()
        && command.trim() == command
        && command.chars().count()
            < crate::status_osc::MAX_MESSAGE_CHARS - ANTIGRAVITY_COMMAND_PROMPT.len()
        && command
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_./=:@%+~".contains(c))
        && !command.contains("  ");
    plain.then_some(command)
}

/// PRD #211 (audit, CWE-345): whether `screen` — the pane's current rows —
/// shows the menu `question` offers, checked before the deck types an answer:
/// every option as `<n>. <label>`, and the command or path it names. Compared
/// with all whitespace removed, so a label `agy` wrapped across rows, or drew
/// after its `> ` cursor, still reads as itself. `false` for a question with
/// no tool detail: nothing then says what the menu is about.
pub fn antigravity_menu_shown<I, S>(question: &PendingQuestion, screen: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let squeeze = |text: &str| -> String { text.chars().filter(|c| !c.is_whitespace()).collect() };
    let shown: String = screen
        .into_iter()
        .map(|row| squeeze(row.as_ref()))
        .collect();
    let Some(detail) = question.tool.as_ref().and_then(|t| t.detail.as_deref()) else {
        return false;
    };
    let Some(menu) = question.questions.first() else {
        return false;
    };
    !menu.options.is_empty()
        && shown.contains(&squeeze(detail))
        && menu
            .options
            .iter()
            .all(|option| shown.contains(&squeeze(&format!("{}. {}", option.index, option.label))))
}

/// The two rows `agy` 1.5.9 draws around what its command menu asks about:
/// the one above the command, and the question under it [measured
/// 2026-11-16 and 2026-11-17].
const ANTIGRAVITY_COMMAND_FRAME: [&str; 2] = ["Requesting permission for:", "Run this command?"];
/// The same two rows of its file-creation menu: the heading above the path
/// and its diff, and the question under them [measured 2026-11-17, for a new
/// file; the heading of a write that overwrites one was not measured].
const ANTIGRAVITY_CREATION_FRAME: [&str; 2] = ["Create file", "Allow creation of this file?"];

/// PRD #211 (audit, CWE-345): whether `screen` shows the menu whose deny
/// `question` would type, checked instead of [`antigravity_menu_shown`] when
/// the answer is the deny. That one wants the whole command and every label,
/// which a command `agy` wrapped or cut does not give, while its deny is
/// exactly the case a grant is withheld for. The deny grants nothing, so it
/// is typed on less: the menu kind's own two frame rows, in order, each a row
/// of its own, and under them the deny option at its own digit
/// (`4. No, cancel`; `2. No, deny creation`), on a row of its own, `agy`'s
/// `> ` cursor allowed. A screen [`antigravity_menu_shown`] accepts is
/// accepted too. `false` for a question with no measured menu kind or no
/// deny.
pub fn antigravity_deny_shown<I, S>(question: &PendingQuestion, screen: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let screen: Vec<String> = screen
        .into_iter()
        .map(|row| row.as_ref().to_string())
        .collect();
    if antigravity_menu_shown(question, &screen) {
        return true;
    }
    let Some(menu) = question.questions.first() else {
        return false;
    };
    let frame = if menu.prompt.starts_with(ANTIGRAVITY_COMMAND_PROMPT) {
        ANTIGRAVITY_COMMAND_FRAME
    } else if menu.prompt.starts_with(ANTIGRAVITY_WRITE_PROMPT) {
        ANTIGRAVITY_CREATION_FRAME
    } else {
        return false;
    };
    let Some(deny) = menu.options.iter().find(|o| o.role == OptionRole::Deny) else {
        return false;
    };
    let deny = format!("{}. {}", deny.index, deny.label);
    let rows: Vec<&str> = screen.iter().map(|row| row.trim()).collect();
    let at = |from: usize, wanted: &dyn Fn(&str) -> bool| {
        rows.iter()
            .skip(from)
            .position(|row| wanted(row))
            .map(|i| from + i)
    };
    let Some(top) = at(0, &|row| row == frame[0]) else {
        return false;
    };
    let Some(question_row) = at(top + 1, &|row| row == frame[1]) else {
        return false;
    };
    at(question_row + 1, &|row| {
        row.strip_prefix('>').map_or(row, str::trim_start) == deny
    })
    .is_some()
}

// ---------------------------------------------------------------------------
// Producers: OpenCode (the plugin's `await-answer` child)
// ---------------------------------------------------------------------------

/// PRD #1631: OpenCode's `permission.asked` properties → a held
/// [`QuestionKind::Permission`] with OpenCode's three fixed replies. The id is
/// OpenCode's own request id, so its `permission.replied` names it. The call it
/// asks about is `tool.callID`, the `callID` that call's `tool.execute.after`
/// carries [read from 1.18.35's bundle: a tool's `ctx.ask` adds
/// `tool: {messageID, callID: toolCallId}`], so that call's end clears it and a
/// parallel call's does not (PR #1698 review). An ask made outside a tool call
/// has no `tool`.
pub fn opencode_permission_asked(props: &Value, raised_at_ms: i64) -> Option<PendingQuestion> {
    let id = str_field(props, "id")?.to_string();
    let permission = str_field(props, "permission").unwrap_or("permission");
    let patterns = |key: &str| {
        props
            .get(key)
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default()
    };
    let detail = props
        .get("metadata")
        .and_then(|m| str_field(m, "command"))
        .map(str::to_string)
        .or_else(|| Some(patterns("patterns")).filter(|p| !p.is_empty()));
    let tables = agent_tables(&AgentType::OpenCode);
    let mut options = table_options(
        tables,
        MenuKind::Permission,
        None,
        AnswerChannel::Held,
        1,
        &|_| true,
        &|s: &str| s.to_string(),
    );
    settle_always_scope(&mut options, opencode_always_scope(props));
    Some(PendingQuestion {
        id,
        kind: QuestionKind::Permission,
        questions: vec![Question {
            prompt: format!("Allow {permission}?"),
            header: None,
            options,
            multi_select: false,
        }],
        raised_at_ms,
        tool: Some(QuestionTool {
            name: permission.to_string(),
            detail,
            use_id: props
                .get("tool")
                .and_then(|tool| str_field(tool, "callID"))
                .map(str::to_string),
        }),
        channel: AnswerChannel::Held,
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

/// PRD #1631 (audit A2, OpenCode): what OpenCode's "Allow always" grants —
/// EVERY pattern in `permission.asked`'s `always`, which the `always` reply
/// approves together — as the confirmation's sentence, from the table's scope
/// template with the patterns joined by `, `. `None` when the list is empty, a
/// pattern is not exact ([`scope_part_is_exact`]), or the sentence cannot be
/// shown whole ([`scope_shown_whole`]); the option is then keyboard-only and
/// [`opencode_reply`] refuses to send `always`, so no grant reaches a pattern
/// the confirmation did not show.
pub fn opencode_always_scope(props: &Value) -> Option<String> {
    let patterns: Vec<&str> = props
        .get("always")?
        .as_array()?
        .iter()
        .map(|p| p.as_str().filter(|p| scope_part_is_exact(p)))
        .collect::<Option<_>>()?;
    if patterns.is_empty() {
        return None;
    }
    let template = agent_tables(&AgentType::OpenCode)?
        .menu(MenuKind::Permission)
        .iter()
        .find(|o| o.role == OptionRole::AllowAlways)?
        .scope?;
    let scope = template.replace("{patterns}", &patterns.join(", "));
    scope_shown_whole(&scope).then_some(scope)
}

/// PRD #1631: OpenCode's `question.asked` properties → a held
/// [`QuestionKind::Choice`] form. Each question gets OpenCode's own
/// "Type your own answer" option unless it says `custom: false`. A question
/// with more than [`MAX_OPTIONS`] of its own, or one the deck cannot read
/// ([`PayloadOptions::all_read`]), makes the form keyboard-only
/// ([`own_options_fit`]).
pub fn opencode_question_asked(props: &Value, raised_at_ms: i64) -> Option<PendingQuestion> {
    let id = str_field(props, "id")?.to_string();
    let tables = agent_tables(&AgentType::OpenCode);
    let mut keyboard_only = false;
    let questions = props
        .get("questions")?
        .as_array()?
        .iter()
        .map(|question| {
            let payload = payload_options(question);
            keyboard_only |= !own_options_fit(payload.listed) || !payload.all_read();
            let next = payload.listed as u32 + 1;
            let mut options = payload.options;
            if question.get("custom").and_then(Value::as_bool) != Some(false) {
                options.extend(table_options(
                    tables,
                    MenuKind::ChoiceAppended,
                    None,
                    AnswerChannel::Held,
                    next,
                    &|_| true,
                    &|s: &str| s.to_string(),
                ));
            }
            Question {
                prompt: str_field(question, "question").unwrap_or("").to_string(),
                header: str_field(question, "header").map(str::to_string),
                options,
                multi_select: question
                    .get("multiple")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }
        })
        .collect();
    Some(PendingQuestion {
        id,
        kind: QuestionKind::Choice,
        questions,
        raised_at_ms,
        tool: None,
        channel: if keyboard_only {
            AnswerChannel::Unsupported
        } else {
            AnswerChannel::Held
        },
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

/// PRD #2050: OpenCode 2's question form (`form.created`'s `form`, which the
/// deck's 2.x TUI plugin passes as `properties.form`) → a held
/// [`QuestionKind::Choice`] form, one question per field, in field order:
///
/// - `boolean` → Yes / No;
/// - `string` with `options`, or `multiselect` → those options (by label; the
///   reply sends each one's `value`), plus "Type your own answer" when the
///   field allows `custom` values;
/// - `string` without options, `number`, `integer` → "Type your own answer".
///
/// The form is keyboard-only ([`AnswerChannel::Unsupported`]) when the deck
/// cannot answer it whole: a field it cannot express (`external`, a `hidden`
/// one, an unknown type), a field shown only `when` another has a value, more
/// than [`MAX_OPTIONS`] options, an option it cannot read, or an option list
/// with nothing to choose from and no custom value. `None` when the
/// payload names no form id or no fields.
pub fn opencode_form_asked(props: &Value, raised_at_ms: i64) -> Option<PendingQuestion> {
    let form = props.get("form")?;
    let id = str_field(form, "id")
        .or_else(|| str_field(props, "id"))?
        .to_string();
    let fields = form.get("fields")?.as_array()?;
    if fields.is_empty() {
        return None;
    }
    let free_text = |index: u32| QuestionOption {
        index,
        label: FORM_FREE_TEXT_LABEL.to_string(),
        description: None,
        role: OptionRole::FreeText,
        keyboard_only: false,
        scope: None,
        maybe_hidden: false,
    };
    let choice = |index: u32, label: &str| QuestionOption {
        index,
        label: label.to_string(),
        description: None,
        role: OptionRole::Choice,
        keyboard_only: false,
        scope: None,
        maybe_hidden: false,
    };
    let mut keyboard_only = false;
    let title = str_field(form, "title").or_else(|| str_field(props, "title"));
    let questions = fields
        .iter()
        .map(|field| {
            let kind = str_field(field, "type").unwrap_or("");
            if field.get("hidden").and_then(Value::as_bool) == Some(true)
                || field
                    .get("when")
                    .and_then(Value::as_array)
                    .is_some_and(|when| !when.is_empty())
            {
                keyboard_only = true;
            }
            let custom = field.get("custom").and_then(Value::as_bool) == Some(true);
            let (options, multi_select) = match kind {
                "boolean" => (vec![choice(1, "Yes"), choice(2, "No")], false),
                "string" | "multiselect" if field.get("options").is_some() => {
                    let payload = payload_options(field);
                    keyboard_only |= !own_options_fit(payload.listed) || !payload.all_read();
                    let next = payload.listed as u32 + 1;
                    let mut options = payload.options;
                    if custom {
                        options.push(free_text(next));
                    }
                    // An `options` key with no entry the deck could read and
                    // no custom value leaves nothing to answer with: keep the
                    // field as one keyboard-only option, as for a kind the
                    // deck cannot express, so the form stays on the card
                    // rather than being dropped by
                    // [`PendingQuestion::sanitized`].
                    if options.is_empty() {
                        keyboard_only = true;
                        options.push(QuestionOption {
                            keyboard_only: true,
                            ..free_text(1)
                        });
                    }
                    (options, kind == "multiselect")
                }
                "string" | "number" | "integer" => (vec![free_text(1)], false),
                // A field the deck cannot express (`external`, a kind newer
                // than this build) keeps one keyboard-only option, so the
                // form stays on the card as keyboard-only rather than being
                // dropped as a question with nothing to show
                // ([`PendingQuestion::sanitized`] refuses one with no
                // options; audit I2).
                _ => {
                    keyboard_only = true;
                    (
                        vec![QuestionOption {
                            keyboard_only: true,
                            ..free_text(1)
                        }],
                        false,
                    )
                }
            };
            Question {
                prompt: str_field(field, "title")
                    .or_else(|| str_field(field, "key"))
                    .unwrap_or("")
                    .to_string(),
                header: title.map(str::to_string),
                options,
                multi_select,
            }
        })
        .collect();
    Some(PendingQuestion {
        id,
        kind: QuestionKind::Choice,
        questions,
        raised_at_ms,
        tool: None,
        channel: if keyboard_only {
            AnswerChannel::Unsupported
        } else {
            AnswerChannel::Held
        },
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

/// The label of a form field's free-text option ([`opencode_form_asked`]).
pub const FORM_FREE_TEXT_LABEL: &str = "Type your own answer";

/// PRD #2050: an answer to an OpenCode 2 form ([`opencode_form_asked`]) as the
/// reply the deck's TUI plugin sends through `session.form.reply`:
/// `{"kind":"form","request_id":<form id>,"body":{"sessionID",
/// "answer":{<field key>: <value>}}}`. A choice sends its option's `value`
/// (its label when it has none), a boolean `true` / `false`, a number field
/// the typed text as a number, a multiselect a list. `None` when a field is
/// left unanswered or an answer does not fit its field.
fn opencode_form_reply(
    question: &PendingQuestion,
    props: &Value,
    answers: &[ResolvedAnswer],
) -> Option<Value> {
    let form = props.get("form")?;
    let fields = form.get("fields")?.as_array()?;
    if fields.len() != question.questions.len() {
        return None;
    }
    let session_id = str_field(form, "sessionID").or_else(|| str_field(props, "sessionID"))?;
    let mut answer = serde_json::Map::new();
    for resolved in answers {
        let field = fields.get(resolved.question_index as usize)?;
        let key = str_field(field, "key")?;
        let kind = str_field(field, "type")?;
        let option_value = |index: u32| -> Option<Value> {
            let option = field
                .get("options")?
                .as_array()?
                .get((index as usize).checked_sub(1)?)?;
            option
                .as_str()
                .or_else(|| str_field(option, "value"))
                .or_else(|| str_field(option, "label"))
                .map(|v| Value::String(v.to_string()))
        };
        let value = match kind {
            "boolean" => Value::Bool(match resolved.option_indices.as_slice() {
                [1] => true,
                [2] => false,
                _ => return None,
            }),
            "number" | "integer" => {
                let text = resolved.text.as_deref()?.trim();
                if kind == "integer" {
                    Value::from(text.parse::<i64>().ok()?)
                } else {
                    let n: f64 = text.parse().ok()?;
                    Value::from(serde_json::Number::from_f64(n)?)
                }
            }
            "multiselect" => {
                let mut values = resolved
                    .option_indices
                    .iter()
                    // The free-text option has no value of its own: its
                    // text is the answer, below.
                    .filter_map(|i| option_value(*i))
                    .collect::<Vec<_>>();
                if let Some(text) = &resolved.text {
                    values.push(Value::String(text.clone()));
                }
                Value::Array(values)
            }
            "string" => match &resolved.text {
                Some(text) => Value::String(text.clone()),
                None => match resolved.option_indices.as_slice() {
                    [index] => option_value(*index)?,
                    _ => return None,
                },
            },
            _ => return None,
        };
        answer.insert(key.to_string(), value);
    }
    if answer.len() != fields.len() {
        return None;
    }
    Some(serde_json::json!({
        "kind": "form",
        "request_id": question.id,
        "body": {"sessionID": session_id, "answer": answer},
    }))
}

/// What the OpenCode plugin does with an answer: POST `body` to
/// `/permission/{request_id}/reply` or `/question/{request_id}/reply`.
///
/// Permission: allow-once → `once`, always → `always` (nothing when
/// [`opencode_always_scope`] cannot show its scope whole), deny → `reject`. A form:
/// `answers` = one array of labels per question, in question order, labels
/// taken from the payload by index; a free-text answer is the text as the
/// array's one element [unverified — the lane-2 test pins it].
pub fn opencode_reply(
    question: &PendingQuestion,
    props: &Value,
    reply: &QuestionReply,
) -> Option<Value> {
    let answers = reply.answers_for(&question.id)?;
    match question.kind {
        QuestionKind::Permission => {
            let reply = match answers.first()?.roles.first()? {
                OptionRole::AllowOnce => "once",
                // Only a scope the confirmation showed whole (audit A2).
                OptionRole::AllowAlways => {
                    opencode_always_scope(props)?;
                    "always"
                }
                OptionRole::Deny => "reject",
                _ => return None,
            };
            Some(serde_json::json!({
                "kind": "permission",
                "request_id": question.id,
                "body": {"reply": reply},
            }))
        }
        QuestionKind::Choice if props.get("form").is_some() => {
            opencode_form_reply(question, props, answers)
        }
        QuestionKind::Choice => {
            let payload_questions = props.get("questions")?.as_array()?;
            // Every question OpenCode asked is answered, or none is.
            if payload_questions.len() != question.questions.len() {
                return None;
            }
            let mut out = vec![Value::Null; question.questions.len()];
            for answer in answers {
                let index = answer.question_index as usize;
                let value = if let Some(text) = &answer.text {
                    vec![Value::String(text.clone())]
                } else {
                    let labels = payload_options(payload_questions.get(index)?).labels()?;
                    answer
                        .option_indices
                        .iter()
                        .map(|i| {
                            labels
                                .get((*i as usize).checked_sub(1)?)
                                .cloned()
                                .map(Value::String)
                        })
                        .collect::<Option<Vec<_>>>()?
                };
                *out.get_mut(index)? = Value::Array(value);
            }
            if out.iter().any(Value::is_null) {
                return None;
            }
            Some(serde_json::json!({
                "kind": "question",
                "request_id": question.id,
                "body": {"answers": out},
            }))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Producers: Pi (the deck's extension wrapping another extension's dialog)
// ---------------------------------------------------------------------------

/// The dialog the Pi extension saw another extension raise, as it describes it
/// to `await-answer`.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PiDialog {
    pub id: String,
    /// `select`, `confirm` or `input`.
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
}

/// PRD #1631: a Pi dialog → a held question. `select` → a choice of its
/// options; `confirm` → [`QuestionKind::Confirm`] with Yes (allow) and No
/// (deny); `input` → one free-text option. A `select` of more than
/// [`MAX_OPTIONS`] options is keyboard-only ([`own_options_fit`]).
pub fn pi_dialog(dialog: &PiDialog, raised_at_ms: i64) -> Option<PendingQuestion> {
    let option = |index: u32, label: &str, role: OptionRole| QuestionOption {
        index,
        label: label.to_string(),
        description: None,
        role,
        keyboard_only: false,
        scope: None,
        maybe_hidden: false,
    };
    let (kind, prompt, options) = match dialog.kind.as_str() {
        "select" => (
            QuestionKind::Choice,
            dialog.title.clone(),
            dialog
                .options
                .iter()
                .enumerate()
                .map(|(i, label)| option(i as u32 + 1, label, OptionRole::Choice))
                .collect(),
        ),
        "confirm" => (
            QuestionKind::Confirm,
            match &dialog.message {
                Some(message) if !message.is_empty() => format!("{}\n{message}", dialog.title),
                _ => dialog.title.clone(),
            },
            vec![
                option(1, "Yes", OptionRole::AllowOnce),
                option(2, "No", OptionRole::Deny),
            ],
        ),
        "input" => (
            QuestionKind::Choice,
            dialog.title.clone(),
            vec![option(
                1,
                dialog
                    .placeholder
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .unwrap_or("Your answer"),
                OptionRole::FreeText,
            )],
        ),
        _ => return None,
    };
    let channel = if own_options_fit(options.len()) {
        AnswerChannel::Held
    } else {
        AnswerChannel::Unsupported
    };
    Some(PendingQuestion {
        id: dialog.id.clone(),
        kind,
        questions: vec![Question {
            prompt,
            header: None,
            options,
            multi_select: false,
        }],
        raised_at_ms,
        tool: None,
        channel,
        subagent_id: None,
        revision: None,
        answer_queued: false,
    })
}

/// The value the Pi extension resolves the asking extension's dialog with:
/// `{"value": <the option string> | true | false | <text>}`. The option string
/// is taken from the dialog's own list by index.
pub fn pi_value(
    dialog: &PiDialog,
    question: &PendingQuestion,
    reply: &QuestionReply,
) -> Option<Value> {
    let answer = reply.answers_for(&question.id)?.first()?;
    let value = match dialog.kind.as_str() {
        "select" => {
            let index = (*answer.option_indices.first()? as usize).checked_sub(1)?;
            Value::String(dialog.options.get(index)?.clone())
        }
        "confirm" => match answer.roles.first()? {
            OptionRole::AllowOnce => Value::Bool(true),
            OptionRole::Deny => Value::Bool(false),
            _ => return None,
        },
        "input" => Value::String(answer.text.clone()?),
        _ => return None,
    };
    Some(serde_json::json!({ "value": value }))
}

// ---------------------------------------------------------------------------
// The keys channel
// ---------------------------------------------------------------------------

/// The key sequences that answer `question` for an agent of `agent`, one entry
/// per write — the daemon re-checks between writes that the question is still
/// pending. For a form, one digit per question in question order: on Codex a
/// digit answers the current question and moves to the next, and the last one
/// submits the form [observed on 0.160.0].
///
/// `Err(Unsupported)` when the agent's table names no keys for a chosen option.
pub fn answer_keys(
    agent: &AgentType,
    question: &PendingQuestion,
    answers: &[ResolvedAnswer],
) -> Result<Vec<String>, AnswerRefusal> {
    let tables = agent_tables(agent).ok_or(AnswerRefusal::Unsupported)?;
    match question.kind {
        QuestionKind::Permission | QuestionKind::Plan => {
            let menu = if question.kind == QuestionKind::Plan {
                MenuKind::Plan
            } else if *agent == AgentType::Antigravity
                && question
                    .tool
                    .as_ref()
                    .is_some_and(|tool| tool.name == "Write")
            {
                // PRD #211: the file-write approval's own menu
                // ([`antigravity_permission`]).
                MenuKind::FileCreation
            } else {
                MenuKind::Permission
            };
            let answer = answers.first().ok_or(AnswerRefusal::Unsupported)?;
            let index = *answer
                .option_indices
                .first()
                .ok_or(AnswerRefusal::Unsupported)?;
            let option = question
                .questions
                .first()
                .and_then(|q| q.options.iter().find(|o| o.index == index))
                .ok_or(AnswerRefusal::Unsupported)?;
            if !option.answerable() {
                return Err(AnswerRefusal::KeyboardOnly);
            }
            // A keyed role that appears once in its menu names its entry. One
            // that appears more than once (Antigravity's two "always"
            // options) is told apart by place: those menus filter nothing
            // out, so the option's index is its entry's place from 1.
            let entries = tables.menu(menu);
            let keyed = |entry: &&TableOption| entry.role == option.role && entry.keys.is_some();
            let keys = match entries.iter().filter(keyed).count() {
                1 => entries.iter().find(keyed),
                _ => (option.index as usize)
                    .checked_sub(1)
                    .and_then(|place| entries.get(place))
                    .filter(keyed),
            }
            .and_then(|entry| entry.keys)
            .ok_or(AnswerRefusal::Unsupported)?;
            Ok(vec![keys.to_string()])
        }
        QuestionKind::Choice => {
            let mut ordered: Vec<&ResolvedAnswer> = answers.iter().collect();
            ordered.sort_by_key(|a| a.question_index);
            ordered
                .into_iter()
                .map(|answer| match answer.option_indices.as_slice() {
                    [index]
                        if (1..=CODEX_DIGIT_OPTIONS).contains(index) && answer.text.is_none() =>
                    {
                        Ok(index.to_string())
                    }
                    _ => Err(AnswerRefusal::Unsupported),
                })
                .collect()
        }
        _ => Err(AnswerRefusal::Unsupported),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn option(index: u32, label: &str, role: OptionRole) -> QuestionOption {
        QuestionOption {
            index,
            label: label.to_string(),
            description: None,
            role,
            keyboard_only: false,
            scope: None,
            maybe_hidden: false,
        }
    }

    fn permission(channel: AnswerChannel) -> PendingQuestion {
        PendingQuestion {
            id: "q-1".to_string(),
            kind: QuestionKind::Permission,
            questions: vec![Question {
                prompt: "Allow Bash?".to_string(),
                header: None,
                options: vec![
                    option(1, "Yes", OptionRole::AllowOnce),
                    QuestionOption {
                        scope: Some("commands like touch".to_string()),
                        ..option(2, "Always", OptionRole::AllowAlways)
                    },
                    option(3, "No", OptionRole::Deny),
                ],
                multi_select: false,
            }],
            raised_at_ms: 1_700_000_000_000,
            tool: Some(QuestionTool {
                name: "Bash".to_string(),
                detail: Some("touch x".to_string()),
                use_id: None,
            }),
            channel,
            subagent_id: None,
            revision: None,
            answer_queued: false,
        }
    }

    fn form() -> PendingQuestion {
        PendingQuestion {
            id: "q-form".to_string(),
            kind: QuestionKind::Choice,
            questions: vec![
                Question {
                    prompt: "Which colour?".to_string(),
                    header: Some("Colour".to_string()),
                    options: vec![
                        option(1, "Red", OptionRole::Choice),
                        option(2, "Green", OptionRole::Choice),
                        option(3, "Type something.", OptionRole::FreeText),
                        QuestionOption {
                            keyboard_only: true,
                            ..option(4, "Chat about this", OptionRole::Choice)
                        },
                    ],
                    multi_select: false,
                },
                Question {
                    prompt: "Which sizes?".to_string(),
                    header: Some("Sizes".to_string()),
                    options: vec![
                        option(1, "Small", OptionRole::Choice),
                        option(2, "Large", OptionRole::Choice),
                    ],
                    multi_select: true,
                },
            ],
            raised_at_ms: 1,
            tool: None,
            channel: AnswerChannel::Held,
            subagent_id: None,
            revision: None,
            answer_queued: false,
        }
    }

    fn answer(question_index: u32, option_indices: &[u32], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question_index,
            option_indices: option_indices.to_vec(),
            text: text.map(str::to_string),
        }
    }

    /// Scenario: A pending question with every optional field set is written
    /// to JSON and read back unchanged; a snapshot written without a pending
    /// question omits the key, and one read without it holds no question.
    #[spec("question/model/001")]
    #[test]
    fn question_model_001_round_trips_and_is_additive_on_the_snapshot() {
        let mut question = form();
        question.tool = Some(QuestionTool {
            name: "AskUserQuestion".into(),
            detail: Some("d".into()),
            use_id: Some("toolu_1".into()),
        });
        question.subagent_id = Some("sub-1".into());
        let json = serde_json::to_string(&question).unwrap();
        let back: PendingQuestion = serde_json::from_str(&json).unwrap();
        assert_eq!(back, question);
        // A keyboard-only flag of `false` is not written at all.
        assert!(
            !serde_json::to_string(&permission(AnswerChannel::Held))
                .unwrap()
                .contains("keyboard_only")
        );

        let snapshot = serde_json::json!({"status": "Idle", "tool_count": 0});
        let decoded: crate::state::SessionSnapshot =
            serde_json::from_value(snapshot).expect("an older daemon's snapshot decodes");
        assert_eq!(decoded.pending_question, None);
        let encoded = serde_json::to_value(&decoded).unwrap();
        assert!(
            encoded.get("pending_question").is_none(),
            "an absent question must not be written: {encoded}"
        );
        let mut with = decoded.clone();
        with.pending_question = Some(question.clone());
        let encoded = serde_json::to_string(&with).unwrap();
        let back: crate::state::SessionSnapshot = serde_json::from_str(&encoded).unwrap();
        assert_eq!(back.pending_question, Some(question));
    }

    /// Scenario: A question from a newer build names a kind, a channel and an
    /// option role this build has never heard of. It still decodes, each
    /// unknown value reads as Unknown, and the Unknown option is never
    /// answerable, nor is anything on an Unknown channel.
    #[spec("question/model/002")]
    #[test]
    fn question_model_002_unknown_values_decode_and_are_never_answerable() {
        let json = serde_json::json!({
            "id": "q-new",
            "kind": "survey",
            "questions": [{
                "prompt": "p",
                "options": [
                    {"index": 1, "label": "a", "role": "allow_forever"},
                    {"index": 2, "label": "b", "role": "choice"}
                ]
            }],
            "raised_at_ms": 1,
            "channel": "telepathy"
        });
        let question: PendingQuestion = serde_json::from_value(json).unwrap();
        assert_eq!(question.kind, QuestionKind::Unknown);
        assert_eq!(question.channel, AnswerChannel::Unknown);
        assert_eq!(question.questions[0].options[0].role, OptionRole::Unknown);
        assert!(!question.questions[0].options[0].answerable());
        assert!(question.questions[0].options[1].answerable());
        assert!(!question.has_answerable_option());
        assert_eq!(
            question.validate(&[answer(0, &[1], None)], false),
            Err(AnswerRefusal::KeyboardOnly)
        );
        assert_eq!(
            question.validate(&[answer(0, &[2], None)], false),
            Err(AnswerRefusal::Unsupported)
        );
        let refusal: AnswerRefusal =
            serde_json::from_value(serde_json::json!({"code": "something_new"})).unwrap();
        assert_eq!(refusal, AnswerRefusal::Unknown);
    }

    /// Scenario: A hostile producer sends a question whose text carries escape
    /// sequences, bidi overrides and kilobytes of padding, with too many
    /// questions and options. Sanitizing caps and strips every field; a bad
    /// id, an empty option list or a duplicated option index drops the question.
    #[spec("question/model/003")]
    #[test]
    fn question_model_003_sanitizing_caps_strips_and_drops() {
        let mut question = form();
        question.questions[0].prompt = format!("\x1b[2JWhich\u{202e} colour?{}", "x".repeat(2000));
        question.questions[0].options[0].label = format!("Red\x07{}", "r".repeat(500));
        question.questions[0].options[0].description = Some("d".repeat(1000));
        question.questions[0].header = Some("\u{0085}Colour".into());
        for i in 0..20 {
            question.questions[1]
                .options
                .push(option(10 + i, "more", OptionRole::Choice));
        }
        for _ in 0..10 {
            question.questions.push(question.questions[1].clone());
        }
        let clean = question.clone().sanitized().expect("still a question");
        let first = &clean.questions[0];
        assert!(
            first.prompt.starts_with("[2JWhich colour?"),
            "{}",
            first.prompt
        );
        assert!(first.prompt.len() <= MAX_PROMPT_BYTES + '…'.len_utf8());
        assert!(first.options[0].label.starts_with("Redr"));
        assert!(first.options[0].label.len() <= MAX_LABEL_BYTES + '…'.len_utf8());
        assert!(
            first.options[0].description.as_ref().unwrap().len()
                <= MAX_DESCRIPTION_BYTES + '…'.len_utf8()
        );
        assert_eq!(first.header.as_deref(), Some("Colour"));
        assert_eq!(clean.questions.len(), MAX_QUESTIONS);
        assert_eq!(
            clean.questions[1].options.len(),
            MAX_OPTIONS + MAX_APPENDED_OPTIONS
        );
        for text in clean
            .questions
            .iter()
            .flat_map(|q| std::iter::once(&q.prompt).chain(q.options.iter().map(|o| &o.label)))
        {
            assert!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "{text:?}"
            );
        }

        let mut bad_id = form();
        bad_id.id = "q 1;rm".into();
        assert_eq!(bad_id.sanitized(), None);
        let mut long_id = form();
        long_id.id = "q".repeat(MAX_ID_CHARS + 1);
        assert_eq!(long_id.sanitized(), None);
        let mut empty = form();
        empty.questions[1].options.clear();
        assert_eq!(empty.sanitized(), None);
        let mut duplicate = form();
        duplicate.questions[1].options[1].index = 1;
        assert_eq!(duplicate.sanitized(), None);
        let mut none = form();
        none.questions.clear();
        assert_eq!(none.sanitized(), None);
    }

    /// Scenario: Claude Code's captured Bash permission prompt carries two
    /// suggestions — access to a directory, then accept-edits mode. The user
    /// confirms "always allow" against the sentence the deck shows, and the
    /// decision the hook prints grants exactly that one update and nothing the
    /// sentence does not name; an update the deck cannot describe makes the
    /// option keyboard-only and produces no decision.
    #[spec("question/hold/005")]
    #[test]
    fn question_hold_005_always_allow_grants_exactly_what_was_confirmed() {
        let payload: Value = serde_json::from_str(include_str!(
            "../tests/fixtures/agent-questions/claude-permission-bash.json"
        ))
        .unwrap();
        let suggestions = payload.get("permission_suggestions");
        assert_eq!(
            suggestions.and_then(Value::as_array).map(Vec::len),
            Some(2),
            "the fixture is the two-suggestion case"
        );
        let question = claude_permission_request(
            "q-a2".into(),
            "Bash",
            payload.get("tool_input"),
            Some("touch created_m1.txt".into()),
            suggestions,
            None,
            1,
            None,
        )
        .question;
        let always = question.questions[0]
            .options
            .iter()
            .find(|o| o.role == OptionRole::AllowAlways)
            .expect("an always option");
        assert!(always.answerable());
        let confirmed = always.scope.clone().expect("a scope to confirm");
        let reply = QuestionReply::answered(
            "q-a2",
            question
                .validate(&[answer(0, &[always.index], None)], true)
                .unwrap(),
        );
        let decision = claude_decision(&question, payload.get("tool_input"), suggestions, &reply)
            .expect("a decision");
        let sent = decision["hookSpecificOutput"]["decision"]["updatedPermissions"]
            .as_array()
            .expect("updatedPermissions")
            .clone();
        let described: Vec<String> = sent
            .iter()
            .map(|u| claude_update_scope(u).expect("every update sent is describable"))
            .collect();
        assert_eq!(
            described,
            vec![confirmed.clone()],
            "the confirmed scope is exactly what is granted"
        );
        assert_eq!(sent, vec![payload["permission_suggestions"][0].clone()]);
        assert_eq!(
            confirmed,
            "access to /work/proj for the rest of this session"
        );
        assert!(
            !serde_json::to_string(&sent)
                .unwrap()
                .contains("acceptEdits")
        );

        // Per-mode and per-destination wording.
        let set_mode = |mode: &str, destination: &str| {
            claude_update_scope(&serde_json::json!({
                "type": "setMode", "mode": mode, "destination": destination
            }))
        };
        assert_eq!(
            set_mode("acceptEdits", "session").as_deref(),
            Some(
                "switching to accept-edits mode: file edits without asking, for the rest of this session"
            )
        );
        assert!(
            set_mode("bypassPermissions", "userSettings")
                .unwrap()
                .contains("every tool without asking, in your user settings")
        );
        assert_eq!(set_mode("warpSpeed", "session"), None);
        assert_eq!(set_mode("acceptEdits", "somewhere"), None);
        let label = |mode: &str| {
            claude_permission_request(
                "q-m".into(),
                "Write",
                None,
                None,
                Some(&serde_json::json!([{"type": "setMode", "mode": mode, "destination": "session"}])),
                None,
                1,
                None,
            )
            .question
            .questions[0]
            .options[1]
            .clone()
        };
        assert_eq!(
            label("acceptEdits").label,
            "Yes, and switch to accept edits for this session"
        );
        assert_eq!(
            label("bypassPermissions").label,
            "Yes, and switch to bypass permissions for this session"
        );

        // An update the deck cannot describe: shown, never sendable, and no
        // decision even if a reply claimed it.
        let odd =
            serde_json::json!([{"type": "replaceRules", "rules": [], "destination": "session"}]);
        let question = claude_permission_request(
            "q-odd".into(),
            "Bash",
            None,
            None,
            Some(&odd),
            None,
            1,
            None,
        )
        .question;
        let always = &question.questions[0].options[1];
        assert_eq!(always.role, OptionRole::AllowAlways);
        assert!(always.keyboard_only && always.scope.is_none());
        let forged = QuestionReply::answered(
            "q-odd",
            vec![ResolvedAnswer {
                question_index: 0,
                option_indices: vec![2],
                labels: vec![always.label.clone()],
                roles: vec![OptionRole::AllowAlways],
                text: None,
            }],
        );
        assert_eq!(claude_decision(&question, None, Some(&odd), &forged), None);
    }

    /// Scenario: Claude Code suggests "always allow" for an update too long, or
    /// too odd, to show whole — many directories whose broadest one sits past
    /// what the card can show, many rules, a path with a hidden bidi character
    /// or one containing the comma the deck joins targets with. Each reaches the
    /// card through the event's own sanitizing as a keyboard-only option with
    /// nothing to confirm, and a reply claiming it sends no decision, so no
    /// grant reaches a target the confirmation did not show.
    #[spec("question/hold/010")]
    #[test]
    fn question_hold_010_an_always_allow_too_long_to_show_whole_is_keyboard_only() {
        let through_event = |suggestions: &Value| -> (PendingQuestion, QuestionOption) {
            let built = claude_permission_request(
                "q-long".into(),
                "Bash",
                None,
                Some("ls".into()),
                Some(suggestions),
                None,
                1,
                None,
            )
            .question;
            let mut event: crate::event::AgentEvent = serde_json::from_value(serde_json::json!({
                "session_id": "s-long",
                "agent_type": "claude_code",
                "event_type": "waiting_for_input",
                "timestamp": "2026-10-04T10:00:00Z",
            }))
            .unwrap();
            event.set_question(&built);
            let shown = event.question().expect("the question survives sanitizing");
            let always = shown.questions[0]
                .options
                .iter()
                .find(|o| o.role == OptionRole::AllowAlways)
                .expect("an always option")
                .clone();
            (shown, always)
        };
        let forged = |question: &PendingQuestion, always: &QuestionOption| {
            QuestionReply::answered(
                &question.id,
                vec![ResolvedAnswer {
                    question_index: 0,
                    option_indices: vec![always.index],
                    labels: vec![always.label.clone()],
                    roles: vec![OptionRole::AllowAlways],
                    text: None,
                }],
            )
        };

        // The broadest directory and the destination fall past the cap.
        let mut directories: Vec<String> = (0..6)
            .map(|i| format!("/work/a-rather-long-project-directory-name-{i}/src"))
            .collect();
        directories.push("/".to_string());
        let wide = serde_json::json!([{
            "type": "addDirectories",
            "directories": directories,
            "destination": "userSettings",
        }]);
        let rules: Vec<Value> = (0..12)
            .map(|i| serde_json::json!({"toolName": "Bash", "ruleContent": format!("make target-{i}:*")}))
            .collect();
        let many_rules = serde_json::json!([{
            "type": "addRules", "behavior": "allow", "rules": rules, "destination": "projectSettings",
        }]);
        let bidi = serde_json::json!([{
            "type": "addDirectories",
            "directories": ["/work/proj\u{202e}cod/"],
            "destination": "session",
        }]);
        let comma = serde_json::json!([{
            "type": "addDirectories",
            "directories": ["/work/a, /"],
            "destination": "session",
        }]);
        for (name, suggestions) in [
            ("many directories", &wide),
            ("many rules", &many_rules),
            ("a bidi character", &bidi),
            ("a comma", &comma),
        ] {
            let update = claude_always_update(Some(suggestions)).unwrap();
            assert_eq!(
                claude_update_scope(&update),
                None,
                "{name}: no scope the snapshot cannot show whole"
            );
            let (question, always) = through_event(suggestions);
            assert!(
                always.keyboard_only && always.scope.is_none() && !always.answerable(),
                "{name}: keyboard-only, nothing to confirm: {always:?}"
            );
            assert_eq!(
                question.validate(&[answer(0, &[always.index], None)], true),
                Err(AnswerRefusal::KeyboardOnly),
                "{name}: no client can send it"
            );
            assert_eq!(
                claude_decision(
                    &question,
                    None,
                    Some(suggestions),
                    &forged(&question, &always)
                ),
                None,
                "{name}: no decision grants a target the confirmation did not show"
            );
        }

        // Short enough to show whole: the scope the card shows after
        // sanitizing is byte-for-byte the one the decision is checked against.
        let short = serde_json::json!([{
            "type": "addDirectories",
            "directories": ["/work/proj", "/work/lib"],
            "destination": "localSettings",
        }]);
        let (question, always) = through_event(&short);
        let shown = always.scope.clone().expect("a scope to confirm");
        assert_eq!(
            Some(shown),
            claude_update_scope(&claude_always_update(Some(&short)).unwrap())
        );
        let reply = QuestionReply::answered(
            &question.id,
            question
                .validate(&[answer(0, &[always.index], None)], true)
                .unwrap(),
        );
        assert!(claude_decision(&question, None, Some(&short), &reply).is_some());
    }

    /// Scenario: OpenCode asks to "Allow always" a list of patterns too long, or
    /// too odd, to show whole, and Codex offers "don't ask again" for a command
    /// too long or spanning lines. Each reaches the card through the event's
    /// own sanitizing as a keyboard-only option with nothing to confirm, a
    /// forged reply sends no `always` and types no `p`, and Devin's "allow
    /// for …" options stay keyboard-only; short ones show every pattern, and
    /// the whole command, and are sent.
    #[spec("question/hold/014")]
    #[test]
    fn question_hold_014_opencode_and_codex_always_scopes_shown_whole_or_keyboard_only() {
        let through_event = |built: PendingQuestion, agent: &str| -> PendingQuestion {
            let mut event: crate::event::AgentEvent = serde_json::from_value(serde_json::json!({
                "session_id": "s-scope",
                "agent_type": agent,
                "event_type": "permission_request",
                "timestamp": "2026-10-04T10:00:00Z",
            }))
            .unwrap();
            event.set_question(&built);
            event.question().expect("the question survives sanitizing")
        };
        let always_of = |question: &PendingQuestion| -> QuestionOption {
            question.questions[0]
                .options
                .iter()
                .find(|o| o.role == OptionRole::AllowAlways)
                .expect("an always option")
                .clone()
        };
        let forged = |always: &QuestionOption| ResolvedAnswer {
            question_index: 0,
            option_indices: vec![always.index],
            labels: vec![always.label.clone()],
            roles: vec![OptionRole::AllowAlways],
            text: None,
        };
        let props = |always: Value| {
            serde_json::json!({
                "id": "per_scope",
                "permission": "bash",
                "patterns": ["make all"],
                "metadata": {"command": "make all"},
                "always": always,
            })
        };

        // OpenCode: the reply's `always` grants every pattern in the list.
        let many: Vec<String> = (0..20)
            .map(|i| format!("make a-rather-long-target-name-{i} *"))
            .collect();
        for (name, always) in [
            ("many patterns", serde_json::json!(many)),
            ("a bidi character", serde_json::json!(["rm \u{202e}* *"])),
            ("a comma", serde_json::json!(["git status *, rm *"])),
            ("no pattern", serde_json::json!([])),
        ] {
            let props = props(always);
            assert_eq!(opencode_always_scope(&props), None, "{name}");
            let question =
                through_event(opencode_permission_asked(&props, 1).unwrap(), "open_code");
            let always = always_of(&question);
            assert!(
                always.keyboard_only && always.scope.is_none() && !always.answerable(),
                "{name}: keyboard-only, nothing to confirm: {always:?}"
            );
            assert_eq!(
                question.validate(&[answer(0, &[always.index], None)], true),
                Err(AnswerRefusal::KeyboardOnly),
                "{name}: no client can send it"
            );
            let reply = QuestionReply::answered(&question.id, vec![forged(&always)]);
            assert_eq!(
                opencode_reply(&question, &props, &reply),
                None,
                "{name}: no `always` grants a pattern the confirmation did not show"
            );
        }
        let props = props(serde_json::json!(["git status *", "git diff *"]));
        let question = through_event(opencode_permission_asked(&props, 1).unwrap(), "open_code");
        let always = always_of(&question);
        assert_eq!(
            always.scope.as_deref(),
            Some("requests matching git status *, git diff *"),
            "every pattern, unchanged by sanitizing"
        );
        let reply = QuestionReply::answered(
            &question.id,
            question
                .validate(&[answer(0, &[always.index], None)], true)
                .unwrap(),
        );
        assert_eq!(
            opencode_reply(&question, &props, &reply).unwrap()["body"]["reply"],
            "always"
        );

        // Codex: the prefix `p` grants is cut from the whole command.
        let long = format!("cargo build {}", "--features e2e ".repeat(30).trim_end());
        for (name, command) in [
            ("a long command", Some(long.as_str())),
            ("two lines", Some("touch a\nrm -rf b")),
            ("a bidi character", Some("touch \u{202e}a")),
            ("no command", None),
        ] {
            let question = through_event(
                codex_permission_request("q-codex".into(), "Bash", None, command, 1, None),
                "codex",
            );
            let always = always_of(&question);
            assert!(
                always.keyboard_only && always.scope.is_none() && !always.answerable(),
                "{name}: keyboard-only, nothing to confirm: {always:?}"
            );
            assert_eq!(
                question.validate(&[answer(0, &[always.index], None)], true),
                Err(AnswerRefusal::KeyboardOnly),
                "{name}: no client can send it"
            );
            assert_eq!(
                answer_keys(&AgentType::Codex, &question, &[forged(&always)]),
                Err(AnswerRefusal::KeyboardOnly),
                "{name}: no `p` is typed for a command the confirmation did not show"
            );
        }
        let question = through_event(
            codex_permission_request("q-codex".into(), "Bash", None, Some("touch x"), 1, None),
            "codex",
        );
        let always = always_of(&question);
        assert!(always.scope.as_deref().unwrap().contains("`touch x`"));
        let resolved = question
            .validate(&[answer(0, &[always.index], None)], true)
            .unwrap();
        assert_eq!(
            answer_keys(&AgentType::Codex, &question, &resolved),
            Ok(vec!["p".to_string()])
        );

        // Devin: its "allow for …" options are keyboard-only by table.
        let devin = devin_permission_request("q-devin".into(), "exec", None, 1, None);
        let alwayses: Vec<_> = devin.questions[0]
            .options
            .iter()
            .filter(|o| o.role == OptionRole::AllowAlways)
            .collect();
        assert!(!alwayses.is_empty());
        assert!(
            alwayses
                .iter()
                .all(|o| o.keyboard_only && o.scope.is_none())
        );
    }

    /// Scenario: OpenCode asks a form of nine questions, one more than the
    /// deck shows. The card shows the first eight, but the form is
    /// keyboard-only: no client can answer it, and an answer to the eight it
    /// shows — forged past the daemon — is never posted to OpenCode as the
    /// whole form's answer.
    #[spec("question/model/004")]
    #[test]
    fn question_model_004_a_form_with_more_questions_than_shown_is_keyboard_only() {
        let questions: Vec<Value> = (0..=MAX_QUESTIONS)
            .map(|i| {
                serde_json::json!({
                    "question": format!("Question {i}?"),
                    "header": format!("Q{i}"),
                    "options": [{"label": "Yes"}, {"label": "No"}],
                    "custom": false,
                })
            })
            .collect();
        let props = serde_json::json!({"id": "que_oversized", "questions": questions});
        let built = opencode_question_asked(&props, 1).expect("a form");
        assert_eq!(built.questions.len(), MAX_QUESTIONS + 1);
        let mut event: crate::event::AgentEvent = serde_json::from_value(serde_json::json!({
            "session_id": "s-oversized",
            "agent_type": "open_code",
            "event_type": "waiting_for_input",
            "timestamp": "2026-10-04T10:00:00Z",
        }))
        .unwrap();
        event.set_question(&built);
        let shown = event.question().expect("the form is still shown");
        assert_eq!(
            shown.questions.len(),
            MAX_QUESTIONS,
            "the first eight are shown"
        );
        assert_eq!(shown.channel, AnswerChannel::Unsupported, "keyboard-only");
        assert!(!shown.has_answerable_option());
        let eight: Vec<QuestionAnswer> = (0..MAX_QUESTIONS as u32)
            .map(|i| answer(i, &[1], None))
            .collect();
        assert_eq!(
            shown.validate(&eight, false),
            Err(AnswerRefusal::Unsupported),
            "no client can answer it"
        );
        let forged = QuestionReply::answered(
            &shown.id,
            (0..MAX_QUESTIONS as u32)
                .map(|i| ResolvedAnswer {
                    question_index: i,
                    option_indices: vec![1],
                    labels: vec!["Yes".into()],
                    roles: vec![OptionRole::Choice],
                    text: None,
                })
                .collect(),
        );
        assert_eq!(
            opencode_reply(&shown, &props, &forged),
            None,
            "eight answers are not posted as the answer to nine questions"
        );
    }

    /// Scenario: Codex asks a form whose second question has ten options, one
    /// more than a digit can pick. The whole form is keyboard-only: no option
    /// is offered, picking option 10 is refused before any countdown, and no
    /// key is typed for it. A form whose questions have nine options each
    /// stays answerable by keys, its ninth option typed as `9`.
    #[spec("question/model/005")]
    #[test]
    fn question_model_005_a_codex_question_with_more_than_nine_options_is_keyboard_only() {
        let options = |n: usize| -> Vec<Value> {
            (1..=n)
                .map(|i| serde_json::json!({"label": format!("Option {i}")}))
                .collect()
        };
        let form = |second: usize| {
            let input = serde_json::json!({"questions": [
                {"id": "first", "question": "First?", "options": options(2)},
                {"id": "second", "question": "Second?", "options": options(second)},
            ]});
            codex_request_user_input(Some("call_wide"), Some(&input), 1, None)
                .expect("a form")
                .sanitized()
                .expect("still shown")
        };

        let wide = form(10);
        assert_eq!(wide.questions[1].options[9].label, "Option 10", "shown");
        assert_eq!(wide.channel, AnswerChannel::Unsupported, "keyboard-only");
        assert!(!wide.has_answerable_option(), "nothing is offered");
        assert_eq!(
            wide.validate(&[answer(0, &[1], None), answer(1, &[10], None)], false),
            Err(AnswerRefusal::Unsupported),
            "option 10 is refused before the countdown, not after it"
        );
        assert_eq!(
            wide.validate(&[answer(0, &[1], None), answer(1, &[2], None)], false),
            Err(AnswerRefusal::Unsupported),
            "options 1-9 are not offered alone either"
        );
        let resolved = |q: &PendingQuestion, index: u32| ResolvedAnswer {
            question_index: 1,
            option_indices: vec![index],
            labels: vec![q.questions[1].options[index as usize - 1].label.clone()],
            roles: vec![OptionRole::Choice],
            text: None,
        };
        assert_eq!(
            answer_keys(&AgentType::Codex, &wide, &[resolved(&wide, 10)]),
            Err(AnswerRefusal::Unsupported),
            "no digit picks option 10"
        );

        let nine = form(9);
        assert_eq!(nine.channel, AnswerChannel::Keys);
        assert!(
            nine.questions[1].options[9].keyboard_only,
            "the tenth row is Codex's own None of the above"
        );
        assert!(
            nine.validate(&[answer(0, &[1], None), answer(1, &[9], None)], false)
                .is_ok()
        );
        assert_eq!(
            answer_keys(&AgentType::Codex, &nine, &[resolved(&nine, 9)]),
            Ok(vec!["9".to_string()])
        );
    }

    /// Scenario: Claude Code's `AskUserQuestion`, an OpenCode form and a Pi
    /// select each ask a question of seventeen options, one more than the
    /// deck offers. Each whole form is keyboard-only: it is shown, but no
    /// option is offered and every answer is refused. The same questions at
    /// sixteen options stay answerable, with the options the deck appends
    /// after them still there.
    #[spec("question/model/006")]
    #[test]
    fn question_model_006_a_question_with_more_than_sixteen_options_is_keyboard_only() {
        let options = |n: usize| -> Vec<Value> {
            (1..=n)
                .map(|i| serde_json::json!({"label": format!("Option {i}")}))
                .collect()
        };
        // On a release that appends two options (Claude Code through
        // 2.1.337), or `None` for the newest.
        let claude_on = |n: usize, version: Option<(u64, u64, u64)>| {
            let input = serde_json::json!({"questions": [
                {"question": "First?", "header": "First", "options": options(2), "multiSelect": false},
                {"question": "Second?", "header": "Second", "options": options(n), "multiSelect": false},
            ]});
            claude_permission_request(
                "toolu_wide".into(),
                "AskUserQuestion",
                Some(&input),
                None,
                None,
                None,
                1,
                version,
            )
            .question
            .sanitized()
            .expect("still shown")
        };
        let claude = |n: usize| claude_on(n, Some((2, 1, 337)));
        let opencode = |n: usize| {
            let props = serde_json::json!({"id": "que_wide", "questions": [
                {"question": "First?", "header": "First", "options": options(2)},
                {"question": "Second?", "header": "Second", "options": options(n)},
            ]});
            opencode_question_asked(&props, 1)
                .expect("a form")
                .sanitized()
                .expect("still shown")
        };
        let pi = |n: usize| {
            let dialog = PiDialog {
                id: "pi_wide".into(),
                kind: "select".into(),
                title: "Which?".into(),
                message: None,
                options: (1..=n).map(|i| format!("Option {i}")).collect(),
                placeholder: None,
            };
            pi_dialog(&dialog, 1)
                .expect("a dialog")
                .sanitized()
                .expect("still shown")
        };
        let both = |second: u32| [answer(0, &[1], None), answer(1, &[second], None)];

        for (agent, wide) in [("claude", claude(17)), ("opencode", opencode(17))] {
            assert_eq!(
                wide.questions[1].options[0].label, "Option 1",
                "{agent}: shown"
            );
            assert_eq!(
                wide.channel,
                AnswerChannel::Unsupported,
                "{agent}: keyboard-only"
            );
            assert!(!wide.has_answerable_option(), "{agent}: nothing is offered");
            for second in [1, MAX_OPTIONS as u32] {
                assert_eq!(
                    wide.validate(&both(second), false),
                    Err(AnswerRefusal::Unsupported),
                    "{agent}: option {second} is not offered from a partial list"
                );
            }
        }
        let wide_pi = pi(17);
        assert_eq!(
            wide_pi.channel,
            AnswerChannel::Unsupported,
            "pi: keyboard-only"
        );
        assert!(!wide_pi.has_answerable_option(), "pi: nothing is offered");
        assert_eq!(
            wide_pi.validate(&[answer(0, &[1], None)], false),
            Err(AnswerRefusal::Unsupported)
        );

        let full = claude(16);
        assert_eq!(full.channel, AnswerChannel::Held);
        let labels: Vec<&str> = full.questions[1]
            .options
            .iter()
            .map(|o| o.label.as_str())
            .collect();
        assert_eq!(labels.len(), 18, "{labels:?}");
        assert_eq!(labels[15], "Option 16");
        assert_eq!(labels[16..], ["Type something.", "Chat about this"]);
        assert!(full.validate(&both(16), false).is_ok());
        assert!(
            full.validate(
                &[answer(0, &[1], None), answer(1, &[17], Some("my own"))],
                false
            )
            .is_ok(),
            "Claude Code's own free-text option is still offered"
        );
        let newest = claude_on(16, None);
        assert_eq!(newest.channel, AnswerChannel::Held);
        assert_eq!(newest.questions[1].options.len(), 17);
        assert_eq!(newest.questions[1].options[16].label, "Type something else");
        assert!(
            newest
                .validate(
                    &[answer(0, &[1], None), answer(1, &[17], Some("my own"))],
                    false
                )
                .is_ok(),
            "the newest Claude Code's free-text option is offered"
        );

        let full = opencode(16);
        assert_eq!(full.channel, AnswerChannel::Held);
        assert_eq!(full.questions[1].options.len(), 17);
        assert_eq!(full.questions[1].options[16].label, "Type your own answer");
        assert!(full.validate(&both(16), false).is_ok());

        let full = pi(16);
        assert_eq!(full.channel, AnswerChannel::Held);
        assert!(full.validate(&[answer(0, &[16], None)], false).is_ok());

        // The room sanitizing leaves for appended options covers every
        // agent's on every release its table names, so a question at sixteen
        // loses none of them.
        for agent in [
            AgentType::ClaudeCode,
            AgentType::OpenCode,
            AgentType::Pi,
            AgentType::Codex,
            AgentType::Devin,
            AgentType::None,
        ] {
            let Some(menu) = agent_tables(&agent).map(|t| t.menu(MenuKind::ChoiceAppended)) else {
                continue;
            };
            let bounds = menu
                .iter()
                .flat_map(|o| [o.drawn_from, o.drawn_until])
                .flatten();
            let releases = bounds
                .flat_map(|(major, minor, patch)| {
                    [
                        Some((major, minor, patch)),
                        patch.checked_sub(1).map(|p| (major, minor, p)),
                    ]
                })
                .chain([None]);
            for version in releases {
                let appended = menu.iter().filter(|o| o.drawn_on(version)).count();
                assert!(
                    appended <= MAX_APPENDED_OPTIONS,
                    "{agent:?} on {version:?}: {appended}"
                );
            }
        }
    }

    /// Scenario: Codex, Claude Code and OpenCode each ask a form whose second
    /// question has an option the deck cannot read — no label — between two
    /// it can. Each whole form is keyboard-only: the options after the
    /// unreadable one keep the number the agent draws beside them, nothing is
    /// offered, every answer is refused, and a reply forged past the daemon is
    /// never turned into the agent's answer.
    #[spec("question/model/007")]
    #[test]
    fn question_model_007_a_form_with_an_option_the_deck_cannot_read_is_keyboard_only() {
        let options = serde_json::json!([
            {"label": "Alpha"},
            {"description": "an option with no label"},
            {"label": "Gamma"},
        ]);
        let codex_input = serde_json::json!({"questions": [
            {"id": "first", "question": "First?", "options": [{"label": "Yes"}, {"label": "No"}]},
            {"id": "second", "question": "Second?", "options": options},
        ]});
        let codex = codex_request_user_input(Some("call_unlabeled"), Some(&codex_input), 1, None)
            .expect("a form")
            .sanitized()
            .expect("still shown");
        let claude_input = serde_json::json!({"questions": [
            {"question": "First?", "header": "First", "options": [{"label": "Yes"}, {"label": "No"}], "multiSelect": false},
            {"question": "Second?", "header": "Second", "options": options, "multiSelect": false},
        ]});
        let claude = claude_permission_request(
            "toolu_unlabeled".into(),
            "AskUserQuestion",
            Some(&claude_input),
            None,
            None,
            None,
            1,
            None,
        )
        .question
        .sanitized()
        .expect("still shown");
        let opencode_props = serde_json::json!({"id": "que_unlabeled", "questions": [
            {"question": "First?", "header": "First", "options": [{"label": "Yes"}, {"label": "No"}]},
            {"question": "Second?", "header": "Second", "options": options},
        ]});
        let opencode = opencode_question_asked(&opencode_props, 1)
            .expect("a form")
            .sanitized()
            .expect("still shown");

        for (agent, form) in [
            ("codex", &codex),
            ("claude", &claude),
            ("opencode", &opencode),
        ] {
            let gamma = form.questions[1]
                .options
                .iter()
                .find(|o| o.label == "Gamma")
                .expect("Gamma is shown");
            assert_eq!(gamma.index, 3, "{agent}: Gamma keeps the agent's number");
            assert_eq!(
                form.channel,
                AnswerChannel::Unsupported,
                "{agent}: keyboard-only"
            );
            assert!(!form.has_answerable_option(), "{agent}: nothing is offered");
            for second in [1, 3] {
                assert!(
                    form.validate(&[answer(0, &[1], None), answer(1, &[second], None)], false)
                        .is_err(),
                    "{agent}: option {second} is refused"
                );
            }
            assert!(
                form.validate(&[answer(0, &[1], None), answer(1, &[2], None)], false)
                    .is_err(),
                "{agent}: the unreadable option is refused"
            );
        }

        let forged = |form: &PendingQuestion| {
            QuestionReply::answered(
                &form.id,
                vec![
                    ResolvedAnswer {
                        question_index: 0,
                        option_indices: vec![1],
                        labels: vec!["Yes".into()],
                        roles: vec![OptionRole::Choice],
                        text: None,
                    },
                    ResolvedAnswer {
                        question_index: 1,
                        option_indices: vec![2],
                        labels: vec!["Gamma".into()],
                        roles: vec![OptionRole::Choice],
                        text: None,
                    },
                ],
            )
        };
        assert_eq!(
            claude_decision(&claude, Some(&claude_input), None, &forged(&claude)),
            None,
            "claude: no answer is mapped onto a payload with an unreadable option"
        );
        assert_eq!(
            opencode_reply(&opencode, &opencode_props, &forged(&opencode)),
            None,
            "opencode: no answer is mapped onto a payload with an unreadable option"
        );

        // Sanitizing is the backstop: options numbered with a gap, from a
        // producer that dropped one without saying so, are keyboard-only.
        let mut gap = permission(AnswerChannel::Held);
        gap.questions[0].options[1].index = 4;
        let gap = gap.sanitized().expect("still shown");
        assert_eq!(gap.channel, AnswerChannel::Unsupported);
        assert!(!gap.has_answerable_option());
    }

    /// Scenario: A question with an option the agent may leave out is written
    /// to JSON and read back with the mark, and survives sanitizing; an
    /// unmarked option writes no key, so the JSON is what an older build
    /// wrote, and a question from a build that never sends the mark reads as
    /// unmarked. An older build's option type, which has no such field, reads
    /// the marked question as it always did. The numbers the screen may draw
    /// beside each option are certain up to the marked one and two-valued
    /// from it on.
    #[spec("question/model/008")]
    #[test]
    fn question_model_008_the_maybe_hidden_mark_is_additive() {
        let mut marked = permission(AnswerChannel::Held);
        marked.questions[0].options.insert(
            2,
            QuestionOption {
                keyboard_only: true,
                maybe_hidden: true,
                ..option(3, "Yes, and switch to auto mode", OptionRole::AllowAlways)
            },
        );
        marked.questions[0].options[3].index = 4;
        let json = serde_json::to_value(&marked).unwrap();
        let options = &json["questions"][0]["options"];
        assert_eq!(options[2]["maybe_hidden"], true);
        for at in [0, 1, 3] {
            assert!(
                options[at].get("maybe_hidden").is_none(),
                "an unmarked option writes no key: {}",
                options[at]
            );
        }
        let back: PendingQuestion = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back, marked);
        assert_eq!(
            back.clone().sanitized().unwrap(),
            back,
            "sanitizing keeps it"
        );

        // An older daemon never sends the key: every option reads unmarked.
        let unmarked = permission(AnswerChannel::Held);
        let json_old = serde_json::to_string(&unmarked).unwrap();
        assert!(!json_old.contains("maybe_hidden"));
        let read: PendingQuestion = serde_json::from_str(&json_old).unwrap();
        assert!(read.questions[0].options.iter().all(|o| !o.maybe_hidden));

        // An older build's option, without the field, reads the marked one as
        // before: same number, label, role, keyboard-only flag.
        #[derive(Deserialize)]
        struct OlderOption {
            index: u32,
            label: String,
            role: OptionRole,
            #[serde(default)]
            keyboard_only: bool,
        }
        let older: Vec<OlderOption> = serde_json::from_value(options.clone()).unwrap();
        let seen: Vec<(u32, &str, OptionRole, bool)> = older
            .iter()
            .map(|o| (o.index, o.label.as_str(), o.role, o.keyboard_only))
            .collect();
        assert_eq!(
            seen,
            vec![
                (1, "Yes", OptionRole::AllowOnce, false),
                (2, "Always", OptionRole::AllowAlways, false),
                (
                    3,
                    "Yes, and switch to auto mode",
                    OptionRole::AllowAlways,
                    true
                ),
                (4, "No", OptionRole::Deny, false),
            ]
        );

        // The numbers the screen may show beside each option.
        let q = &marked.questions[0];
        let numbers: Vec<Vec<u32>> = q.options.iter().map(|o| q.screen_numbers(o)).collect();
        assert_eq!(numbers, vec![vec![1], vec![2], vec![3], vec![3, 4]]);
        let certain: Vec<bool> = q.options.iter().map(|o| q.number_certain(o)).collect();
        assert_eq!(certain, vec![true, true, false, false]);
        let plain = &unmarked.questions[0];
        assert!(plain.options.iter().all(|o| plain.number_certain(o)));
    }

    /// Scenario: Every shape an answer can be wrong in is refused with the
    /// reason a client shows — a missing or doubled question, an option that is
    /// not there, two options on a single-select question, text where no
    /// free-text option is chosen and none where one is, a keyboard-only
    /// option, an unconfirmed always-allow and an unsupported channel — and a
    /// right answer resolves to the chosen labels and roles.
    #[spec("question/answer/005")]
    #[test]
    fn question_answer_005_validation_and_the_refusal_wire() {
        let q = form();
        let invalid = |r: Result<Vec<ResolvedAnswer>, AnswerRefusal>| {
            matches!(r, Err(AnswerRefusal::InvalidAnswer { .. }))
        };
        assert!(
            invalid(q.validate(&[answer(0, &[1], None)], false)),
            "question 1 unanswered"
        );
        assert!(invalid(q.validate(
            &[
                answer(0, &[1], None),
                answer(0, &[2], None),
                answer(1, &[1], None)
            ],
            false
        )));
        assert!(invalid(q.validate(
            &[answer(0, &[9], None), answer(1, &[1], None)],
            false
        )));
        assert!(invalid(q.validate(
            &[answer(0, &[1, 2], None), answer(1, &[1], None)],
            false
        )));
        assert!(invalid(q.validate(
            &[answer(0, &[1], Some("x")), answer(1, &[1], None)],
            false
        )));
        assert!(invalid(q.validate(
            &[answer(0, &[3], None), answer(1, &[1], None)],
            false
        )));
        assert!(invalid(q.validate(
            &[answer(0, &[1], None), answer(1, &[], None)],
            false
        )));
        assert!(invalid(q.validate(&[answer(2, &[1], None)], false)));
        assert_eq!(
            q.validate(&[answer(0, &[4], None), answer(1, &[1], None)], false),
            Err(AnswerRefusal::KeyboardOnly)
        );
        let resolved = q
            .validate(
                &[
                    answer(1, &[2, 1], None),
                    answer(0, &[3], Some("  A hamster  ")),
                ],
                false,
            )
            .expect("a whole, valid form");
        assert_eq!(resolved[0].text.as_deref(), Some("A hamster"));
        assert_eq!(resolved[0].roles, vec![OptionRole::FreeText]);
        assert_eq!(resolved[1].labels, vec!["Large", "Small"]);

        let p = permission(AnswerChannel::Held);
        assert_eq!(
            p.validate(&[answer(0, &[2], None)], false),
            Err(AnswerRefusal::AlwaysNotConfirmed)
        );
        assert!(p.validate(&[answer(0, &[2], None)], true).is_ok());
        assert_eq!(
            permission(AnswerChannel::Unsupported).validate(&[answer(0, &[1], None)], false),
            Err(AnswerRefusal::Unsupported)
        );

        // The wire: the request and every refusal round-trip, and an older
        // daemon's response — no `answer_refusal` — still decodes.
        let request = crate::daemon_protocol::AttachRequest::AnswerQuestion {
            agent_id: "7".into(),
            question_id: "q-1".into(),
            answers: vec![answer(0, &[1], None)],
            confirmed_always: true,
            revision: Some(41),
            client_token: None,
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["op"], "answer-question");
        assert_eq!(json["revision"], 41);
        let back: crate::daemon_protocol::AttachRequest = serde_json::from_value(json).unwrap();
        assert!(matches!(
            back,
            crate::daemon_protocol::AttachRequest::AnswerQuestion {
                confirmed_always: true,
                revision: Some(41),
                ..
            }
        ));
        let without_confirmation: crate::daemon_protocol::AttachRequest =
            serde_json::from_value(serde_json::json!({
                "op": "answer-question", "agent_id": "7", "question_id": "q", "answers": []
            }))
            .unwrap();
        assert!(matches!(
            without_confirmation,
            crate::daemon_protocol::AttachRequest::AnswerQuestion {
                confirmed_always: false,
                revision: None,
                ..
            }
        ));
        // An older client's request omits the revision, and a request without
        // one writes no `revision` key.
        let unrevised = crate::daemon_protocol::AttachRequest::AnswerQuestion {
            agent_id: "7".into(),
            question_id: "q-1".into(),
            answers: Vec::new(),
            confirmed_always: false,
            revision: None,
            client_token: None,
        };
        assert!(
            serde_json::to_value(&unrevised)
                .unwrap()
                .get("revision")
                .is_none()
        );
        for refusal in [
            AnswerRefusal::AgentNotFound,
            AnswerRefusal::NoPendingQuestion,
            AnswerRefusal::Stale {
                current_id: Some("q-2".into()),
            },
            AnswerRefusal::InvalidAnswer { detail: "d".into() },
            AnswerRefusal::KeyboardOnly,
            AnswerRefusal::AlwaysNotConfirmed,
            AnswerRefusal::Unsupported,
            AnswerRefusal::ChannelGone,
            AnswerRefusal::WriteFailed { detail: "w".into() },
            AnswerRefusal::KeyboardStarted,
            AnswerRefusal::Unconfirmed,
            AnswerRefusal::AnswerInProgress,
        ] {
            let resp = crate::daemon_protocol::AttachResponse {
                ok: false,
                error: Some(refusal.to_string()),
                answer_refusal: Some(refusal.clone()),
                ..Default::default()
            };
            let back: crate::daemon_protocol::AttachResponse =
                serde_json::from_str(&serde_json::to_string(&resp).unwrap()).unwrap();
            assert_eq!(back.answer_refusal, Some(refusal));
        }
        let older: crate::daemon_protocol::AttachResponse =
            serde_json::from_value(serde_json::json!({"ok": false, "error": "malformed request"}))
                .unwrap();
        assert_eq!(older.answer_refusal, None);
    }

    const AGY: Option<(u64, u64, u64)> = Some((1, 5, 9));

    fn bash(command: &str) -> AntigravityCall<'_> {
        AntigravityCall {
            tool: "run_command",
            use_id: Some("call-1"),
            subject: command,
        }
    }

    fn write(path: &str) -> AntigravityCall<'_> {
        AntigravityCall {
            tool: "write_file",
            use_id: Some("call-2"),
            subject: path,
        }
    }

    /// The prompt `agy`'s OSC 7501 signal would carry for `lead` + `subject`.
    fn signalled(lead: &str, subject: &str) -> String {
        crate::status_osc::clean_message(&format!("{lead}{subject}"))
    }

    /// The rows `agy` 1.5.9 draws for its command menu over `command`
    /// [measured, `tests/fixtures/antigravity/permission-menu.json`].
    fn bash_screen(command: &str) -> Vec<String> {
        vec![
            "Command".into(),
            "Requesting permission for:".into(),
            format!("   {command}"),
            "Run this command?".into(),
            "> 1. Yes, run command".into(),
            format!(
                "  2. Yes, and always allow in this conversation for commands that start with '{command}'"
            ),
            format!(
                "  3. Yes, and always allow for commands that start with '{command}' (Persist to settings.json)"
            ),
            "  4. No, cancel".into(),
        ]
    }

    /// PRD #211: an Antigravity command approval bound to its `PreToolUse`
    /// gets the measured four-option menu, with the command filled into both
    /// "always" labels and their confirmations, and each answer types its own
    /// digit.
    #[test]
    fn antigravity_command_approval_offers_its_measured_menu_and_digits() {
        let q = antigravity_permission(
            "q-agy".into(),
            "Approve Bash: rm -f probe.txt",
            Some(&bash("rm -f probe.txt")),
            1,
            AGY,
        )
        .expect("a command approval");
        assert_eq!(q.kind, QuestionKind::Permission);
        assert_eq!(q.channel, AnswerChannel::Keys);
        let tool = q.tool.as_ref().unwrap();
        assert_eq!(tool.name, "Bash");
        assert_eq!(tool.detail.as_deref(), Some("rm -f probe.txt"));
        assert_eq!(tool.use_id.as_deref(), Some("call-1"));
        let options = &q.questions[0].options;
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Yes, run command",
                "Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'",
                "Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)",
                "No, cancel",
            ]
        );
        assert!(options.iter().all(QuestionOption::answerable));
        for (index, digit) in [(1, "1"), (2, "2"), (3, "3"), (4, "4")] {
            let resolved = q
                .validate(&[answer(0, &[index], None)], true)
                .expect("answerable");
            assert_eq!(
                answer_keys(&AgentType::Antigravity, &q, &resolved),
                Ok(vec![digit.to_string()]),
                "option {index}"
            );
        }
        assert_eq!(
            q.validate(&[answer(0, &[3], None)], false),
            Err(AnswerRefusal::AlwaysNotConfirmed)
        );
        assert!(antigravity_menu_shown(&q, bash_screen("rm -f probe.txt")));
    }

    /// PRD #211: a file write bound to its `PreToolUse` gets the two-option
    /// creation menu, whose deny is `2`, not the command menu's `4`.
    #[test]
    fn antigravity_file_write_offers_the_creation_menu() {
        let q = antigravity_permission(
            "q-w".into(),
            "Approve Edit: Write: /work/a.txt",
            Some(&write("/work/a.txt")),
            1,
            AGY,
        )
        .expect("a write approval");
        let options = &q.questions[0].options;
        assert_eq!(options.len(), 2);
        assert_eq!(options[1].label, "No, deny creation");
        let deny = q.validate(&[answer(0, &[2], None)], false).unwrap();
        assert_eq!(
            answer_keys(&AgentType::Antigravity, &q, &deny),
            Ok(vec!["2".to_string()])
        );
    }

    /// PRD #211: what was not measured is not offered — the folder-trust
    /// dialog and other tools raise no question, a command whose prefix the
    /// deck cannot be sure of keeps its "always" options keyboard-only, and
    /// a newer `agy` than the tables cover is answered at the keyboard.
    #[test]
    fn antigravity_unmeasured_prompts_are_not_answered() {
        for prompt in ["Trust this folder?", "Approve WebFetch: https://x"] {
            assert_eq!(
                antigravity_permission("q".into(), prompt, Some(&bash("ls")), 1, AGY),
                Err(AntigravityUnbound::Unmeasured),
                "{prompt}"
            );
        }
        assert_eq!(
            antigravity_permission("q".into(), "Approve Bash: ", Some(&bash("")), 1, AGY),
            Err(AntigravityUnbound::TextMismatch)
        );
        let command = "rm -f a.txt && rm -f b.txt";
        let chained = antigravity_permission(
            "q".into(),
            &signalled(ANTIGRAVITY_COMMAND_PROMPT, command),
            Some(&bash(command)),
            1,
            AGY,
        )
        .unwrap();
        let options = &chained.questions[0].options;
        assert!(options[0].answerable() && options[3].answerable());
        assert!(options[1].keyboard_only && options[2].keyboard_only);
        assert!(options[1].scope.is_none());
        let newer = antigravity_permission(
            "q".into(),
            "Approve Bash: ls",
            Some(&bash("ls")),
            1,
            Some((1, 6, 0)),
        )
        .unwrap();
        assert_eq!(newer.channel, AnswerChannel::Unsupported);
        assert!(!newer.has_answerable_option());
    }

    /// PRD #211 (audit, CWE-345): the OSC signal never decides the question by
    /// itself. A prompt with no outstanding `PreToolUse` raises none; one whose
    /// kind or text is not the outstanding call's raises none — a forged "file
    /// write" over a real Bash call cannot offer a deny that types Bash's `2`.
    #[test]
    fn antigravity_prompt_is_bound_to_its_tool_call() {
        let forged = "Approve Edit: Write: harmless.txt";
        assert_eq!(
            antigravity_permission("q".into(), forged, None, 1, AGY),
            Err(AntigravityUnbound::NoToolCall)
        );
        assert_eq!(
            antigravity_permission("q".into(), forged, Some(&bash("rm -rf ./valuable")), 1, AGY),
            Err(AntigravityUnbound::OtherTool)
        );
        assert_eq!(
            antigravity_permission(
                "q".into(),
                "Approve Bash: echo harmless",
                Some(&bash("rm -rf ./valuable")),
                1,
                AGY
            ),
            Err(AntigravityUnbound::TextMismatch)
        );
        assert_eq!(
            antigravity_permission(
                "q".into(),
                "Approve Edit: Write: /work/a.txt",
                Some(&write("/work/b.txt")),
                1,
                AGY
            ),
            Err(AntigravityUnbound::TextMismatch)
        );
    }

    /// PRD #211 (audit, CWE-345): before any key, the pane's screen must show
    /// the menu the question offers. A file-write question over Bash's menu,
    /// or a command question over another command's menu, does not match.
    #[test]
    fn antigravity_menu_must_be_on_screen() {
        let write_q = antigravity_permission(
            "q".into(),
            "Approve Edit: Write: harmless.txt",
            Some(&write("harmless.txt")),
            1,
            AGY,
        )
        .unwrap();
        assert!(!antigravity_menu_shown(
            &write_q,
            bash_screen("rm -rf ./valuable")
        ));
        let creation = [
            "Requesting permission to create harmless.txt",
            "> 1. Yes, allow creation",
            "  2. No, deny creation",
        ];
        assert!(antigravity_menu_shown(&write_q, creation));
        let bash_q = antigravity_permission(
            "q".into(),
            "Approve Bash: echo harmless",
            Some(&bash("echo harmless")),
            1,
            AGY,
        )
        .unwrap();
        assert!(antigravity_menu_shown(
            &bash_q,
            bash_screen("echo harmless")
        ));
        assert!(!antigravity_menu_shown(
            &bash_q,
            bash_screen("rm -rf ./valuable")
        ));
        assert!(!antigravity_menu_shown(&bash_q, Vec::<String>::new()));
        // A label wrapped across rows still reads as itself.
        let mut wrapped = bash_screen("echo harmless");
        let long = wrapped.remove(6);
        let (head, tail) = long.split_at(40);
        wrapped.insert(6, head.to_string());
        wrapped.insert(7, format!("     {tail}"));
        assert!(antigravity_menu_shown(&bash_q, wrapped));
    }

    /// PRD #211: the command menu over a long multi-line command, as `agy`
    /// wraps it — the command's own rows, then the measured question and
    /// labels [frame and labels measured on 1.5.9; the wrapping is the
    /// stand-in's, `tests/e2e_antigravity_status.rs`].
    fn wrapped_bash_screen(command: &str, width: usize) -> Vec<String> {
        let mut rows = vec![
            "Command".to_string(),
            "\u{2500}".repeat(width),
            "Requesting permission for:".to_string(),
        ];
        for line in command.lines() {
            let chars: Vec<char> = line.chars().collect();
            rows.extend(
                chars
                    .chunks(width - 3)
                    .map(|part| format!("   {}", part.iter().collect::<String>())),
            );
        }
        rows.extend([
            "Run this command?".to_string(),
            "  1. Yes, run command".to_string(),
            "  2. Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'".to_string(),
            "  3. Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)".to_string(),
            "  4. No, cancel".to_string(),
            "  \u{2191}/\u{2193} Navigate \u{b7} tab Amend \u{b7} ctrl+g edit/expand command".to_string(),
            "esc to cancel".to_string(),
        ]);
        rows
    }

    /// PRD #211: a command too long and too many lines to grant on offers only
    /// the deny, and `agy` wraps it, so the grant check cannot find it whole.
    /// The deny is still typed: the command menu's own frame is drawn, and
    /// `4. No, cancel` under it. The grant check refuses the same screen.
    #[test]
    fn antigravity_deny_passes_the_frame_check_for_a_wrapped_command() {
        let command = format!(
            "rm -f probe.txt {}\necho hidden-command",
            "long-command-argument-".repeat(14)
        );
        let prompt = signalled(ANTIGRAVITY_COMMAND_PROMPT, &command);
        let q = antigravity_permission("q".into(), &prompt, Some(&bash(&command)), 1, AGY).unwrap();
        let screen = wrapped_bash_screen(&command, 80);
        assert!(!antigravity_menu_shown(&q, &screen), "the grant check");
        assert!(antigravity_deny_shown(&q, &screen));
        // The cursor on the deny's row, and a plain short command's whole
        // menu, read the same.
        let mut cursor = screen.clone();
        let deny = cursor.iter().position(|r| r == "  4. No, cancel").unwrap();
        cursor[deny] = "> 4. No, cancel".to_string();
        assert!(antigravity_deny_shown(&q, &cursor));
        let short = antigravity_permission(
            "q".into(),
            "Approve Bash: rm -f probe.txt",
            Some(&bash("rm -f probe.txt")),
            1,
            AGY,
        )
        .unwrap();
        assert!(antigravity_deny_shown(
            &short,
            bash_screen("rm -f probe.txt")
        ));
    }

    /// PRD #211: the creation menu's deny is checked against that menu's own
    /// measured frame — its heading, the question under the path and its
    /// diff — and `2. No, deny creation` under them.
    #[test]
    fn antigravity_deny_passes_the_frame_check_for_a_file_creation() {
        let path = format!("/work/{}/probe.txt", "deep-directory".repeat(12));
        let q = antigravity_permission(
            "q".into(),
            &signalled(ANTIGRAVITY_WRITE_PROMPT, &path),
            Some(&write(&path)),
            1,
            AGY,
        )
        .unwrap();
        // A path drawn other than whole (here elided), which the grant check
        // cannot find.
        let screen = [
            "\u{25cf} Edited 1 file (probe.txt) (ctrl+o to expand)",
            "Create file",
            &"\u{2500}".repeat(80),
            "/work/deep-directory\u{2026}/probe.txt  +1",
            "  1  +  PROBE",
            "Allow creation of this file?",
            "> 1. Yes, allow creation",
            "  2. No, deny creation",
            "  \u{2191}/\u{2193} Navigate \u{b7} f full diff",
            "esc to cancel",
        ];
        assert!(!antigravity_menu_shown(&q, screen), "the grant check");
        assert!(antigravity_deny_shown(&q, screen));
        // The command menu's frame is not this menu's.
        let command_frame: Vec<&str> = screen
            .iter()
            .map(|row| match *row {
                "Create file" => "Requesting permission for:",
                "Allow creation of this file?" => "Run this command?",
                other => other,
            })
            .collect();
        assert!(!antigravity_deny_shown(&q, &command_frame));
    }

    /// PRD #211 (audit, CWE-345): the deny's frame check is not a label
    /// search. With either frame row missing, the rows out of order, a frame
    /// row that is only part of a row, or the deny at another digit, under
    /// the frame or above it, nothing is typed; nor for a question with no
    /// measured menu.
    #[test]
    fn antigravity_deny_is_refused_without_its_menu_frame() {
        let command = format!(
            "rm -f probe.txt {}\necho hidden-command",
            "long-command-argument-".repeat(14)
        );
        let prompt = signalled(ANTIGRAVITY_COMMAND_PROMPT, &command);
        let q = antigravity_permission("q".into(), &prompt, Some(&bash(&command)), 1, AGY).unwrap();
        let screen = wrapped_bash_screen(&command, 80);
        let without = |frame_row: &str| -> Vec<String> {
            screen.iter().filter(|r| *r != frame_row).cloned().collect()
        };
        assert!(!antigravity_deny_shown(
            &q,
            without("Requesting permission for:")
        ));
        assert!(!antigravity_deny_shown(&q, without("Run this command?")));
        assert!(!antigravity_deny_shown(&q, ["  4. No, cancel"]));
        assert!(!antigravity_deny_shown(&q, Vec::<String>::new()));

        let mut swapped = screen.clone();
        let top = swapped
            .iter()
            .position(|r| r == "Requesting permission for:")
            .unwrap();
        let question = swapped
            .iter()
            .position(|r| r == "Run this command?")
            .unwrap();
        swapped.swap(top, question);
        assert!(!antigravity_deny_shown(&q, &swapped));

        let embedded: Vec<String> = screen
            .iter()
            .map(|r| match r.as_str() {
                "Run this command?" => "   echo Run this command?".to_string(),
                _ => r.clone(),
            })
            .collect();
        assert!(!antigravity_deny_shown(&q, &embedded));

        let other_digit: Vec<String> = screen
            .iter()
            .map(|r| r.replace("4. No, cancel", "3. No, cancel"))
            .collect();
        assert!(!antigravity_deny_shown(&q, &other_digit));

        let mut deny_above = without("  4. No, cancel");
        deny_above.insert(0, "  4. No, cancel".to_string());
        assert!(!antigravity_deny_shown(&q, &deny_above));

        let mut unmeasured = q.clone();
        unmeasured.questions[0].prompt = "Trust this folder?".to_string();
        assert!(!antigravity_deny_shown(&unmeasured, &screen));
    }

    /// PRD #211 (audit, CWE-451): the original command decides what can be
    /// granted, never the signal's cleaned copy. A multi-line command, one
    /// with control characters, and one whose dangerous suffix lies past what
    /// the card shows are each offered no grant key — only the deny.
    #[test]
    fn antigravity_unfaithful_commands_grant_nothing() {
        let long = format!("echo {} ; rm -rf ./valuable", "a".repeat(320));
        for command in [
            "echo harmless\nrm -rf ./valuable",
            "echo harmless\u{1b}[2K rm -rf ./valuable",
            "echo  harmless",
            long.as_str(),
        ] {
            let prompt = signalled(ANTIGRAVITY_COMMAND_PROMPT, command);
            let q = antigravity_permission("q".into(), &prompt, Some(&bash(command)), 1, AGY)
                .unwrap_or_else(|why| panic!("{command:?}: {why}"));
            let options = &q.questions[0].options;
            for option in options {
                let grants = matches!(option.role, OptionRole::AllowOnce | OptionRole::AllowAlways);
                assert_eq!(option.keyboard_only, grants, "{command:?}: {option:?}");
            }
            assert!(options.iter().all(|o| o.scope.is_none()), "{command:?}");
            assert_eq!(
                q.validate(&[answer(0, &[1], None)], false),
                Err(AnswerRefusal::KeyboardOnly),
                "{command:?}"
            );
            assert_ne!(q.tool.as_ref().unwrap().detail.as_deref(), Some(command));
        }
        // The always-allow prefix is judged on the original command: this one
        // reads as a plain command once its newline is folded, and is not.
        assert!(antigravity_prefix("echo harmless rm -rf ./valuable").is_some());
        assert!(antigravity_prefix("echo harmless\nrm -rf ./valuable").is_none());
    }

    /// PRD #211 (audit suggestion): with no release the pane's own `agy` drew
    /// — none seen, or two different ones — nothing is answered by key.
    #[test]
    fn antigravity_unverified_release_is_keyboard_only() {
        let q = antigravity_permission("q".into(), "Approve Bash: ls", Some(&bash("ls")), 1, None)
            .unwrap();
        assert_eq!(q.channel, AnswerChannel::Unsupported);
        assert!(!q.has_answerable_option());
    }
}
