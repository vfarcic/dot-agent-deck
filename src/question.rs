//! PRD #1631: the question an agent is waiting on.
//!
//! The daemon keeps one [`PendingQuestion`] per agent session
//! (`crate::state::SessionState::pending_question`) and carries it on the
//! snapshot (`crate::state::SessionSnapshot::pending_question`). It is built by
//! the agent's own PRODUCER — the deck's hook process, the OpenCode plugin's
//! `await-answer` child, the Pi extension — from what the agent reported, plus
//! the per-agent, per-version option tables in
//! [`crate::agent_registry::AgentSpec::questions`] for options an agent draws
//! on screen but never reports. The deck never reads the screen for it.
//!
//! The question is answered in the agent itself, at the keyboard. A producer
//! that can hold a hook-socket connection open while the agent's dialog is up
//! does so ([`AnswerChannel::Held`]), and the daemon shows the question for as
//! long as it holds, writing it only a [`QuestionReply`] that says it holds
//! the question or let it go.
//!
//! **Every text field is untrusted agent or model output**:
//! [`PendingQuestion::sanitized`] caps and strips it on arrival, and it is
//! shown verbatim and never interpreted.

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
    /// How a daemon through v0.52.4 may answer. Nothing in this build answers,
    /// but such a daemon can still be running when this build's hook raises a
    /// question: it types into or replies on `Keys` and `Held`, and refuses
    /// `Unsupported`, so the value must stay accurate
    /// (`docs/develop/agent-questions.md`, issue #2926).
    pub channel: AnswerChannel,
    /// Set when the question came from a subagent's event
    /// ([`crate::event::SUBAGENT_ID_METADATA_KEY`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_id: Option<String>,
    /// PRD #1631 (audit A4): the daemon's revision of this question — which
    /// registration of it on its pane this is. Minted by the daemon when it
    /// ingests the question (a held question's is its hold's generation) and
    /// never taken from a producer, so a question replaced under the same id,
    /// by another registration or with other content, carries another
    /// revision. A repeat of the pending question with the same id and content
    /// keeps it. `None` on a producer's copy, and on the TUI's own state before
    /// the daemon's stamped frame arrives. Additive optional.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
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
    /// PR #1698: the agent may or may not draw this option, on something the
    /// payload does not say — Claude Code's "Yes, and switch to auto mode".
    /// Where it is left out, every option after it is drawn one number lower
    /// than its `index`. Additive: a build that does not know it reads the
    /// option as before.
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
    /// A role this build does not know. Deserialize-only.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerChannel {
    /// A producer holds a hook-socket connection open while the agent asks
    /// this question.
    Held,
    /// Nothing holds it; its options are read from the agent's option table,
    /// which names the key each one is answered with.
    Keys,
    /// Nothing holds it, and the deck has no verified table for its options.
    Unsupported,
    /// Deserialize-only; treated as unsupported.
    #[serde(other)]
    Unknown,
}

/// A line the daemon writes down a question connection: `held` once it holds
/// the question for a producer that asked to be told, and a release when it
/// lets the question go.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionReply {
    pub question_id: String,
    pub outcome: ReplyOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ReleaseReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyOutcome {
    Released,
    /// The daemon holds the question: the reply that ends the hold follows on
    /// the same connection. Sent only to a producer that asked for it
    /// ([`crate::event::QuestionSignal::confirm_hold`]).
    Held,
    #[serde(other)]
    Unknown,
}

