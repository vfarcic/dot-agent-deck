//! Requests, answers and events of version 1.
//!
//! Within a version only optional additions are allowed: a reader ignores a
//! field it does not know, and reads a word it does not know as `Unknown`
//! where a later build may add one.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::action::Action;
use crate::refusal::{Code, Purpose, Refusal};
use crate::value::{
    AgentToken, Challenge, Chars, Digest, Digits, EndpointId, Instance, Invalid, KeyId, List,
    Number, PhoneId, Point, QuestionId, Raw, Secret, Signature, Utf8, is_false, present,
};

pub const MAX_AGENTS: usize = 200;
pub const MAX_DELIVERIES: usize = 20;
pub const MAX_QUESTIONS: usize = 8;
pub const MAX_OPTIONS: usize = 18;
const MAX_VERSIONS: usize = 16;

// The daemon has a limit of its own for each of these, and the value must not
// be cut. `tests/phone_contract_limits.rs` in the root package compares them.
/// The longest text that is sent to an agent, in characters.
pub const MAX_TEXT_CHARS: usize = 4000;
/// The longest id of a Brief's component, in characters.
pub const MAX_COMPONENT_CHARS: usize = 64;
/// The longest path of a value in a Brief, in characters.
pub const MAX_PATH_CHARS: usize = 64;
/// The longest name of a decision in a Brief, in characters.
pub const MAX_DECISION_CHARS: usize = 256;
pub const MAX_PROMPT_BYTES: usize = 500;
/// The longest header or label of an option.
pub const MAX_LABEL_BYTES: usize = 120;
pub const MAX_DESCRIPTION_BYTES: usize = 300;

/// What the fields of a message have to satisfy together. Each one alone is
/// checked while it is read.
pub trait Check {
    fn check(&self) -> Result<(), Invalid> {
        Ok(())
    }
}

/// A request: its name and what answers it.
pub trait Ask: Serialize + DeserializeOwned + Check {
    const OP: &'static str;
    type Answer: Serialize + DeserializeOwned + Check;
}

/// A request that cannot be served, with its `id` if that could be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadRequest {
    pub id: Option<Number>,
    pub code: Code,
}

#[derive(Serialize)]
struct Outgoing<'a, T> {
    id: Number,
    op: &'a str,
    #[serde(flatten)]
    fields: &'a T,
}

macro_rules! requests {
    ($($name:ident = $op:literal => $answer:ty,)*) => {
        #[derive(Debug, Clone)]
        pub enum Request {
            $($name($name),)*
        }

        $(impl Ask for $name {
            const OP: &'static str = $op;
            type Answer = $answer;
        })*

        impl Request {
            pub const OPS: &[&str] = &[$($op,)*];

            /// One message of a phone, without its length.
            pub fn read(json: &[u8]) -> Result<(Number, Self), BadRequest> {
                #[derive(Deserialize)]
                struct Head {
                    id: Number,
                    op: String,
                }
                let bad = |id, code| BadRequest { id, code };
                let head: Head = serde_json::from_slice(json)
                    .map_err(|_| bad(None, Code::RequestInvalid))?;
                if head.id.get() == 0 {
                    return Err(bad(None, Code::RequestInvalid));
                }
                let request = match head.op.as_str() {
                    $($op => read::<$name>(json).map(Self::$name),)*
                    _ => return Err(bad(Some(head.id), Code::UnknownRequest)),
                };
                match request {
                    Ok(request) => Ok((head.id, request)),
                    Err(_) => Err(bad(Some(head.id), Code::RequestInvalid)),
                }
            }
        }
    };
}

