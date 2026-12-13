//! The intent-resolution seam.
//!
//! One model call carrying the command table, the live state the app already
//! has, and the transcript; one structured answer back. **The model returns a
//! situation, not a sentence** — the app renders every word the user reads,
//! from the table, in [`super::outcome`].
//!
//! M5 put two real backends behind this trait; PRD #802's provider work
//! removed one of them. The agent-CLI backend — which spawned the
//! pre-authenticated `claude` and so needed no key of the app's own — is gone,
//! and [`super::remote`] is what [`resolver_for`] can now choose.
//! [`StubResolver`] stays, and is what every test of everything downstream —
//! validation, param resolution, the rendered sentences — still drives, so none
//! of them needs a model, a credential or a network hop.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use super::meaning::{MeaningRequest, MeaningVerdict, Strictness};
use super::schema::AnnotatedCommand;
use super::{Transcript, VoiceDeck, VoiceDirectories, VoiceNewAgent};
use crate::dto::DesktopAgent;

/// Everything a backend is given for one utterance.
///
/// The command list arrives already annotated with `callable`, so a backend is
/// not handed the table and has no second answer about which screen is current:
/// the one it is given is the one validation will use.
pub struct IntentRequest<'a> {
    pub transcript: &'a Transcript,
    pub commands: &'a [AnnotatedCommand],
    /// The live agent snapshot the app already holds, for resolving a spoken
    /// reference like "the tester". Read-only here; a backend names an agent
    /// the way the user did and the app resolves it.
    pub agents: &'a [DesktopAgent],
    /// The decks the app observes, for resolving a spoken deck reference like
    /// "the build box" (PRD #1223). The whole observed fleet, not only the
    /// selected deck — naming a deck other than the one on screen is what a
    /// deck reference is for. Read-only here for `agents`' reason.
    pub decks: &'a [VoiceDeck],
    /// What the New agent dialog's directory browser is showing, when it is
    /// showing a listing (PRD #1223) — the set a spoken `dir_ref` like
    /// "billing" resolves against. `None` whenever there is nothing on screen
    /// to name; see [`VoiceDirectories`] for why this one piece is declared by
    /// the webview rather than read Rust-side.
    pub directories: Option<&'a VoiceDirectories>,
    /// What the New agent dialog shows besides its browser, while it is open
    /// (PRD #1223) — the Mode chips and agent entries a spoken
    /// `mode_ref` or `agent_type_ref` resolves against. `None` while the
    /// dialog is closed; see [`VoiceNewAgent`].
    pub new_agent: Option<&'a VoiceNewAgent>,
    /// PR #2491 (2026-11-25) — the agent dashboard's view and whether Needs
    /// you only is on, as the voice panel declared them with this utterance on
    /// the dashboard. `None` elsewhere, and from a webview that declares no
    /// dashboard. See [`super::VoiceDashboard`].
    pub dashboard: Option<&'a super::VoiceDashboard>,
}

/// What a backend answers with: an action id and the params as the user
/// referred to them.
///
/// The params are **unresolved** on purpose — `"tester"`, not an agent id. The
/// app owns resolution against live state, so a backend cannot assert that an
/// agent exists.
///
/// # A `null` param is an ABSENT param, and that is forced rather than lenient
///
/// A params object may carry a `null` for a param the user did not refer to —
/// how a strict schema that lists every param spells *optional*, and what a
/// server that enforces nothing may still send. Dropping those here is what
/// keeps that a detail of one envelope. A `null` arriving as an empty string
/// would resolve against nothing and render `no agent here matches ""`;
/// arriving as absent, it is [`super::VoiceOutcome::ParamMissing`], which is
/// the same sentence the other protocol produces for the same situation.
///
/// # The params may also arrive as a list
///
/// [`super::openai::response_schema`] asks for `params` as a list of `{"name",
/// "value"}` pairs, one per param the user referred to, which is the shortest
/// reply strict mode can express (see its doc comment). The list is read into
/// the same map, and a params object or list that names one param twice is
/// refused — with a value or a `null` either time: two answers for one param,
/// reduced to one by position, would be an answer nobody gave.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IntentAnswer {
    pub action: String,
    #[serde(default, deserialize_with = "params_without_nulls")]
    pub params: BTreeMap<String, String>,
    /// PRD #1184: the ordered steps of an utterance that asked for two or
    /// three things one after another, each with the words of the transcript
    /// it came from. `None` (or one step) for every other answer, which is
    /// then the single action above, exactly as before chains existed. What
    /// the app accepts of it is [`super::chain`]'s to decide; the model only
    /// marks the steps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<IntentStep>>,
}