/// Why a held connection was let go. Every reason means the same thing to a
/// producer — stop holding — and is kept for logs.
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
    pub fn released(question_id: &str, reason: ReleaseReason) -> Self {
        Self {
            question_id: question_id.to_string(),
            outcome: ReplyOutcome::Released,
            reason: Some(reason),
        }
    }

    /// The line a daemon writes when it starts holding `question_id` for a
    /// producer that asked to be told ([`ReplyOutcome::Held`]).
    pub fn held(question_id: &str) -> Self {
        Self {
            question_id: question_id.to_string(),
            outcome: ReplyOutcome::Held,
            reason: None,
        }
    }

    /// Whether the daemon refused the message outright, so the event it
    /// carried was not applied ([`ReleaseReason::Refused`]).
    pub fn refused(&self) -> bool {
        self.outcome == ReplyOutcome::Released && self.reason == Some(ReleaseReason::Refused)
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
        let mut unsupported = self.questions.len() > MAX_QUESTIONS;
        let mut questions = Vec::new();
        for question in self.questions.into_iter().take(MAX_QUESTIONS) {
            unsupported |= question.options.len() > shown_options;
            let options: Vec<QuestionOption> = question
                .options
                .into_iter()
                .take(shown_options)
                .map(|option| QuestionOption {
                    index: option.index,
                    label: clean(&option.label, MAX_LABEL_BYTES, false),
                    description: clean_opt(option.description, MAX_DESCRIPTION_BYTES),
                    role: option.role,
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
            unsupported |= options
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
            channel: if unsupported {
                AnswerChannel::Unsupported
            } else {
                self.channel
            },
            subagent_id: clean_opt(self.subagent_id, MAX_LABEL_BYTES),
            revision: self.revision,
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
            tool: q.tool.clone().map(|tool| QuestionTool {
                use_id: None,
                ..tool
            }),
            ..q.clone()
        };
        bare(self) == bare(other)
    }
}

// ---------------------------------------------------------------------------
// Option tables → options
// ---------------------------------------------------------------------------

/// The table options for `menu` that apply under `when`, as question options
/// numbered from `first_index`. Whether the table covers `version` decides
/// the channel ([`channel_for`]), not the options.
fn table_options(
    tables: Option<&QuestionTables>,
    menu: MenuKind,
    version: Option<(u64, u64, u64)>,
    first_index: u32,
    when: &dyn Fn(TableWhen) -> bool,
    fill: &dyn Fn(&str) -> String,
) -> Vec<QuestionOption> {
    let Some(tables) = tables else {
        return Vec::new();
    };
    tables
        .menu(menu)
        .iter()
        .filter(|option| when(option.when) && option.drawn_on(version))
        .enumerate()
        .map(|(i, option)| table_option(option, first_index + i as u32, fill))
        .collect()
}

fn table_option(option: &TableOption, index: u32, fill: &dyn Fn(&str) -> String) -> QuestionOption {
    QuestionOption {
        index,
        label: fill(option.label),
        description: None,
        role: option.role,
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
    /// draws an option the deck does not know, so the options the card lists
    /// would not match the ones the agent draws.
    fn all_read(&self) -> bool {
        self.options.len() == self.listed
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
/// chooses the option's label and whose values fill it.
pub fn claude_always_update(suggestions: Option<&Value>) -> Option<Value> {
    suggestions?.as_array()?.first().cloned()
}

/// A Claude Code permission mode in words, for the label. `None` for a mode
/// this build does not know.
fn claude_mode(mode: &str) -> Option<&'static str> {
    Some(match mode {
        "acceptEdits" => "accept edits",
        "bypassPermissions" => "bypass permissions",
        "plan" => "plan mode",
        "default" => "the default mode",
        "dontAsk" => "don't ask",
        _ => return None,
    })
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
        .map(|mode| claude_mode(mode).unwrap_or(mode))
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
///   one, then, for `Bash` in the `default` or `acceptEdits`
///   `permission_mode`, Claude's "Yes, and switch to auto mode", and No; held.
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
            let mut unsupported = false;
            let questions = tool_input
                .and_then(|input| input.get("questions"))
                .and_then(Value::as_array)
                .map(|questions| {
                    questions
                        .iter()
                        .map(|question| {
                            let payload = payload_options(question);
                            unsupported |= !own_options_fit(payload.listed) || !payload.all_read();
                            let next = payload.listed as u32 + 1;
                            let mut options = payload.options;
                            options.extend(table_options(
                                tables,
                                MenuKind::ChoiceAppended,
                                version,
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
                    channel: if unsupported {
                        AnswerChannel::Unsupported
                    } else {
                        AnswerChannel::Held
                    },
                    subagent_id: None,
                    revision: None,
                },
                hold: true,
            }
        }
        "ExitPlanMode" => {
            let options = table_options(tables, MenuKind::Plan, version, 1, &|_| true, &no_fill);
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
            let options = table_options(
                tables,
                MenuKind::Permission,
                version,
                1,
                &|when| {
                    when == TableWhen::Always
                        || Some(when) == wanted
                        || (when == TableWhen::AutoModeOffer && auto_mode)
                },
                &fill,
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
                },
                hold: true,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Producers: Codex
// ---------------------------------------------------------------------------

/// PRD #1631: a Codex `PermissionRequest` → a [`QuestionKind::Permission`]
/// answered by keys from Codex's command-approval table. Never held: a running
/// `PermissionRequest` hook hides Codex's prompt from a keyboard user
/// [observed on 0.160.0].
pub fn codex_permission_request(
    id: String,
    tool_name: &str,
    tool_detail: Option<String>,
    raised_at_ms: i64,
    version: Option<(u64, u64, u64)>,
) -> PendingQuestion {
    let tables = agent_tables(&AgentType::Codex);
    let options = table_options(
        tables,
        MenuKind::Permission,
        version,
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
    }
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
    let mut unsupported = false;
    let questions = tool_input?
        .get("questions")?
        .as_array()?
        .iter()
        .map(|question| {
            let payload = payload_options(question);
            // Past nine options of its own the form is keyboard-only, which
            // also covers past MAX_OPTIONS ([`own_options_fit`]).
            unsupported |= payload.listed > CODEX_DIGIT_OPTIONS as usize || !payload.all_read();
            let next = payload.listed as u32 + 1;
            let mut options = payload.options;
            options.extend(table_options(
                tables,
                MenuKind::ChoiceAppended,
                version,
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
        channel: if unsupported {
            AnswerChannel::Unsupported
        } else {
            channel_for(tables, version, AnswerChannel::Keys)
        },
        subagent_id: None,
        revision: None,
    })
}

// ---------------------------------------------------------------------------
// Producers: Devin (from its documentation; untested)
// ---------------------------------------------------------------------------

/// PRD #1631: a Devin `PermissionRequest` → a [`QuestionKind::Permission`]
/// whose options come from a table built from Devin's documentation, which no
/// logged-in Devin has verified. Not held: whether a running hook hides
/// Devin's prompt is unknown.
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
/// When the original command or path cannot be shown faithfully — more than
/// one line, control characters, whitespace the card would fold, or longer
/// than the card shows ([`antigravity_shown_whole`]) — the card names the
/// signal's cleaned copy instead (audit, CWE-451).
///
/// `version` is the release the pane's own `agy` drew in its header; `None`
/// (not seen, or two different ones) makes the channel
/// [`AnswerChannel::Unsupported`], since the measured menu is that of the
/// measured release only.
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
    // signal's cleaned copy.
    let shown = if faithful {
        subject
    } else {
        &prompt[lead.len()..]
    };
    let options = table_options(tables, menu, version, 1, &|_| true, &|s: &str| {
        s.replace("{detail}", shown)
    });
    let channel = match version {
        Some(_) => channel_for(tables, version, AnswerChannel::Keys),
        None => AnswerChannel::Unsupported,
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
    let options = table_options(
        tables,
        MenuKind::Permission,
        None,
        1,
        &|_| true,
        &|s: &str| s.to_string(),
    );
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
    })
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
    let mut unsupported = false;
    let questions = props
        .get("questions")?
        .as_array()?
        .iter()
        .map(|question| {
            let payload = payload_options(question);
            unsupported |= !own_options_fit(payload.listed) || !payload.all_read();
            let next = payload.listed as u32 + 1;
            let mut options = payload.options;
            if question.get("custom").and_then(Value::as_bool) != Some(false) {
                options.extend(table_options(
                    tables,
                    MenuKind::ChoiceAppended,
                    None,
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
        channel: if unsupported {
            AnswerChannel::Unsupported
        } else {
            AnswerChannel::Held
        },
        subagent_id: None,
        revision: None,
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
        maybe_hidden: false,
    };
    let choice = |index: u32, label: &str| QuestionOption {
        index,
        label: label.to_string(),
        description: None,
        role: OptionRole::Choice,
        maybe_hidden: false,
    };
    let mut unsupported = false;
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
                unsupported = true;
            }
            let custom = field.get("custom").and_then(Value::as_bool) == Some(true);
            let (options, multi_select) = match kind {
                "boolean" => (vec![choice(1, "Yes"), choice(2, "No")], false),
                "string" | "multiselect" if field.get("options").is_some() => {
                    let payload = payload_options(field);
                    unsupported |= !own_options_fit(payload.listed) || !payload.all_read();
                    let next = payload.listed as u32 + 1;
                    let mut options = payload.options;
                    if custom {
                        options.push(free_text(next));
                    }
                    // An `options` key with no entry the deck could read and
                    // no custom value leaves nothing to answer with: keep the
                    // field as one option on an unsupported channel, as for a
                    // kind the deck cannot express, so the form stays on the card
                    // rather than being dropped by
                    // [`PendingQuestion::sanitized`].
                    if options.is_empty() {
                        unsupported = true;
                        options.push(free_text(1));
                    }
                    (options, kind == "multiselect")
                }
                "string" | "number" | "integer" => (vec![free_text(1)], false),
                // A field the deck cannot express (`external`, a kind newer
                // than this build) keeps one option, so the form stays on
                // the card as keyboard-only rather than being
                // dropped as a question with nothing to show
                // ([`PendingQuestion::sanitized`] refuses one with no
                // options; audit I2).
                _ => {
                    unsupported = true;
                    (vec![free_text(1)], false)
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
        channel: if unsupported {
            AnswerChannel::Unsupported
        } else {
            AnswerChannel::Held
        },
        subagent_id: None,
        revision: None,
    })
}

/// The label of a form field's free-text option ([`opencode_form_asked`]).
pub const FORM_FREE_TEXT_LABEL: &str = "Type your own answer";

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
    })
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
                    option(2, "Always", OptionRole::AllowAlways),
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
                        option(4, "Chat about this", OptionRole::Choice),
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
    /// option role this build has never heard of. It still decodes, and each
    /// unknown value reads as Unknown.
    #[spec("question/model/002")]
    #[test]
    fn question_model_002_unknown_values_decode_as_unknown() {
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
        assert_eq!(question.questions[0].options[1].role, OptionRole::Choice);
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

    /// Scenario: OpenCode asks a form of nine questions, one more than the
    /// deck shows. The card shows the first eight, and the form is
    /// keyboard-only: none of its options is offered.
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
        assert_eq!(shown.channel, AnswerChannel::Unsupported);
    }

    /// Scenario: Codex asks a form whose second question has ten options, one
    /// more than a digit can pick. The whole form is keyboard-only: no option
    /// is offered. A form whose questions have nine options each keeps its
    /// option table, its tenth row Codex's own "None of the above".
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
        assert_eq!(wide.channel, AnswerChannel::Unsupported);

        let nine = form(9);
        assert_eq!(nine.channel, AnswerChannel::Keys);
        assert_eq!(
            nine.questions[1].options[9].label, "None of the above",
            "the tenth row is Codex's own None of the above"
        );
    }

    /// Scenario: Claude Code's `AskUserQuestion`, an OpenCode form and a Pi
    /// select each ask a question of seventeen options, one more than the
    /// deck offers. Each whole form is keyboard-only: it is shown, but no
    /// option is offered. The same questions at sixteen options stay held,
    /// with the options the deck appends after them still there.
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
        for (agent, wide) in [("claude", claude(17)), ("opencode", opencode(17))] {
            assert_eq!(
                wide.questions[1].options[0].label, "Option 1",
                "{agent}: shown"
            );
            assert_eq!(wide.channel, AnswerChannel::Unsupported, "{agent}");
        }
        let wide_pi = pi(17);
        assert_eq!(wide_pi.channel, AnswerChannel::Unsupported, "pi");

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
        let newest = claude_on(16, None);
        assert_eq!(newest.channel, AnswerChannel::Held);
        assert_eq!(newest.questions[1].options.len(), 17);
        assert_eq!(newest.questions[1].options[16].label, "Type something else");

        let full = opencode(16);
        assert_eq!(full.channel, AnswerChannel::Held);
        assert_eq!(full.questions[1].options.len(), 17);
        assert_eq!(full.questions[1].options[16].label, "Type your own answer");

        let full = pi(16);
        assert_eq!(full.channel, AnswerChannel::Held);
        assert_eq!(full.questions[0].options.len(), 16);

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
    /// unreadable one keep the number the agent draws beside them, and nothing
    /// is offered.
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
            assert_eq!(form.channel, AnswerChannel::Unsupported, "{agent}");
        }

        // Sanitizing is the backstop: options numbered with a gap, from a
        // producer that dropped one without saying so, turn the channel
        // unsupported.
        let mut gap = permission(AnswerChannel::Held);
        gap.questions[0].options[1].index = 4;
        let gap = gap.sanitized().expect("still shown");
        assert_eq!(gap.channel, AnswerChannel::Unsupported);
    }

    /// Scenario: A question with an option the agent may leave out is written
    /// to JSON and read back with the mark, and survives sanitizing; an
    /// unmarked option writes no key, so the JSON is what an older build
    /// wrote, and a question from a build that never sends the mark reads as
    /// unmarked. An older build's option type, which has no such field, reads
    /// the marked question as it always did.
    #[spec("question/model/008")]
    #[test]
    fn question_model_008_the_maybe_hidden_mark_is_additive() {
        let mut marked = permission(AnswerChannel::Held);
        marked.questions[0].options.insert(
            2,
            QuestionOption {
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
        // before: same number, label and role.
        #[derive(Deserialize)]
        struct OlderOption {
            index: u32,
            label: String,
            role: OptionRole,
        }
        let older: Vec<OlderOption> = serde_json::from_value(options.clone()).unwrap();
        let seen: Vec<(u32, &str, OptionRole)> = older
            .iter()
            .map(|o| (o.index, o.label.as_str(), o.role))
            .collect();
        assert_eq!(
            seen,
            vec![
                (1, "Yes", OptionRole::AllowOnce),
                (2, "Always", OptionRole::AllowAlways),
                (3, "Yes, and switch to auto mode", OptionRole::AllowAlways),
                (4, "No", OptionRole::Deny),
            ]
        );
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

    /// PRD #211: an Antigravity command approval bound to its `PreToolUse`
    /// gets the measured four-option menu, with the command filled into both
    /// "always" labels.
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
        let indices: Vec<u32> = options.iter().map(|o| o.index).collect();
        assert_eq!(indices, [1, 2, 3, 4]);
    }

    /// PRD #211: a file write bound to its `PreToolUse` gets the two-option
    /// creation menu, whose deny is option 2, not the command menu's 4.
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
        assert_eq!(options[1].index, 2);
    }

    /// PRD #211: what was not measured is not offered — the folder-trust
    /// dialog and other tools raise no question, and a newer `agy` than the
    /// tables cover gets the unsupported channel.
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
        let newer = antigravity_permission(
            "q".into(),
            "Approve Bash: ls",
            Some(&bash("ls")),
            1,
            Some((1, 6, 0)),
        )
        .unwrap();
        assert_eq!(newer.channel, AnswerChannel::Unsupported);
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

    /// PRD #211 (audit, CWE-451): a multi-line command, one with control
    /// characters, one with whitespace the card would fold, and one whose
    /// dangerous suffix lies past what the card shows are each named by the
    /// signal's cleaned copy, not passed off as the original command.
    #[test]
    fn antigravity_unfaithful_commands_are_named_by_the_signal() {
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
            assert_ne!(q.tool.as_ref().unwrap().detail.as_deref(), Some(command));
            assert_eq!(
                q.tool.as_ref().unwrap().detail.as_deref(),
                Some(&prompt[ANTIGRAVITY_COMMAND_PROMPT.len()..]),
                "{command:?}"
            );
        }
    }

    /// PRD #211 (audit suggestion): with no release the pane's own `agy` drew
    /// — none seen, or two different ones — the channel is unsupported.
    #[test]
    fn antigravity_unverified_release_is_keyboard_only() {
        let q = antigravity_permission("q".into(), "Approve Bash: ls", Some(&bash("ls")), 1, None)
            .unwrap();
        assert_eq!(q.channel, AnswerChannel::Unsupported);
    }
}