requests! {
    Hello = "hello" => HelloAnswer,
    Pair = "pair" => PairAnswer,
    ListAgents = "list_agents" => Agents,
    Watch = "watch" => Done,
    OpenAgent = "open_agent" => OpenedAgent,
    AskChallenge = "challenge" => GivenChallenge,
    Confirm = "confirm" => Confirmed,
    SendPrompt = "send_prompt" => Sent,
    Press = "press" => Sent,
    RefreshBrief = "refresh_brief" => Refreshed,
    Answer = "answer" => Answered,
    AllowOnce = "allow_once" => Answered,
    Cancel = "cancel" => ActionResult,
    ActionStatus = "action_status" => ActionResult,
    PushRegister = "push_register" => NotificationKey,
    NotificationKeyStored = "notification_key_stored" => Done,
    PushSettings = "push_settings" => Done,
}

/// The bytes of one request, with its length.
pub fn write_request<T: Ask>(id: Number, request: &T) -> Result<Vec<u8>, Code> {
    request.check().map_err(|_| Code::RequestInvalid)?;
    if id.get() == 0 {
        return Err(Code::RequestInvalid);
    }
    let message = Outgoing {
        id,
        op: T::OP,
        fields: request,
    };
    crate::wire::encode(&message, crate::wire::MAX_FROM_PHONE)
}

fn read<T: DeserializeOwned + Check>(json: &[u8]) -> Result<T, Invalid> {
    let message: T =
        serde_json::from_slice(json).map_err(|_| Invalid("not the fields of this message"))?;
    message.check()?;
    Ok(message)
}

// ---------------------------------------------------------------- requests

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Ios,
    Android,
}

/// The first message of a session. Its shape is the same in every version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub versions: List<MAX_VERSIONS, u32>,
    pub app_version: Chars<1, 32>,
    pub platform: Platform,
}