/// One step of a chain (PRD #1184): an action and its params as in
/// [`IntentAnswer`], and `said`, the words of the transcript that asked for
/// this step, which the app holds to the transcript before it believes them
/// ([`super::chain::spans`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct IntentStep {
    pub action: String,
    #[serde(default, deserialize_with = "params_without_nulls")]
    pub params: BTreeMap<String, String>,
    #[serde(default)]
    pub said: String,
}

impl IntentStep {
    /// This step as a single answer, for the checks a single pick goes through.
    pub fn answer(&self) -> IntentAnswer {
        IntentAnswer {
            action: self.action.clone(),
            params: self.params.clone(),
            steps: None,
        }
    }
}

/// [`IntentAnswer::params`] as either shape arrives — an object, with its
/// `null`s removed, or a list of named values — each name once.
///
/// A non-string, non-null value is still an error — `{"agent": 7}` is a backend
/// that did not honour the schema, and reading it as absent would turn a
/// malformed reply into a sentence blaming the user's phrasing.
fn params_without_nulls<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, String>, D::Error> {
    match AnsweredParams::deserialize(deserializer)? {
        AnsweredParams::Named(NamedParams(params)) => Ok(params
            .into_iter()
            .filter_map(|(name, value)| value.map(|value| (name, value)))
            .collect()),
        AnsweredParams::Listed(params) => {
            let mut named = BTreeMap::new();
            for ListedParam { name, value } in params {
                if named.insert(name, value).is_some() {
                    return Err(serde::de::Error::custom("a param named twice"));
                }
            }
            Ok(named)
        }
    }
}

/// The two shapes [`params_without_nulls`] reads.
#[derive(Deserialize)]
#[serde(untagged)]
enum AnsweredParams {
    Named(NamedParams),
    Listed(Vec<ListedParam>),
}

/// A params object, read entry by entry so that a name written twice is
/// refused before a map keeps one of its values: `{"agent": "tester",
/// "agent": "coder"}` read into a map is whichever came last, and a `null`
/// after a value would erase it.
struct NamedParams(BTreeMap<String, Option<String>>);

impl<'de> Deserialize<'de> for NamedParams {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(NamedParamsVisitor)
    }
}

struct NamedParamsVisitor;

impl<'de> serde::de::Visitor<'de> for NamedParamsVisitor {
    type Value = NamedParams;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object naming each param once")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<NamedParams, A::Error> {
        let mut named = BTreeMap::new();
        while let Some((name, value)) = map.next_entry::<String, Option<String>>()? {
            if named.insert(name, value).is_some() {
                return Err(serde::de::Error::custom("a param named twice"));
            }
        }
        Ok(NamedParams(named))
    }
}

/// One entry of a listed `params`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListedParam {
    name: String,
    value: String,
}

impl IntentAnswer {
    /// The "none of these" answer.
    pub fn none() -> Self {
        Self {
            action: super::table::NO_MATCH_ACTION.to_string(),
            params: BTreeMap::new(),
            steps: None,
        }
    }

    pub fn new(action: impl Into<String>) -> Self {
        Self {
            action: action.into(),
            params: BTreeMap::new(),
            steps: None,
        }
    }

    pub fn with_param(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    pub fn is_no_match(&self) -> bool {
        self.action == super::table::NO_MATCH_ACTION
    }

    /// The steps of a chain: `Some` only for two or more, since one step is
    /// the single answer the top level already carries.
    pub fn chain(&self) -> Option<&[IntentStep]> {
        self.steps.as_deref().filter(|steps| steps.len() >= 2)
    }

    /// The same answer as a chain of `steps`, for a scripted backend.
    pub fn with_steps(mut self, steps: Vec<IntentStep>) -> Self {
        self.steps = Some(steps);
        self
    }
}

/// Why a backend could not answer.
///
/// Split in two because the user-facing situations differ: nothing is
/// configured yet (a settings instruction), against a backend that is
/// configured and failed (an error). Both become
/// [`super::VoiceOutcome::ResolutionFailed`]; M6 decides whether the settings
/// case also offers a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntentError {
    /// No intent backend is configured, or the configured one is not installed.
    NotConfigured(String),
    /// The backend ran and did not produce a usable answer — a timeout, a
    /// non-zero exit, unparseable output.
    Backend(String),
}

impl IntentError {
    pub fn detail(&self) -> &str {
        match self {
            IntentError::NotConfigured(detail) | IntentError::Backend(detail) => detail,
        }
    }
}

impl fmt::Display for IntentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.detail())
    }
}

impl std::error::Error for IntentError {}

/// The future an [`IntentResolver`] returns.
///
/// Boxed rather than an `async fn` in the trait because the backend is chosen
/// from settings at runtime, so the trait has to be object-safe; an `async fn`
/// in a trait is not. Async rather than blocking because M5's backends spawn a
/// process and make an HTTPS request, and blocking either inside a Tauri
/// command is how an app stops repainting.
pub type ResolveFuture<'a> =
    Pin<Box<dyn Future<Output = Result<IntentAnswer, IntentError>> + Send + 'a>>;

/// The future [`IntentResolver::resolve_question`] returns (PRD #1631).
pub type QuestionFuture<'a> =
    Pin<Box<dyn Future<Output = Result<super::question::ModelAnswer, IntentError>> + Send + 'a>>;

/// The future [`IntentResolver::judge_meaning`] returns (PRD #1733).
pub type MeaningFuture<'a> =
    Pin<Box<dyn Future<Output = Result<MeaningVerdict, IntentError>> + Send + 'a>>;

/// A backend that turns an utterance into a structured answer.
pub trait IntentResolver: Send + Sync {
    fn resolve<'a>(&'a self, request: IntentRequest<'a>) -> ResolveFuture<'a>;

    /// PRD #1631: the second question the Commands backend answers — which of
    /// a pending agent question's options an utterance picks
    /// ([`super::question`]). A backend that cannot ask it answers
    /// [`IntentError::NotConfigured`], which the question path reports.
    fn resolve_question<'a>(
        &'a self,
        _request: super::question::QuestionRequest<'a>,
    ) -> QuestionFuture<'a> {
        Box::pin(async {
            Err(IntentError::NotConfigured(
                "this command backend cannot answer an agent's questions".into(),
            ))
        })
    }

    /// PRD #1733: one vote of the meaning check — which of the table's
    /// actions the transcript asks for ([`super::meaning`]). Its request
    /// holds the transcript, the app's own text about each action and the
    /// closed-enum screen kind and dialog state — never an observed name,
    /// screen contents or the pick and its params. The pipeline sends two of these beside the command
    /// call ([`super::meaning::Ballot`]).
    ///
    /// **The default refuses**: a backend that cannot ask the question answers
    /// [`IntentError::NotConfigured`], and the caller acts on nothing it did
    /// not get a `yes` for. So a backend added later without this method
    /// cannot be a way around the check — it is a backend on which every
    /// model pick is refused, which its first use makes obvious.
    fn judge_meaning<'a>(&'a self, _request: MeaningRequest<'a>) -> MeaningFuture<'a> {
        Box::pin(async {
            Err(IntentError::NotConfigured(
                "this command backend cannot check what was asked".into(),
            ))
        })
    }

    /// Which backend this is, for the surface to name.
    ///
    /// One of `anthropic`, `openai`, `stub`. It travels on every
    /// [`super::VoiceResult`]
    /// beside the latency, because the two are only useful together: *4.2 s* on
    /// its own is a complaint, and a name beside it is a reason to change
    /// something. It is a `&'static str` and not the settings enum so a backend
    /// a later milestone adds can name itself without the settings token and
    /// the surface's vocabulary having to move in lockstep.
    fn backend_name(&self) -> &'static str;
}

/// Build the backend the settings name.
///
/// The one place `IntentBackend` becomes an implementation, and the reason the
/// trait is object-safe: M1 built the `dyn` seam for exactly this, and the
/// choice is made at call time rather than at startup so a user who changes the
/// setting does not restart the app to use it.
///
/// Passing the store rather than a credential is what keeps the value
/// Rust-side: the resolver asks the keychain itself, at the moment it needs
/// one, and nothing hands a secret around in the hope that whoever holds it
/// will not serialize it.
///
/// The endpoint and the model travel with the settings rather than being
/// constants in [`super::remote`] — PRD #802's provider work, and the reason
/// every coordinate a user can choose is read here rather than compiled in.
///
/// **The settings token is a PROTOCOL, and this is where that becomes one.**
/// Both arms build the same resolver over the same transport; what differs is
/// the dialect it speaks. An exhaustive `match` is what makes a new
/// `IntentBackend` variant with no adapter a compile error instead of a
/// settings value the app cannot honour.
pub fn resolver_for(
    settings: &crate::settings::IntentSettings,
    secrets: std::sync::Arc<dyn crate::secrets::SecretStore>,
) -> Box<dyn IntentResolver> {
    use super::remote::Protocol;
    use crate::settings::IntentBackend;
    let protocol = match settings.backend {
        IntentBackend::Anthropic => Protocol::Anthropic,
        // The dialect's own parameter, decided here from the coordinates rather
        // than sent unconditionally — `IntentSettings::reasoning_effort` is the
        // gate and says why an `openai_compatible` endpoint that is not this
        // build's preset must not receive it.
        IntentBackend::OpenaiCompatible => Protocol::OpenAiCompatible {
            reasoning_effort: settings.reasoning_effort(),
        },
    };
    Box::new(super::remote::RemoteResolver::new(
        protocol,
        secrets,
        settings.endpoint.clone(),
        settings.model.clone(),
        settings.max_tokens,
    ))
}