impl Check for Hello {
    fn check(&self) -> Result<(), Invalid> {
        require(!self.versions.is_empty(), "no version")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pair {
    pub secret: Secret<16>,
    pub name: Chars<1, 40>,
    /// The phone's iroh id, new for each pairing.
    pub endpoint_id: EndpointId,
    /// Comes with its signature or not at all. Without it the phone can only
    /// read.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub approval_key: Option<Point>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub approval_signature: Option<Signature>,
}

impl Check for Pair {
    fn check(&self) -> Result<(), Invalid> {
        require(
            self.approval_key.is_some() == self.approval_signature.is_some(),
            "a key without its signature",
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListAgents {}
impl Check for ListAgents {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Watch {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub agent: Option<AgentToken>,
}
impl Check for Watch {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAgent {
    pub agent: AgentToken,
}
impl Check for OpenAgent {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AskChallenge {
    pub purpose: Purpose,
}
impl Check for AskChallenge {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirm {
    pub challenge: Challenge,
    pub signature: Signature,
}
impl Check for Confirm {}

/// One action of this phone: the daemon it was meant for, and a number that
/// goes up by one for each new action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionId {
    pub instance: Instance,
    pub number: Number,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendPrompt {
    pub action: ActionId,
    pub agent: AgentToken,
    pub text: Chars<1, MAX_TEXT_CHARS>,
}
impl Check for SendPrompt {}

/// What was chosen or typed at one path of a Brief. `Debug` does not show it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ControlValue {
    One(String),
    Many(Vec<String>),
}

impl fmt::Debug for ControlValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::One(_) => "(one value)",
            Self::Many(_) => "(values)",
        })
    }
}

/// A press of a control in a Brief.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Press {
    pub action: ActionId,
    pub agent: AgentToken,
    pub view_id: ViewId,
    pub revision: Number,
    pub component: Chars<1, MAX_COMPONENT_CHARS>,
    pub text: Chars<1, MAX_TEXT_CHARS>,
    pub values: BTreeMap<Chars<1, MAX_PATH_CHARS>, ControlValue>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub decision: Option<Chars<1, MAX_DECISION_CHARS>>,
}
impl Check for Press {}

pub type ViewId = Utf8<1, 128>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshBrief {
    pub action: ActionId,
    pub agent: AgentToken,
}
impl Check for RefreshBrief {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerEntry {
    /// Counted from 0.
    pub question: u8,
    /// The [`Choice::index`] of each chosen option.
    pub options: List<MAX_OPTIONS, u8>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub text: Option<Chars<1, 2000>>,
}

/// An answer that grants nothing. Either one entry for each question, or
/// `deny`, which is then `true`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Answer {
    pub action: ActionId,
    pub agent: AgentToken,
    pub question_id: QuestionId,
    pub question_revision: Number,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub answers: Option<List<MAX_QUESTIONS, AnswerEntry>>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub deny: Option<bool>,
}

impl Check for Answer {
    fn check(&self) -> Result<(), Invalid> {
        let ok = match (&self.answers, self.deny) {
            (None, Some(true)) => true,
            (Some(answers), None) => {
                !answers.is_empty()
                    && answers
                        .iter()
                        .enumerate()
                        .all(|(i, answer)| usize::from(answer.question) == i)
            }
            _ => false,
        };
        require(ok, "neither one answer for each question nor deny")
    }
}

/// Names no option: what it means is in the signed string.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllowOnce {
    pub action: ActionId,
    pub agent: AgentToken,
    pub question_id: QuestionId,
    pub question_revision: Number,
    pub action_digest: Digest,
    pub challenge: Challenge,
    pub signature: Signature,
}
impl Check for AllowOnce {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cancel {
    pub number: Number,
}
impl Check for Cancel {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionStatus {
    pub number: Number,
}
impl Check for ActionStatus {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushRegister {
    /// Lets the deck send to this phone through the push service.
    pub send: Secret<32>,
    /// Lets the deck remove this phone from the push service.
    pub remove: Secret<32>,
    pub enabled: bool,
    pub names: bool,
}
impl Check for PushRegister {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationKeyStored {
    pub key_generation: Number,
}
impl Check for NotificationKeyStored {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushSettings {
    pub enabled: bool,
    pub names: bool,
}
impl Check for PushSettings {}

// ----------------------------------------------------------------- answers

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Done {}
impl Check for Done {}

/// A phone that is not paired learns the version and that a code is open, and
/// nothing else.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HelloAnswer {
    PairingOpen { version: u32 },
    Paired(Paired),
}
impl Check for HelloAnswer {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    pub version: u32,
    pub deck_name: Utf8<0, 200>,
    pub instance: Instance,
    pub phone_id: PhoneId,
    pub generation: Number,
    /// The highest action number accepted from this phone, 0 for none.
    pub last_action: Number,
    /// Whether notifications can work at all.
    pub push: bool,
    pub sending: bool,
    pub reading_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairAnswer {
    pub digits: Digits,
    pub confirm_within_ms: Number,
}
impl Check for PairAnswer {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agents {
    pub revision: Number,
    pub agents: List<MAX_AGENTS, Agent>,
    /// There are more than [`MAX_AGENTS`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}
impl Check for Agents {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agent {
    pub agent: AgentToken,
    pub name: Chars<0, 80>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub role: Option<Chars<1, 80>>,
    /// The agent type's label.
    pub kind: Chars<1, 80>,
    pub status: Status,
    pub status_since_ms: Number,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub group: Option<Group>,
    /// Present while a question waits.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub question: Option<Waiting>,
}

/// The deck's own words for what an agent does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Thinking,
    Working,
    Compacting,
    Running,
    WaitingForInput,
    Waiting,
    Idle,
    Blocked,
    Error,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub kind: GroupKind,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<Chars<1, 80>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Standalone,
    Orchestration,
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub since_ms: Number,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenedAgent {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub brief: Option<Brief>,
    /// When the agent was last asked for a Brief.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub asked_at: Option<Number>,
    pub not_answering: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub question: Option<Question>,
    pub deliveries: List<MAX_DELIVERIES, Delivery>,
}

impl Check for OpenedAgent {
    fn check(&self) -> Result<(), Invalid> {
        self.question.as_ref().map_or(Ok(()), Question::check)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Brief {
    pub view_id: ViewId,
    pub revision: Number,
    pub composed_at: Number,
    pub catalog_version: u32,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub page_sections: Option<bool>,
    /// The deck's own JSON, which the shared page code draws.
    pub messages: Raw,
    /// As `messages`.
    pub checked_refs: Raw,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionKind {
    Permission,
    Choice,
    Plan,
    Confirm,
    #[serde(other, skip_serializing)]
    Unknown,
}

/// Where a question can be answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answerable {
    Phone,
    DenyOnly,
    Computer,
    #[serde(other, skip_serializing)]
    Unknown,
}

/// Why a question cannot be answered, or not allowed, on the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionWhy {
    AgentNotSupported,
    VersionNotChecked,
    Plan,
    ActionIncomplete,
    TooManyOptions,
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    pub revision: Number,
    pub kind: QuestionKind,
    pub age_ms: Number,
    pub questions: List<MAX_QUESTIONS, Part>,
    pub answer: Answerable,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub why: Option<QuestionWhy>,
    /// Only for a permission or a confirmation, and only when it is whole.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub action: Option<Action>,
    /// The deck's own digest of `action`, to compare with and never to sign.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub action_digest: Option<Digest>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub prompt: Utf8<0, MAX_PROMPT_BYTES>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub header: Option<Utf8<0, MAX_LABEL_BYTES>>,
    pub multi_select: bool,
    pub options: List<MAX_OPTIONS, Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    /// Counted from 1, with gaps where an option is not offered here.
    pub index: u8,
    pub label: Utf8<0, MAX_LABEL_BYTES>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<Utf8<0, MAX_DESCRIPTION_BYTES>>,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    AllowOnce,
    Deny,
    Choice,
    FreeText,
    #[serde(other, skip_serializing)]
    Unknown,
}

impl Check for Question {
    fn check(&self) -> Result<(), Invalid> {
        require(!self.questions.is_empty(), "a question without parts")?;
        require(
            self.questions
                .iter()
                .flat_map(|part| part.options.iter())
                .all(|option| option.index > 0),
            "an option without a number",
        )?;
        require(
            self.action.is_some() == self.action_digest.is_some()
                && (self.action.is_none() || self.asks_to_allow()),
            "an action that does not belong here",
        )
    }
}

impl Question {
    fn asks_to_allow(&self) -> bool {
        matches!(self.kind, QuestionKind::Permission | QuestionKind::Confirm)
    }

    /// The digest to sign for allowing this once, computed from the action in
    /// this question. `None` when the phone must not offer it, which includes
    /// a deck whose digest differs.
    pub fn digest_to_allow(&self) -> Option<Digest> {
        let allow = self
            .questions
            .iter()
            .flat_map(|part| part.options.iter())
            .filter(|option| option.role == Role::AllowOnce)
            .count();
        if self.answer != Answerable::Phone || !self.asks_to_allow() || allow != 1 {
            return None;
        }
        let digest = self.action.as_ref()?.digest();
        (self.action_digest == Some(digest)).then_some(digest)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub number: Number,
    pub state: DeliveryState,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub why: Option<DeliveryWhy>,
    pub text: Chars<0, MAX_TEXT_CHARS>,
    pub sent_at: Number,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Waiting,
    Typing,
    Delivered,
    Uncertain,
    NotDelivered,
    Cancelled,
    #[serde(other, skip_serializing)]
    Unknown,
}

/// The deck's own words for why a text waits or did not arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryWhy {
    AgentBusy,
    AgentNotReady,
    InputNotEmpty,
    CannotCheckInput,
    PasteOpen,
    CannotType,
    ScreenNotRecognised,
    BehindEarlier,
    AgentGone,
    ViewReplaced,
    NotTaken,
    LeftInInput,
    ActionExpired,
    SendingOff,
    #[serde(other, skip_serializing)]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GivenChallenge {
    pub challenge: Challenge,
    /// Milliseconds on the daemon's own clock since it started. Signed
    /// unchanged; it means nothing to the phone.
    pub expires_at: Number,
    pub expires_in_ms: Number,
}
impl Check for GivenChallenge {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirmed {
    pub valid_for_ms: Number,
}
impl Check for Confirmed {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sent {
    pub delivery: Delivery,
}
impl Check for Sent {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Refreshed {
    pub asked: bool,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub asked_at: Option<Number>,
}
impl Check for Refreshed {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Answered {
    pub outcome: Outcome,
}
impl Check for Answered {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Accepted,
    Unconfirmed,
}

/// The answer an earlier action got, with the name of its request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub op: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub delivery: Option<Delivery>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub outcome: Option<Outcome>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub asked: Option<bool>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub asked_at: Option<Number>,
}
impl Check for ActionResult {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationKey {
    pub notification_key: Secret<32>,
    pub key_id: KeyId,
    pub key_generation: Number,
}
impl Check for NotificationKey {}

// ------------------------------------------------------------------ events

macro_rules! events {
    ($($name:ident($fields:ty) = $event:literal,)*) => {
        #[derive(Debug, Clone, Serialize)]
        #[serde(tag = "event")]
        pub enum Event {
            $(#[serde(rename = $event)] $name($fields),)*
        }

        impl Event {
            pub const NAMES: &[&str] = &[$($event,)*];

            fn check(&self) -> Result<(), Invalid> {
                match self {
                    $(Self::$name(fields) => fields.check(),)*
                }
            }

            /// `None` for an event this build does not know, which a phone
            /// ignores.
            fn read(name: &str, json: &[u8]) -> Result<Option<Self>, Invalid> {
                Ok(Some(match name {
                    $($event => Self::$name(read(json)?),)*
                    _ => return Ok(None),
                }))
            }
        }
    };
}

events! {
    Paired(NowPaired) = "paired",
    PairingEnded(PairingEnded) = "pairing_ended",
    Agents(Agents) = "agents",
    BriefChanged(BriefChanged) = "brief_changed",
    QuestionChanged(QuestionChanged) = "question_changed",
    Delivery(DeliveryChanged) = "delivery",
    Sending(Sending) = "sending",
    Connection(Connection) = "connection",
    PhonePaired(PhonePaired) = "phone_paired",
    NotificationKey(NotificationKey) = "notification_key",
    Ended(Ended) = "ended",
}

/// The same fields as the answer to the hello of a paired phone, `state`
/// included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "HelloAnswer", into = "HelloAnswer")]
pub struct NowPaired(pub Paired);

impl TryFrom<HelloAnswer> for NowPaired {
    type Error = Invalid;

    fn try_from(answer: HelloAnswer) -> Result<Self, Invalid> {
        match answer {
            HelloAnswer::Paired(paired) => Ok(Self(paired)),
            HelloAnswer::PairingOpen { .. } => Err(Invalid("paired, and a state that is not")),
        }
    }
}

impl From<NowPaired> for HelloAnswer {
    fn from(paired: NowPaired) -> Self {
        Self::Paired(paired.0)
    }
}

impl Check for NowPaired {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingEnded {
    pub reason: PairingEndedReason,
}
impl Check for PairingEnded {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingEndedReason {
    Cancelled,
    Expired,
    Replaced,
    WrongDigits,
    #[serde(other, skip_serializing)]
    Unknown,
}

/// The phone fetches the new Brief itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BriefChanged {
    pub agent: AgentToken,
    pub view_id: ViewId,
    pub revision: Number,
}
impl Check for BriefChanged {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionChanged {
    pub agent: AgentToken,
    /// Left out when the question is gone.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub question: Option<Question>,
}
impl Check for QuestionChanged {
    fn check(&self) -> Result<(), Invalid> {
        self.question.as_ref().map_or(Ok(()), Question::check)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeliveryChanged {
    pub agent: AgentToken,
    pub delivery: Delivery,
}
impl Check for DeliveryChanged {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sending {
    pub on: bool,
}
impl Check for Sending {}

/// Where the phone finds the deck from now on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Connection {
    Relay {
        relay: Utf8<1, { crate::qr::MAX_RELAY_BYTES }>,
    },
    Direct {
        port: u16,
        addresses: List<{ crate::qr::MAX_ADDRESSES }, IpAddr>,
    },
}
impl Check for Connection {
    fn check(&self) -> Result<(), Invalid> {
        match self {
            Self::Relay { .. } => Ok(()),
            Self::Direct { port, addresses } => {
                require(*port != 0 && !addresses.is_empty(), "no address")
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhonePaired {
    pub name: Chars<1, 40>,
    pub at: Number,
}
impl Check for PhonePaired {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ended {
    pub reason: EndedReason,
}
impl Check for Ended {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndedReason {
    Revoked,
    ExpiredUnused,
    DeckStopping,
    Idle,
    #[serde(other, skip_serializing)]
    Unknown,
}

// ------------------------------------------------------- the deck's messages

/// One message of a deck.
#[derive(Debug)]
pub enum FromDeck {
    /// Read the value with [`read_answer`], as the request with this `id`
    /// says.
    Answer {
        id: Number,
        result: Result<Raw, Refusal>,
    },
    Event(Box<Event>),
    /// An event this build does not know.
    UnknownEvent,
}

impl FromDeck {
    /// One message without its length.
    pub fn read(json: &[u8]) -> Result<Self, Invalid> {
        #[derive(Deserialize)]
        struct Head {
            #[serde(default, deserialize_with = "present")]
            id: Option<Number>,
            #[serde(default, deserialize_with = "present")]
            ok: Option<Raw>,
            #[serde(default, deserialize_with = "present")]
            error: Option<Refusal>,
            #[serde(default, deserialize_with = "present")]
            event: Option<String>,
        }
        let head: Head =
            serde_json::from_slice(json).map_err(|_| Invalid("not a message of a deck"))?;
        let result = match (head.id, head.ok, head.error, head.event) {
            (Some(id), Some(ok), None, None) => (id, Ok(ok)),
            (Some(id), None, Some(error), None) => (id, Err(error)),
            (None, None, None, Some(event)) => {
                return Ok(match Event::read(&event, json)? {
                    Some(event) => Self::Event(Box::new(event)),
                    None => Self::UnknownEvent,
                });
            }
            _ => return Err(Invalid("neither an answer nor an event")),
        };
        Ok(Self::Answer {
            id: result.0,
            result: result.1,
        })
    }
}

/// The value of an [`FromDeck::Answer`].
pub fn read_answer<T: DeserializeOwned + Check>(ok: &Raw) -> Result<T, Invalid> {
    read(ok.0.get().as_bytes())
}

/// The bytes of one answer, with its length.
pub fn write_answer<T: Serialize + Check>(
    id: Number,
    result: Result<&T, &Refusal>,
) -> Result<Vec<u8>, Code> {
    #[derive(Serialize)]
    struct Message<'a, T> {
        id: Number,
        #[serde(skip_serializing_if = "Option::is_none")]
        ok: Option<&'a T>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<&'a Refusal>,
    }
    let (ok, error) = match result {
        Ok(ok) => {
            ok.check().map_err(|_| Code::RequestInvalid)?;
            (Some(ok), None)
        }
        Err(error) => (None, Some(error)),
    };
    crate::wire::encode(&Message { id, ok, error }, crate::wire::MAX_FROM_DECK)
}

/// The bytes of one event, with its length.
pub fn write_event(event: &Event) -> Result<Vec<u8>, Code> {
    event.check().map_err(|_| Code::RequestInvalid)?;
    crate::wire::encode(event, crate::wire::MAX_FROM_DECK)
}

fn require(ok: bool, why: &'static str) -> Result<(), Invalid> {
    if ok { Ok(()) } else { Err(Invalid(why)) }
}