/// A deterministic stand-in for a model.
///
/// It maps an utterance to a canned answer and falls back to "none of these",
/// which is what a real backend does when nothing fits. Tests own it: every
/// outcome below this seam is reachable by scripting one of these, so the
/// validation, the refusals and the rendered sentences are all asserted without
/// a model, a credential or a network hop.
#[derive(Debug, Clone, Default)]
pub struct StubResolver {
    answers: BTreeMap<String, IntentAnswer>,
    /// PRD #1631: scripted answers to the question call, keyed like `answers`.
    /// An utterance with none answers `not_answer`.
    question_answers: BTreeMap<String, super::question::ModelAnswer>,
    /// How many question calls were made — so a test can assert a local path
    /// spent none.
    question_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    failure: Option<IntentError>,
    /// PRD #1733: scripted meaning verdicts, keyed by utterance, action and —
    /// when only one reading is scripted — strictness. An unscripted action
    /// is answered `yes` under every strictness for the action this stub's
    /// `answers` picked for the utterance and `no` for every other: the stub
    /// models a classifier that agrees with the command model and with
    /// nothing else. Both votes of an utterance are answered alike.
    meaning: BTreeMap<(String, String, Option<Strictness>), bool>,
    /// PRD #1733: what an unscripted action is answered when set, in place
    /// of agreeing with the pick alone.
    meaning_default: Option<bool>,
    /// PRD #1733: each vote's `names_target` for an utterance, in the order
    /// the votes are asked — `Some(true)` a `yes`, `Some(false)` a `no` and
    /// `None` a reply without the field. An utterance with none scripted is
    /// answered without it, which names a target as far as the app reads it
    /// ([`MeaningVerdict::names_no_target`]).
    target_votes: BTreeMap<String, [Option<bool>; 2]>,
    /// How many votes each utterance has been asked, to pick its
    /// `target_votes` entry.
    target_asked: std::sync::Arc<std::sync::Mutex<BTreeMap<String, usize>>>,
    /// PRD #1733: a raw reply for an utterance, read by the production reader
    /// ([`MeaningVerdict::read`]) — so a test can drive a malformed one.
    meaning_replies: BTreeMap<String, serde_json::Value>,
    /// PRD #1733: a backend's whole reply for an utterance, as the bytes it
    /// sent, read by the remote resolver's own reader
    /// ([`super::meaning::parse_reply`]) — so a test can drive a reply that
    /// answers twice through the pipeline.
    meaning_wire_replies: BTreeMap<String, (super::meaning::Dialect, String)>,
    meaning_failure: Option<IntentError>,
    /// PRD #1733: the meaning call never answers, for the timeout's test.
    meaning_hangs: bool,
    /// PRD #1733: every meaning request this stub was handed — one per vote —
    /// as the wire bodies both dialects would send, which the boundary test
    /// reads.
    meaning_log: std::sync::Arc<std::sync::Mutex<Vec<RecordedMeaning>>>,
}

/// One meaning request a [`StubResolver`] was handed (PRD #1733): the
/// request body each dialect would have sent for it, serialized — the exact
/// bytes that would leave the machine.
#[derive(Debug, Clone)]
pub struct RecordedMeaning {
    pub bodies: Vec<String>,
}

impl StubResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `action` for `utterance`, matched after trimming and lowercasing.
    pub fn answering(mut self, utterance: &str, answer: IntentAnswer) -> Self {
        self.answers.insert(normalize(utterance), answer);
        self
    }

    /// PRD #1631: answer the question call with `answer` for `utterance`.
    pub fn answering_question(
        mut self,
        utterance: &str,
        answer: super::question::ModelAnswer,
    ) -> Self {
        self.question_answers.insert(normalize(utterance), answer);
        self
    }

    /// PRD #1631: how many question calls this stub has answered.
    pub fn question_calls(&self) -> usize {
        self.question_calls
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Fail every request, whatever was said.
    pub fn failing(error: IntentError) -> Self {
        Self {
            failure: Some(error),
            ..Self::default()
        }
    }

    /// PRD #1733: judge whether `utterance` asks for `action`, under every
    /// strictness.
    pub fn judging(mut self, utterance: &str, action: &str, asks: bool) -> Self {
        self.meaning
            .insert((normalize(utterance), action.to_string(), None), asks);
        self
    }

    /// PRD #1733: answer every action no script answers with `asks` —
    /// `true` models a sentence that asks for every row the pipeline may
    /// consult on the pick's behalf (its redirects and readings included).
    pub fn judging_everything(mut self, asks: bool) -> Self {
        self.meaning_default = Some(asks);
        self
    }

    /// PRD #1733: judge `utterance` for `action` under one strictness only.
    pub fn judging_as(
        mut self,
        utterance: &str,
        action: &str,
        strictness: Strictness,
        asks: bool,
    ) -> Self {
        self.meaning.insert(
            (normalize(utterance), action.to_string(), Some(strictness)),
            asks,
        );
        self
    }

    /// PRD #1733: answer `names_target` for `utterance` with `votes`, the
    /// first meaning call with the first and every later one with the
    /// second.
    pub fn naming_target(mut self, utterance: &str, votes: [Option<bool>; 2]) -> Self {
        self.target_votes.insert(normalize(utterance), votes);
        self
    }

    /// PRD #1733: answer each meaning call for `utterance` with `reply`, read
    /// as a backend's reply would be.
    pub fn meaning_reply(mut self, utterance: &str, reply: serde_json::Value) -> Self {
        self.meaning_replies.insert(normalize(utterance), reply);
        self
    }

    /// PRD #1733: answer each meaning call for `utterance` with `reply`, the
    /// bytes of a whole `dialect` reply, read as the remote resolver reads one.
    pub fn meaning_wire_reply(
        mut self,
        utterance: &str,
        dialect: super::meaning::Dialect,
        reply: &str,
    ) -> Self {
        self.meaning_wire_replies
            .insert(normalize(utterance), (dialect, reply.to_string()));
        self
    }

    /// PRD #1733: fail every meaning call with `error`.
    pub fn failing_meaning(mut self, error: IntentError) -> Self {
        self.meaning_failure = Some(error);
        self
    }

    /// PRD #1733: never answer a meaning call.
    pub fn hanging_meaning(mut self) -> Self {
        self.meaning_hangs = true;
        self
    }

    /// PRD #1733: the meaning requests made so far, one per vote.
    pub fn meaning_requests(&self) -> Vec<RecordedMeaning> {
        self.meaning_log
            .lock()
            .map(|log| log.clone())
            .unwrap_or_default()
    }
}

impl IntentResolver for StubResolver {
    fn resolve<'a>(&'a self, request: IntentRequest<'a>) -> ResolveFuture<'a> {
        let outcome = match &self.failure {
            Some(error) => Err(error.clone()),
            None => Ok(self
                .answers
                .get(&normalize(request.transcript.text()))
                .cloned()
                .unwrap_or_else(IntentAnswer::none)),
        };
        Box::pin(async move { outcome })
    }

    fn resolve_question<'a>(
        &'a self,
        request: super::question::QuestionRequest<'a>,
    ) -> QuestionFuture<'a> {
        self.question_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let outcome = match &self.failure {
            Some(error) => Err(error.clone()),
            None => Ok(self
                .question_answers
                .get(&normalize(request.transcript.text()))
                .cloned()
                .unwrap_or_else(super::question::ModelAnswer::not_answer)),
        };
        Box::pin(async move { outcome })
    }

    fn judge_meaning<'a>(&'a self, request: MeaningRequest<'a>) -> MeaningFuture<'a> {
        let ceiling = crate::model_service::TokenCeiling::default();
        let recorded = RecordedMeaning {
            bodies: vec![
                super::meaning::anthropic_body(&request, "stub", ceiling).to_string(),
                super::meaning::openai_body(&request, "stub", ceiling, Some("minimal")).to_string(),
            ],
        };
        if let Ok(mut log) = self.meaning_log.lock() {
            log.push(recorded);
        }
        if self.meaning_hangs {
            return Box::pin(std::future::pending());
        }
        let said = normalize(request.transcript().text());
        let outcome = if let Some(error) = &self.meaning_failure {
            Err(error.clone())
        } else if let Some(reply) = self.meaning_replies.get(&said) {
            MeaningVerdict::read(&request, reply)
        } else if let Some((dialect, reply)) = self.meaning_wire_replies.get(&said) {
            super::meaning::parse_reply(&request, *dialect, reply.as_bytes(), ceiling)
        } else {
            let picked = self.answers.get(&said).map(|answer| answer.action.as_str());
            let names_target = self.target_votes.get(&said).and_then(|votes| {
                let mut asked = self.target_asked.lock().expect("target votes");
                let vote = asked.entry(said.clone()).or_default();
                let names = votes[(*vote).min(1)];
                *vote += 1;
                names
            });
            let verdict = MeaningVerdict::yes_to(
                request
                    .action_ids()
                    .flat_map(|action| {
                        [Strictness::Asks, Strictness::Whole, Strictness::Write]
                            .map(|strictness| (action, strictness))
                    })
                    .filter(|(action, strictness)| {
                        self.meaning
                            .get(&(said.clone(), action.to_string(), Some(*strictness)))
                            .or_else(|| self.meaning.get(&(said.clone(), action.to_string(), None)))
                            .copied()
                            .or(self.meaning_default)
                            .unwrap_or(picked == Some(*action))
                    }),
            );
            Ok(if names_target == Some(false) {
                verdict.naming_no_target()
            } else {
                verdict
            })
        };
        Box::pin(async move { outcome })
    }

    fn backend_name(&self) -> &'static str {
        "stub"
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::schema::annotate;
    use crate::voice::table::{Screen, table};

    /// The command stage with one backend chosen and this build's presets for
    /// the coordinates — which is what the panel writes when a user picks one.
    fn stage(backend: crate::settings::IntentBackend) -> crate::settings::IntentSettings {
        // `for_backend` rather than the default with the backend overwritten:
        // the coordinates belong to the backend, so the latter would build an
        // Anthropic stage pointing at the OpenAI preset — a pairing the panel
        // cannot produce and the deserializer refuses to construct.
        crate::settings::IntentSettings::for_backend(backend)
    }

    fn request<'a>(
        transcript: &'a Transcript,
        commands: &'a [AnnotatedCommand],
    ) -> IntentRequest<'a> {
        IntentRequest {
            transcript,
            commands,
            agents: &[],
            decks: &[],
            directories: None,
            new_agent: None,
            dashboard: None,
        }
    }

    #[tokio::test]
    async fn voice_resolver_stub_answers_a_scripted_utterance() {
        let resolver = StubResolver::new().answering(
            "show me the tester",
            IntentAnswer::new("open_agent").with_param("agent", "tester"),
        );
        let commands = annotate(table(), Screen::Overview);
        let transcript = Transcript::new("Show me the tester");
        let answer = resolver
            .resolve(request(&transcript, &commands))
            .await
            .expect("answers");
        assert_eq!(answer.action, "open_agent");
        assert_eq!(answer.params.get("agent"), Some(&"tester".to_string()));
    }

    #[tokio::test]
    async fn voice_resolver_stub_falls_back_to_none_of_these() {
        let resolver = StubResolver::new();
        let commands = annotate(table(), Screen::Overview);
        let transcript = Transcript::new("what time is it");
        let answer = resolver
            .resolve(request(&transcript, &commands))
            .await
            .expect("answers");
        assert!(answer.is_no_match());
        assert_eq!(answer, IntentAnswer::none());
    }

    #[tokio::test]
    async fn voice_resolver_stub_can_fail() {
        let resolver = StubResolver::failing(IntentError::NotConfigured(
            "no backend is configured".into(),
        ));
        let commands = annotate(table(), Screen::Overview);
        let transcript = Transcript::new("show me the tester");
        let error = resolver
            .resolve(request(&transcript, &commands))
            .await
            .expect_err("fails");
        assert_eq!(error.detail(), "no backend is configured");
    }

    #[tokio::test]
    async fn voice_resolver_is_object_safe() {
        // The property M5 depends on: the backend is chosen from settings, so
        // it has to be storable behind a `dyn`.
        let resolver: Box<dyn IntentResolver> = Box::new(
            StubResolver::new().answering("go to the overview", IntentAnswer::new("open_overview")),
        );
        let commands = annotate(table(), Screen::Overview);
        let transcript = Transcript::new("go to the overview");
        let answer = resolver
            .resolve(request(&transcript, &commands))
            .await
            .expect("answers");
        assert_eq!(answer.action, "open_overview");
    }

    #[test]
    fn voice_resolver_selects_the_backend_the_settings_name() {
        use crate::secrets::MemorySecretStore;
        use crate::settings::IntentBackend;
        let store = || std::sync::Arc::new(MemorySecretStore::new()) as std::sync::Arc<_>;
        // Named by `backend_name`, which is what the surface renders — so this
        // asserts the thing a user would see rather than a type the compiler
        // already knows.
        assert_eq!(
            resolver_for(&stage(IntentBackend::Anthropic), store()).backend_name(),
            "anthropic"
        );
        assert_eq!(
            resolver_for(&stage(IntentBackend::OpenaiCompatible), store()).backend_name(),
            "openai"
        );
    }

    /// Scenario: the resolver built from this build's own preset asks for
    /// minimal reasoning; one built from any coordinate a user could edit asks
    /// for none.
    ///
    /// `reasoning_effort` is an **OpenAI-family** parameter, so a request
    /// carrying it unconditionally is a 400 waiting on somebody's gateway or
    /// local server — and on `api.openai.com` itself for a model that does not
    /// reason. This is the seam where that decision is made, so it is the seam
    /// where the scoping is pinned: the `Protocol` variant carries the value,
    /// and `IntentSettings::reasoning_effort` decides it against the endpoint
    /// and the model together.
    #[test]
    fn voice_resolver_sends_the_reasoning_parameter_only_on_this_builds_preset() {
        use crate::model_service::{ModelId, ServiceUrl};
        use crate::settings::{IntentBackend, IntentSettings, OPENAI_COMMAND_REASONING_EFFORT};

        let preset = IntentSettings::for_backend(IntentBackend::OpenaiCompatible);
        assert_eq!(
            preset.reasoning_effort(),
            Some(OPENAI_COMMAND_REASONING_EFFORT)
        );
        // And the shipping default IS that preset, so a fresh install gets it.
        assert_eq!(
            IntentSettings::default().reasoning_effort(),
            Some(OPENAI_COMMAND_REASONING_EFFORT)
        );

        // Every edit a user can make takes it off. A gateway in front of
        // OpenAI, a server on this machine, and the same endpoint with a
        // different model — the last is the one a per-endpoint rule would
        // have missed.
        for endpoint in [
            "https://gateway.example.com/v1/chat/completions",
            "http://127.0.0.1:8080/v1/chat/completions",
            // The preset host with a different path: still not the preset.
            "https://api.openai.com/v1/responses",
        ] {
            let edited = IntentSettings {
                endpoint: ServiceUrl::parse(endpoint).expect("valid"),
                ..preset.clone()
            };
            assert_eq!(edited.reasoning_effort(), None, "{endpoint}");
        }
        for model in ["gpt-4.1-mini", "llama3.1:8b"] {
            let edited = IntentSettings {
                model: ModelId::parse(model).expect("valid"),
                ..preset.clone()
            };
            assert_eq!(edited.reasoning_effort(), None, "{model}");
        }
        // Raising the ceiling is NOT an edit that takes it off: the parameter
        // is about what the endpoint accepts, and the ceiling is not.
        let raised = IntentSettings {
            max_tokens: crate::model_service::TokenCeiling::parse(8192).expect("in range"),
            ..preset.clone()
        };
        assert_eq!(
            raised.reasoning_effort(),
            Some(OPENAI_COMMAND_REASONING_EFFORT)
        );

        // The other dialect has no such parameter and no way to hold one —
        // `Protocol::Anthropic` is a unit variant — so this is belt and braces
        // for a caller that asks anyway.
        assert_eq!(
            IntentSettings::for_backend(IntentBackend::Anthropic).reasoning_effort(),
            None
        );
    }

    #[test]
    fn voice_resolver_selection_is_total_over_the_settings_enum() {
        // A variant added to `IntentBackend` without an adapter would be a
        // settings value the app cannot honour, which `VoiceSettings`' own docs
        // call a lie in a file the user can read. The `match` in `resolver_for`
        // is exhaustive, so the compiler catches it — this asserts the set is
        // the one that was mapped, which the compiler cannot.
        use crate::settings::IntentBackend;
        let names: Vec<&str> = [IntentBackend::Anthropic, IntentBackend::OpenaiCompatible]
            .into_iter()
            .map(|backend| {
                resolver_for(
                    &stage(backend),
                    std::sync::Arc::new(crate::secrets::MemorySecretStore::new()),
                )
                .backend_name()
            })
            .collect();
        assert_eq!(names, vec!["anthropic", "openai"]);
        // Every token the settings can hold has an adapter above. The token set
        // is pinned on the settings side by
        // `the_voice_tokens_match_the_frontends_copy`; this side pins that the
        // mapping covers it — and that the two do NOT collapse to one name,
        // which is what a `Protocol` wired to the wrong arm would look like.
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn voice_resolver_answer_round_trips_through_json() {
        // The wire shape a backend's reply is parsed into.
        let answer: IntentAnswer =
            serde_json::from_str(r#"{"action":"open_agent","params":{"agent":"tester"}}"#)
                .expect("parses");
        assert_eq!(answer.action, "open_agent");
        assert_eq!(answer.params.get("agent"), Some(&"tester".to_string()));
        let back = serde_json::to_value(&answer).expect("serializes");
        assert_eq!(back["action"], "open_agent");
    }

    #[test]
    fn voice_resolver_answer_reads_a_null_param_as_absent() {
        // How a strict schema that lists every param spells one the user did
        // not refer to. See `IntentAnswer`'s own docs.
        let answer: IntentAnswer =
            serde_json::from_str(r#"{"action":"open_overview","params":{"agent":null}}"#)
                .expect("parses");
        assert_eq!(answer.action, "open_overview");
        assert!(answer.params.is_empty(), "{:?}", answer.params);

        // A mixed object keeps what is there and drops only the nulls.
        let answer: IntentAnswer = serde_json::from_str(
            r#"{"action":"open_agent","params":{"agent":"tester","other":null}}"#,
        )
        .expect("parses");
        assert_eq!(answer.params.get("agent"), Some(&"tester".to_string()));
        assert_eq!(answer.params.len(), 1);

        // A non-string, non-null value is still a malformed answer.
        assert!(
            serde_json::from_str::<IntentAnswer>(r#"{"action":"open_agent","params":{"agent":7}}"#)
                .is_err()
        );
    }

    /// Scenario: a params object writes one name twice — two values, or a
    /// value and a `null` in either order, or two `null`s. Each is malformed,
    /// as a list naming one param twice is, rather than read as whichever
    /// came last.
    #[test]
    fn voice_resolver_answer_refuses_an_object_naming_a_param_twice() {
        for twice in [
            r#"{"agent":"tester","agent":"coder"}"#,
            r#"{"agent":"tester","agent":null}"#,
            r#"{"agent":null,"agent":"coder"}"#,
            r#"{"agent":null,"agent":null}"#,
        ] {
            let reply = format!(r#"{{"action":"open_agent","params":{twice}}}"#);
            assert!(
                serde_json::from_str::<IntentAnswer>(&reply).is_err(),
                "{reply}"
            );
        }
    }

    /// Scenario: params answered as a list of named values — the shape
    /// `openai`'s schema asks for — read into the same map as an object, an
    /// empty list is no params, and a list that names one param twice, or an
    /// entry with anything but a name and a string value, is malformed.
    #[test]
    fn voice_resolver_answer_reads_listed_params_each_name_once() {
        let answer: IntentAnswer = serde_json::from_str(
            r#"{"action":"filter_dashboard","params":[{"name":"kind","value":"orchestration"},{"name":"status","value":"working"}]}"#,
        )
        .expect("parses");
        assert_eq!(
            answer.params.get("kind"),
            Some(&"orchestration".to_string())
        );
        assert_eq!(answer.params.get("status"), Some(&"working".to_string()));
        assert_eq!(answer.params.len(), 2);

        let answer: IntentAnswer =
            serde_json::from_str(r#"{"action":"open_settings","params":[]}"#).expect("parses");
        assert!(answer.params.is_empty());

        for malformed in [
            r#"{"action":"open_agent","params":[{"name":"agent","value":"tester"},{"name":"agent","value":"coder"}]}"#,
            r#"{"action":"open_agent","params":[{"name":"agent","value":7}]}"#,
            r#"{"action":"open_agent","params":[{"name":"agent","value":"tester","also":"x"}]}"#,
            r#"{"action":"open_agent","params":[{"name":"agent"}]}"#,
        ] {
            assert!(
                serde_json::from_str::<IntentAnswer>(malformed).is_err(),
                "{malformed}"
            );
        }
    }

    #[test]
    fn voice_resolver_answer_tolerates_absent_params() {
        let answer: IntentAnswer = serde_json::from_str(r#"{"action":"none"}"#).expect("parses");
        assert!(answer.is_no_match());
        assert!(answer.params.is_empty());
    }
}
