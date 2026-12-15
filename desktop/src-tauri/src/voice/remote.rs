//! The HTTP intent backend: one request, a constrained enum, two protocols.
//!
//! # One transport, two dialects
//!
//! PRD #802's provider work left Commands with a single transport and a real
//! choice on top of it. This file owns the transport — the client, the
//! credential, the body cap, the error classification — and the **Anthropic
//! Messages** dialect, whose tool-use envelope the measurements below were made
//! against. [`super::openai`] owns the **OpenAI-compatible chat-completions**
//! dialect. [`Protocol`] is what selects one, and
//! [`crate::settings::IntentBackend`] is where the user does.
//!
//! **Named `remote` for the transport it was born with, and the name is now
//! narrower than the type.** The endpoint is a [`ServiceUrl`], which may be on
//! this machine — and when it is, no credential is read or sent at all (see
//! [`RemoteResolver::run`]). Pointing it at a local server is therefore the same
//! code path as pointing it at a provider; PRD #802 ships no preset for that and
//! recommends it nowhere, because local intent was measured twice and was not
//! good enough.
//!
//! This was the answer to PRD #802's own risk entry — *the default intent
//! backend is slow enough to feel broken*. Measured against the same command
//! table on 2026-09-18, this backend answers in a **median of 0.91 s** where
//! the agent-CLI backend it has since replaced took **3.1–4.7 s**. That
//! backend is gone (PRD #802's provider work; [`crate::settings::IntentBackend`]
//! has the decision), so this is not the fast one of two any more — it is the
//! only one, and the numbers below are kept because they are what the choice of
//! request shape was made against.
//!
//! # PRD #802 Open Question 4, answered: tool-use with a constrained enum
//!
//! The question was whether to use the tool-use API, which gives a genuinely
//! constrained enum, or a plain constrained-JSON prompt, which is less code —
//! and the PRD said to decide against a measured latency and prefer the
//! constrained shape if the latency is comparable. It is comparable, so the
//! constrained shape wins. Four runs of each of four utterances against
//! `claude-haiku-4-5`, wall clock on this box:
//!
//! | shape | min | median | max | correct |
//! | --- | --- | --- | --- | --- |
//! | tool-use, `strict: true` | 0.81 s | **0.91 s** | 1.39 s | 8/8 |
//! | tool-use, no `strict` | 0.66 s | 0.76 s | 0.93 s | 8/8 |
//! | plain constrained JSON | 0.63 s | 0.75 s | 1.37 s | 8/8 |
//!
//! The constrained shape costs **~0.16 s** against the unconstrained one, on a
//! path whose alternative backend costs 3.1–4.7 s. It buys a guarantee the
//! prompt cannot give: under `strict: true` the API validates the arguments
//! against the schema, so an action outside the enum is not representable
//! rather than merely unlikely. That is the distinction PRD #802 draws between
//! this and grammar-constrained decoding, and this is the closest a hosted API
//! gets to it.
//!
//! **The one cost measured and not assumed: a NEW schema pays a one-time
//! compilation.** A novel strict schema took 1.81 s then 1.12 s; the same
//! schema afterwards took 0.91 s and 0.85 s, and a novel *non-strict* schema
//! took 0.84 s — so the ~0.9 s is the strict compile and not a cold connection.
//! It is cached for 24 hours. The user-visible shape of that is one slower
//! utterance after `commands.toml` changes or after a day of not using voice,
//! which M6 renders honestly like any other latency.
//!
//! # The model: `claude-haiku-4-5`
//!
//! The cheapest current tier at **$1.00 / $5.00 per 1M tokens**, and the right
//! one rather than merely the cheap one: this is a short, closed-set,
//! latency-sensitive classification with no reasoning to do, which is exactly
//! the workload that tier is for — and it answered all eight measured cases
//! correctly, including the `none` escape for *"what time is it"*. At the ~1280
//! input / ~40 output tokens one request measured, an utterance costs about
//! **$0.0015**, against the deleted agent-CLI backend's $0.0036–$0.0126 (whose
//! price was that CLI's own session context, not the task).
//!
//! No `thinking` parameter is sent: on this model thinking is off unless asked
//! for, and a routing decision this small does not want it.
//!
//! **It was a constant and is now the PRESET of a settings field**, which is
//! the change PRD #802's provider work made. The old reasoning — that having
//! answered Open Question 4, a field would offer a choice whose only correct
//! value this file knew — was true of the measurement and false of the product:
//! a user cannot know which key to paste when the endpoint is a secret of the
//! build's, and cannot use a provider this build did not pick.
//!
//! # Why the request is made here and not in the webview
//!
//! `tauri.conf.json`'s CSP declares `connect-src ipc: http://ipc.localhost` and
//! nothing else, so the frontend cannot reach a network origin and read the
//! reply. PRD #802 records this as simplifying rather than awkward: every
//! network hop is Rust-side, which is also where the credential already is.
//!
//! # The credential never crosses into the webview
//!
//! It is read from [`SecretStore`] **at call time**, in this process, and goes
//! straight into a request header. There is deliberately no IPC command that
//! reads a secret back — `desktop_secret_status`, `…_store` and `…_forget`
//! exist and `load` does not — because a credential arriving in the webview is
//! one `JSON.stringify` from the `localStorage` half of PRD #803's rule. Read
//! at call time rather than cached at construction so a key stored in settings
//! works on the next utterance instead of after a restart.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::model_service::{ModelId, ServiceUrl, TokenCeiling};
use crate::secrets::{Secret, SecretId, SecretStore, load_off_runtime};

use super::prompt::{action_enum, commands_state, data_turn, param_names};
use super::resolver::{IntentAnswer, IntentError, IntentRequest, IntentResolver, ResolveFuture};
use super::schema::{AnnotatedCommand, CHAIN_INSTRUCTIONS, TOOL_INSTRUCTIONS, TOOL_NAME};

/// The API version header this request shape was measured against.
const API_VERSION: &str = "2023-06-01";

/// How long the request gets before the attempt is abandoned.
///
/// Measured at 0.63–1.81 s including the one-time strict-schema compile, so
/// this is roughly eight times the slowest. A backstop against a hung
/// connection, not a latency budget — a slow answer is better than a failure
/// sentence for a user who has already waited.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);

/// Which wire dialect one request speaks.
///
/// A **protocol**, not a transport and not a vendor: both go over the same
/// client to whatever [`ServiceUrl`] the user named, so this says how the
/// request is shaped and how the reply is read, and nothing about where either
/// travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// Anthropic Messages: one forced tool call, `strict: true`, the answer in
    /// a `tool_use` block. This file's own request and response functions.
    Anthropic,
    /// OpenAI chat-completions: a nested `json_schema` response format,
    /// `strict: true`, the answer as `choices[0].message.content`.
    /// [`super::openai`] has it, and the shorthand it must not send.
    ///
    /// **`reasoning_effort` rides on the variant rather than on the resolver**,
    /// which is what makes it structurally unable to reach the other dialect:
    /// Anthropic Messages has no such field and this enum gives it nowhere to
    /// put one. The value is `None` for every configuration that is not this
    /// build's measured OpenAI preset — see
    /// [`crate::settings::IntentSettings::reasoning_effort`], which is the gate,
    /// and [`crate::settings::OPENAI_COMMAND_REASONING_EFFORT`] for why an
    /// unconditional field would be a 400 on somebody's server.
    OpenAiCompatible {
        reasoning_effort: Option<&'static str>,
    },
}

impl Protocol {
    /// What the surface renders beside the latency.
    ///
    /// The **protocol**, which is what a user can act on — *remote, 0.9 s*
    /// answers a question nobody asked once every backend is remote. It names
    /// the dialect and never the parameters, so a user who edits the model does
    /// not see the label change under them.
    fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAiCompatible { .. } => "openai",
        }
    }
}

/// Resolve intent by asking a model over HTTP.
pub struct RemoteResolver {
    protocol: Protocol,
    secrets: Arc<dyn SecretStore>,
    /// `None` when no client could be built, which this backend reports as a
    /// failure rather than papering over — see [`super::http::client`].
    client: Option<reqwest::Client>,
    endpoint: ServiceUrl,
    model: ModelId,
    max_tokens: TokenCeiling,
}

impl RemoteResolver {
    /// Every coordinate is an argument rather than a constant, which is the
    /// change PRD #802's provider work made here: the model used to be a
    /// `const` with a doc comment explaining that a settings field would offer
    /// a choice whose only correct value this file knew, and the protocol was
    /// not a coordinate at all. That was true of the measurement and false of
    /// the product — a user cannot know which key to paste when the endpoint is
    /// a secret of the build's, and cannot use a provider this build did not
    /// pick.
    ///
    /// `max_tokens` is the fourth, and it arrived last for the same reason and
    /// with a sharper edge: a hardwired 256 was sized from one model's answers
    /// and silently truncates every model that reasons. See
    /// [`crate::settings::IntentSettings::max_tokens`].
    pub fn new(
        protocol: Protocol,
        secrets: Arc<dyn SecretStore>,
        endpoint: ServiceUrl,
        model: ModelId,
        max_tokens: TokenCeiling,
    ) -> Self {
        Self {
            protocol,
            secrets,
            // Built once and reused, which is how `reqwest` is meant to be
            // used: the connection pool and the TLS session cache live on the
            // client, and rebuilding one per utterance would pay a fresh
            // handshake on the path this backend exists to make fast.
            //
            // The TIMEOUT is still set per REQUEST rather than on the builder,
            // and that reasoning is unchanged: `ClientBuilder::build` is
            // fallible, and `.timeout(..).build().unwrap_or_default()` silently
            // yields a client with no timeout on the failure path — precisely
            // the bound this backend must not lose, so it goes somewhere that
            // cannot fail to be applied.
            //
            // What the builder now carries is the REDIRECT policy, which has no
            // per-request spelling. PRD #802's audit found `x-api-key` — a
            // custom header, so not one reqwest strips — being forwarded across
            // an origin change. `super::http::client` refuses to follow one at
            // all, and hands back `None` rather than a permissive fallback if
            // it cannot be built; `run` turns that into a sentence.
            client: super::http::client(),
            endpoint,
            model,
            max_tokens,
        }
    }

    async fn run(&self, request: IntentRequest<'_>) -> Result<IntentAnswer, IntentError> {
        let body = match self.protocol {
            Protocol::Anthropic => request_body(&request, self.model.as_str(), self.max_tokens),
            Protocol::OpenAiCompatible { reasoning_effort } => super::openai::request_body(
                &request,
                self.model.as_str(),
                self.max_tokens,
                reasoning_effort,
            ),
        };
        // Read from the bytes rather than from `post`'s JSON, for the meaning
        // check's reason ([`answer_from_reply`]).
        let (status, reply) = self.post_for_bytes(body).await?;
        answer_from_reply(self.protocol, status, &reply, self.max_tokens)
    }

    /// PRD #1631: the question call — the same transport, credential and
    /// failure wording as [`Self::run`], with [`super::question`]'s body and
    /// reply reader for the protocol.
    async fn run_question(
        &self,
        request: super::question::QuestionRequest<'_>,
    ) -> Result<super::question::ModelAnswer, IntentError> {
        let body = match self.protocol {
            Protocol::Anthropic => {
                super::question::anthropic_body(&request, self.model.as_str(), self.max_tokens)
            }
            Protocol::OpenAiCompatible { reasoning_effort } => super::question::openai_body(
                &request,
                self.model.as_str(),
                self.max_tokens,
                reasoning_effort,
            ),
        };
        let payload = self.post(body).await?;
        match self.protocol {
            Protocol::Anthropic => super::question::parse_anthropic(&payload, self.max_tokens),
            Protocol::OpenAiCompatible { .. } => {
                super::question::parse_openai(&payload, self.max_tokens)
            }
        }
    }

    /// PRD #1733: one vote of the meaning check — the same transport,
    /// credential and failure wording again, with [`super::meaning`]'s body
    /// and reader. Its body is built from the
    /// [`super::meaning::MeaningRequest`] alone, which holds the transcript,
    /// the app's own action text and the closed-enum screen kind and dialog
    /// state — never an observed name, screen contents or the pick.
    async fn run_meaning(
        &self,
        request: super::meaning::MeaningRequest<'_>,
    ) -> Result<super::meaning::MeaningVerdict, IntentError> {
        let body = match self.protocol {
            Protocol::Anthropic => {
                super::meaning::anthropic_body(&request, self.model.as_str(), self.max_tokens)
            }
            Protocol::OpenAiCompatible { reasoning_effort } => super::meaning::openai_body(
                &request,
                self.model.as_str(),
                self.max_tokens,
                reasoning_effort,
            ),
        };
        // Read from the bytes rather than from `post`'s JSON: `serde_json`
        // keeps one occurrence of a repeated key, so an Anthropic tool call
        // whose input wrote `yes` twice would be read as whichever came last
        // ([`super::meaning::parse_reply`]).
        let (status, reply) = self.post_for_bytes(body).await?;
        if !status.is_success() {
            return Err(reply_error(status, &reply));
        }
        let dialect = match self.protocol {
            Protocol::Anthropic => super::meaning::Dialect::Anthropic,
            Protocol::OpenAiCompatible { .. } => super::meaning::Dialect::OpenAiCompatible,
        };
        super::meaning::parse_reply(&request, dialect, &reply, self.max_tokens)
    }

    /// One request body to the endpoint, and its successful reply's JSON — the
    /// transport every call shares.
    async fn post(&self, body: Value) -> Result<Value, IntentError> {
        let (status, reply) = self.post_for_bytes(body).await?;
        read_reply(status, &reply)
    }

    /// [`Self::post`] stopped before the reply is parsed: its status and its
    /// bytes, bounded.
    async fn post_for_bytes(
        &self,
        body: Value,
    ) -> Result<(reqwest::StatusCode, Vec<u8>), IntentError> {
        // No key for a loopback endpoint; see `endpoint_credential`.
        let secret = endpoint_credential(&self.endpoint, &self.secrets)
            .await
            .map_err(IntentError::NotConfigured)?;

        let Some(client) = self.client.as_ref() else {
            // Fail closed: the one thing this must never do is fall back to a
            // client that follows redirects with the key attached.
            return Err(IntentError::Backend(
                "the command backend could not start a secure connection".into(),
            ));
        };

        let mut post = client
            .post(self.endpoint.as_str())
            .timeout(REMOTE_TIMEOUT)
            .header("content-type", "application/json");
        // The credential's header is the protocol's, and an absent one is a
        // loopback endpoint: no header of either shape goes out.
        post = authorise(post, self.protocol, secret.as_ref());
        let response = post
            .json(&body)
            .send()
            .await
            .map_err(|error| IntentError::Backend(transport_detail(&error)))?;

        let status = response.status();
        // Bounded BEFORE the bytes become text or JSON. `Response::json` used
        // to collect the whole body first, so a body streamed fast enough could
        // exhaust this process inside the timeout — PRD #802's audit. The bound
        // applies to the non-success path too, because the error detail
        // ([`read_reply`]) is quoted out of that same body.
        let body = match super::http::capped_body(response, super::http::MAX_BODY_BYTES).await {
            Ok(body) => body,
            Err(super::http::BodyError::TooLarge) => {
                return Err(IntentError::Backend(format!(
                    "the command backend answered {status} with more than {} bytes",
                    super::http::MAX_BODY_BYTES
                )));
            }
            Err(super::http::BodyError::Transport) => {
                return Err(IntentError::Backend(
                    "the request to the command backend failed".into(),
                ));
            }
        };
        Ok((status, body))
    }
}

/// A reply's JSON, or the error its status and body say.
fn read_reply(status: reqwest::StatusCode, body: &[u8]) -> Result<Value, IntentError> {
    if !status.is_success() {
        return Err(reply_error(status, body));
    }
    serde_json::from_slice(body).map_err(|_| unreadably(status))
}

/// The error an unsuccessful reply says, quoted out of its body when that is
/// readable.
fn reply_error(status: reqwest::StatusCode, body: &[u8]) -> IntentError {
    match serde_json::from_slice::<Value>(body) {
        Ok(payload) => IntentError::Backend(api_error_detail(status, &payload)),
        Err(_) => unreadably(status),
    }
}

fn unreadably(status: reqwest::StatusCode) -> IntentError {
    IntentError::Backend(format!("the command backend answered {status} unreadably"))
}

/// The credential for one request to `endpoint`, read at call time — or
/// `None` for a loopback endpoint, which is sent no key at all.
///
/// Shared by every keyed request on the configured Commands connection: the
/// intent request above, and PRD #1497's turn summaries
/// ([`super::summary`]) and provider speech ([`super::speech`]), which ride
/// the same connection and so the same key. One copy, so the loopback rule
/// and the keychain-failure wording cannot drift between them.
///
/// **A loopback endpoint takes no credential, and the keychain is not
/// consulted at all.** The same rule Speech has, reached by a different
/// route: there the keyless choice is a backend token and the deserializer
/// refuses to pair it with an off-machine endpoint, because the hazard is an
/// upload with no key on it. Here the choice is a PROTOCOL choice, so the
/// endpoint is what decides — a server on this machine is one the user
/// started, it has no notion of a key, and handing it theirs is a thing to
/// not do rather than a thing to make work. "No key was asked for" rather
/// than "no key was found", which is the distinction
/// `HttpTranscriber::keyless` spells out at length.
///
/// The `Err` is a complete sentence for the user.
pub(super) async fn endpoint_credential(
    endpoint: &ServiceUrl,
    secrets: &Arc<dyn SecretStore>,
) -> Result<Option<Secret>, String> {
    if endpoint.is_loopback() {
        return Ok(None);
    }
    // Read at call time, Rust-side, and dropped with the caller's scope — and
    // on a blocking thread, because a keychain read is entitled to prompt and
    // this is an async fn on a shared runtime.
    match load_off_runtime(Arc::clone(secrets), SecretId::VoiceIntent).await {
        Ok(Some(secret)) => Ok(Some(secret)),
        Ok(None) => Err(format!(
            "no key is stored for {} — add one in Settings → Voice",
            endpoint.host()
        )),
        // The keychain itself failed. `SecretError::public` is already a
        // complete sentence naming what did not happen, which is the whole
        // point of PRD #802 M4's refusal to report a failed read as "nothing
        // stored".
        Err(error) => Err(error.public()),
    }
}

/// Attach `secret` to `post` in `protocol`'s header, or nothing when there is
/// no secret (a loopback endpoint, see [`endpoint_credential`]).
pub(super) fn authorise(
    post: reqwest::RequestBuilder,
    protocol: Protocol,
    secret: Option<&Secret>,
) -> reqwest::RequestBuilder {
    let Some(secret) = secret else {
        return post;
    };
    match protocol {
        Protocol::Anthropic => post
            .header("anthropic-version", API_VERSION)
            .header("x-api-key", secret.expose()),
        Protocol::OpenAiCompatible { .. } => {
            post.header("authorization", format!("Bearer {}", secret.expose()))
        }
    }
}

impl IntentResolver for RemoteResolver {
    fn resolve<'a>(&'a self, request: IntentRequest<'a>) -> ResolveFuture<'a> {
        Box::pin(self.run(request))
    }

    fn resolve_question<'a>(
        &'a self,
        request: super::question::QuestionRequest<'a>,
    ) -> super::resolver::QuestionFuture<'a> {
        Box::pin(self.run_question(request))
    }

    fn judge_meaning<'a>(
        &'a self,
        request: super::meaning::MeaningRequest<'a>,
    ) -> super::resolver::MeaningFuture<'a> {
        Box::pin(self.run_meaning(request))
    }

    fn backend_name(&self) -> &'static str {
        self.protocol.name()
    }
}

/// The tool definition: one tool, `action` as an enum, `strict: true`.
///
/// **The params object enumerates its properties rather than being an open map
/// of strings**, and that is what `strict: true` costs. A strict schema may not
/// carry `additionalProperties` set to anything but `false`, so
/// `{"type":"object","additionalProperties":{"type":"string"}}` — which is what
/// [`super::schema::tool_schema`] uses for the app's own shape — is not
/// expressible here. The table is what makes the constrained shape reachable at
/// all: it declares every param name statically, so
/// [`super::prompt::param_names`] can enumerate them, and a row that adds a
/// param adds a property without anyone editing **the code in** this file. That
/// is the no-implementation promise holding on a path that could easily have
/// broken it — and the emphasis is M8's, which measured the difference: adding
/// `open_settings` DID edit this file, in one `mod tests` assertion pinning the
/// request body by value. The generator did not move; the pinning test did,
/// which is what a pinning test is for.
///
/// Every property is optional — only `action` is `required` — because a
/// paramless command supplies none, and the model must be able to answer
/// `none` with an empty object. A missing param is
/// [`super::VoiceOutcome::ParamMissing`], which is a sentence the app renders,
/// not a schema violation.
pub fn tool_definition(commands: &[AnnotatedCommand]) -> Value {
    let properties: serde_json::Map<String, Value> = param_names(commands)
        .into_iter()
        .map(|name| (name, json!({ "type": "string" })))
        .collect();
    json!({
        "name": TOOL_NAME,
        "description": TOOL_INSTRUCTIONS,
        "strict": true,
        "input_schema": {
            "type": "object",
            "properties": {
                // PRD #1184: the chain shape, as M1 measured it on this
                // protocol — see [`CHAIN_INSTRUCTIONS`].
                "steps": {
                    "type": ["array", "null"],
                    "description": CHAIN_INSTRUCTIONS,
                    "items": {
                        "type": "object",
                        "properties": {
                            "action": { "type": "string", "enum": action_enum(commands) },
                            "params": {
                                "type": "object",
                                "properties": properties.clone(),
                                "additionalProperties": false,
                            },
                            "said": { "type": "string" },
                        },
                        "required": ["action", "said"],
                        "additionalProperties": false,
                    },
                },
                "action": {
                    "type": "string",
                    "description": "The id of the action to run, or `none` when nothing listed matches.",
                    "enum": action_enum(commands),
                },
                "params": {
                    "type": "object",
                    "description": "The params the chosen action declares, as the user referred to them \
    — or the agent's `label`, for a reference the user made by state. The app resolves each one \
    against live state.",
                    "properties": properties,
                    "additionalProperties": false,
                },
            },
            "required": ["action"],
            "additionalProperties": false,
        },
    })
}

/// The whole request body.
///
/// `tool_choice` names the tool rather than being `auto`: there is exactly one
/// tool and exactly one thing to do with this turn, and a model that answered
/// in prose would be an unreadable answer. (Forced tool choice is rejected by
/// some newer models and accepted by this one; the model is a SETTING since
/// PRD #802's provider work, so that is a fact about the preset rather than
/// about every value the field can hold — a user who points this at a model
/// that refuses a forced tool choice gets an unreadable-answer error, which is
/// the honest failure for a coordinate they chose.)
///
/// The command table goes in `system`, beside the tool that carries the
/// instructions; the one user turn holds the labels the app observed as a text
/// block of their own marked untrusted ([`super::prompt::data_turn`], absent
/// when there are none) and then the utterance, last. Split by TRUST (audit
/// finding A2): every repo-, config- and remote-sourced name is out of the
/// system role. It is one turn with two blocks rather than two user turns
/// because the Messages API folds consecutive same-role turns into one anyway,
/// and saying so in the body is plainer than relying on it.
pub fn request_body(request: &IntentRequest<'_>, model: &str, max_tokens: TokenCeiling) -> Value {
    let mut content = Vec::new();
    if let Some(data) = data_turn(request) {
        content.push(json!({ "type": "text", "text": data }));
    }
    content.push(json!({ "type": "text", "text": request.transcript.text() }));
    json!({
        "model": model,
        "max_tokens": max_tokens.get(),
        "system": format!(
            "You route ONE spoken utterance to ONE action in a desktop app.\n\nCommands:\n{}",
            commands_state(request)
        ),
        "tools": [tool_definition(request.commands)],
        "tool_choice": { "type": "tool", "name": TOOL_NAME },
        "messages": [{ "role": "user", "content": content }],
    })
}

/// What a reply cut off at the answer ceiling becomes, on either dialect.
///
/// **It names the number and the row that changes it**, which the sentence it
/// replaced could not: *"the command backend's answer was cut off before it
/// finished"* was a fact about the request with no action attached, because the
/// ceiling was a `const`. It is a settings field now
/// ([`crate::settings::IntentSettings::max_tokens`]), so the remedy is a row the
/// user can open — and naming the current value is what tells them whether
/// raising it is plausible or whether the model is looping.
///
/// One function for both protocols because it is one setting: the wire spells
/// it `max_tokens` here and `max_completion_tokens` in [`super::openai`], and a
/// user has no reason to meet two different sentences about the same field.
pub fn truncated_at(max_tokens: TokenCeiling) -> IntentError {
    IntentError::Backend(format!(
        "the command backend's answer was cut off at its {max_tokens}-token ceiling — \
         raise Max tokens under Settings → Voice"
    ))
}

/// The answer, out of the one `tool_use` block.
///
/// Three replies that are not an answer are told apart, because the remedies
/// differ. A `refusal` stop reason is reported as its own failure rather than
/// falling through to "no tool call": the two have different remedies, and a
/// user whose utterance was declined should not be told the backend is broken.
///
/// **`max_tokens` is the third, and it was previously not told apart at all.**
/// A tool call cut off at the ceiling arrives as a `tool_use` block with a
/// truncated `input`, so it fell through to *"picked an action this build could
/// not read"* — which names the wrong culprit and offers no remedy. This
/// dialect does not count reasoning against the ceiling on the preset model, so
/// it is reachable by pointing the endpoint at a thinking model or by lowering
/// the field; both are things the user chose, which is exactly when a sentence
/// has to say what they chose.
pub fn parse_response(
    payload: &Value,
    max_tokens: TokenCeiling,
) -> Result<IntentAnswer, IntentError> {
    if payload["stop_reason"] == "refusal" {
        return Err(IntentError::Backend(
            "the command backend declined to answer that".into(),
        ));
    }
    if payload["stop_reason"] == "max_tokens" {
        return Err(truncated_at(max_tokens));
    }
    let block = payload["content"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|block| block["type"] == "tool_use" && block["name"] == TOOL_NAME)
        .ok_or_else(|| {
            IntentError::Backend("the command backend answered without picking an action".into())
        })?;
    serde_json::from_value::<IntentAnswer>(block["input"].clone()).map_err(|_| {
        IntentError::Backend(
            "the command backend picked an action this build could not read".into(),
        )
    })
}

/// The answer out of a command reply's bytes, as they arrived: refused when
/// any object in them writes a key twice
/// ([`super::meaning::keys_written_once`]), then read in `protocol`. What
/// [`RemoteResolver`] reads every command reply with.
///
/// `serde_json` keeps one occurrence of a repeated key, so an Anthropic tool
/// call whose input named a param twice — `{"agent": "tester", "agent":
/// "coder"}` — would reach [`IntentAnswer`] already reduced to whichever came
/// last, and its own refusal of a repeated param could not see it. The
/// OpenAI-compatible answer is JSON inside a string, which [`IntentAnswer`]
/// reads from its text, repeats included.
fn answer_from_reply(
    protocol: Protocol,
    status: reqwest::StatusCode,
    reply: &[u8],
    max_tokens: TokenCeiling,
) -> Result<IntentAnswer, IntentError> {
    if status.is_success() && !super::meaning::keys_written_once(reply) {
        return Err(IntentError::Backend(
            "the command backend picked an action this build could not read".into(),
        ));
    }
    let payload = read_reply(status, reply)?;
    match protocol {
        Protocol::Anthropic => parse_response(&payload, max_tokens),
        Protocol::OpenAiCompatible { .. } => super::openai::parse_response(&payload, max_tokens),
    }
}

/// What a non-2xx reply becomes.
///
/// The API's own `error.message` is quoted because it is the difference between
/// "your key is wrong" and "you are rate limited", which the user must be able
/// to act on. It goes through the same scrubbing as every other backend detail
/// at the render seam ([`super::outcome`]); the status is always included so a
/// reply with no readable body still says something.
fn api_error_detail(status: reqwest::StatusCode, payload: &Value) -> String {
    match payload["error"]["message"].as_str() {
        Some(message) if !message.trim().is_empty() => {
            format!("the command backend refused ({status}): {}", message.trim())
        }
        _ => format!("the command backend refused ({status})"),
    }
}

/// What a transport failure becomes.
///
/// Classified rather than stringified, because `reqwest`'s own `Display`
/// carries the URL and a chain of source errors — which is debugging output, not
/// a sentence for someone who just pressed a button.
fn transport_detail(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        format!(
            "the command backend did not answer within {}s",
            REMOTE_TIMEOUT.as_secs()
        )
    } else if error.is_connect() {
        "the command backend could not be reached".to_string()
    } else {
        "the request to the command backend failed".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_service::{DEFAULT_TOKEN_CEILING, MAX_TOKEN_CEILING, MIN_TOKEN_CEILING};
    use crate::secrets::{MemorySecretStore, Secret, SecretErrorKind, ThreadRecordingStore};
    use crate::settings::HOSTED_COMMAND_MODEL;
    use crate::voice::Transcript;
    use crate::voice::fixtures::role_agent as agent;
    use crate::voice::prompt::UNTRUSTED_STATE_PREAMBLE;
    use crate::voice::prompt::tests::{HOSTILE_NAME, hostile_listing};
    use crate::voice::schema::annotate;
    use crate::voice::table::{Screen, table};

    // Every test here is pure: a `Value` in and a `Value` out. PRD #802 M5's
    // rule is that nothing in the merge-blocking tier needs a credential or the
    // network, and the strongest form of that is a suite that opens no socket
    // at all — not one that opens a loopback one. What the request and the
    // reply look like on the wire is exactly what these assert; the transport
    // itself belongs to M9's credentialed lane.

    fn commands() -> Vec<AnnotatedCommand> {
        annotate(table(), Screen::Overview)
    }

    fn body(said: &str) -> Value {
        let commands = commands();
        let agents = vec![agent("1", "tester")];
        let transcript = Transcript::new(said);
        request_body(
            &IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &agents,
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            },
            HOSTED_COMMAND_MODEL,
            TokenCeiling::default(),
        )
    }

    /// A keyed resolver pointed somewhere unroutable on purpose: reaching it
    /// would be a failure of the test's premise, not a flake.
    fn resolver(secrets: Arc<dyn SecretStore>) -> RemoteResolver {
        resolver_at(secrets, "https://voice-intent.invalid/never")
    }

    fn resolver_at(secrets: Arc<dyn SecretStore>, endpoint: &str) -> RemoteResolver {
        RemoteResolver::new(
            Protocol::Anthropic,
            secrets,
            ServiceUrl::parse(endpoint).expect("valid"),
            ModelId::parse(HOSTED_COMMAND_MODEL).expect("valid"),
            TokenCeiling::default(),
        )
    }

    // -- the request shape -------------------------------------------------

    #[test]
    fn voice_remote_request_pins_the_cheap_fast_tier_and_bounds_the_answer() {
        let body = body("show me the tester");
        assert_eq!(body["model"], "claude-haiku-4-5");
        // The ceiling is whatever the settings hold, and the default is 4096 —
        // not the 256 this was hardwired to. See `TokenCeiling`.
        assert_eq!(body["max_tokens"], DEFAULT_TOKEN_CEILING);
        // A routing decision this small does not want thinking, and this model
        // does none unless asked.
        assert!(body["thinking"].is_null());
    }

    /// Scenario: the answer ceiling in the request body is the one the settings
    /// carry, rather than a constant this file owns.
    ///
    /// The whole point of the field. A value the user configured that never
    /// reaches the wire is the same defect as the hardwired constant it
    /// replaced, and it would be invisible — the request would simply keep
    /// truncating at a number nothing displays.
    #[test]
    fn voice_remote_request_carries_the_configured_ceiling() {
        let commands = commands();
        let agents = vec![agent("1", "tester")];
        let transcript = Transcript::new("show me the tester");
        let request = IntentRequest {
            transcript: &transcript,
            commands: &commands,
            agents: &agents,
            decks: &[],
            directories: None,
            new_agent: None,
            dashboard: None,
        };
        for ceiling in [MIN_TOKEN_CEILING, 1024, MAX_TOKEN_CEILING] {
            let ceiling = TokenCeiling::parse(i64::from(ceiling)).expect("in range");
            assert_eq!(
                request_body(&request, HOSTED_COMMAND_MODEL, ceiling)["max_tokens"],
                ceiling.get()
            );
        }
    }

    /// Scenario: build a hosted-model request and check that its strict tool
    /// permits deck switching in the shipped action list.
    #[test]
    fn voice_remote_request_constrains_the_action_to_the_table_plus_the_escape() {
        let body = body("show me the tester");
        let tool = &body["tools"][0];
        assert_eq!(tool["name"], TOOL_NAME);
        assert_eq!(tool["strict"], true);
        let actions: Vec<&str> = tool["input_schema"]["properties"]["action"]["enum"]
            .as_array()
            .expect("an array")
            .iter()
            .map(|value| value.as_str().expect("a string"))
            .collect();
        assert_eq!(
            actions,
            vec![
                "open_agent",
                "open_overview",
                "filter_dashboard",
                "clear_dashboard_filter",
                "close",
                "open_settings",
                "open_substrate_settings",
                "test_substrate_connection",
                "set_agent_sleep",
                "open_substrate_setup",
                "set_default_placement",
                "choose_default_placement",
                "set_claude_sign_in",
                "add_daemon",
                "add_deck_with_agent",
                "show_host_metrics",
                "move_deck_up",
                "move_deck_down",
                "show_dashboard_counters",
                "show_interrupted_work",
                "reclaim_interrupted",
                "dismiss_interrupted",
                "dismiss_all_interrupted",
                "show_interrupted_details",
                "show_interrupted_reports",
                "next_interrupted_reports",
                "previous_interrupted_reports",
                "restore_interrupted",
                "send_saved_task",
                "allow_blocked_host",
                "fetch_agent_work",
                "switch_deck",
                "voice_off",
                "list_commands",
                "dictate_to_agent",
                "dictation_on",
                "dictation_off",
                "submit_prompt",
                "interrupt_agent",
                "clear_prompt",
                "scratch_that",
                "reading_on",
                "reading_off",
                "hush_reading",
                "open_new_agent",
                "open_dir",
                "go_to_parent",
                "use_this_directory",
                "filter_directories",
                "clear_directory_filter",
                "next_page",
                "previous_page",
                "scroll_down",
                "scroll_up",
                "scroll_to_top",
                "scroll_to_bottom",
                // PRD #1401: the pull request browser.
                "open_pr",
                "open_pr_in_browser",
                "choose_mode",
                "choose_agent_type",
                "name_new_agent",
                "set_new_agent_command",
                "choose_deck",
                "start_new_agent",
                "discard_new_agent",
                "run_new_agent_in_substrate",
                "run_new_agent_locally",
                "approve_project_commands",
                "keep_deck_stop_to_me",
                "let_agents_stop_deck",
                "show_approval_request",
                "star_repo",
                "remind_star_later",
                "dismiss_star_prompt",
                "open_antigravity_issues",
                "dismiss_antigravity_notice",
                "stop_agent",
                "generate_config",
                "close_orchestration",
                "set_overview_mode",
                "refresh_fleet_view",
                "press_fleet_control",
                "send_fleet_control_again",
                "press_fleet_control_again",
                "dismiss_fleet_uncertain",
                "pick_fleet_choice",
                "unpick_fleet_choice",
                "clear_fleet_choice",
                "message_fleet_dispatcher",
                "restore_fleet_message",
                "dismiss_fleet_message_warning",
                "cancel_fleet_press",
                "check_fleet_message_again",
                "send_fleet_message_again",
                "open_fleet_reference",
                "toggle_fleet_item",
                "show_agent_card",
                "next_agent_card",
                "previous_agent_card",
                "next_needs_you_card",
                "filter_needs_you_cards",
                "show_card_tab",
                "show_terminal_tab",
                "open_card_tree",
                "close_card_tree",
                "open_card_pull_request",
                "open_card_issue",
                "run_card_action",
                "cancel_card_press",
                "run_card_action_batch",
                "select_agent_card",
                "unselect_agent_card",
                "clear_card_selection",
                "run_card_action_on_selection",
                "open_card_actions_editor",
                "add_card_action",
                "edit_card_action",
                "remove_card_action",
                "refresh_card_actions",
                "choose_card_action_icon",
                "ask_before_sending_card_action",
                "send_card_action_without_asking",
                "offer_card_action_on_every_card",
                "offer_card_action_when_agents_choose",
                "show_card_action_on_the_card",
                "show_card_action_only_in_the_card_tab",
                "none"
            ]
        );
    }

    #[test]
    fn voice_remote_request_forces_the_one_tool() {
        let body = body("show me the tester");
        assert_eq!(body["tool_choice"]["type"], "tool");
        assert_eq!(body["tool_choice"]["name"], TOOL_NAME);
        assert_eq!(body["tools"].as_array().expect("an array").len(), 1);
    }

    #[test]
    fn voice_remote_request_schema_is_strict_legal_everywhere() {
        // `strict: true` refuses `additionalProperties` set to anything but
        // `false`, ANYWHERE in the schema. This is the assertion that catches a
        // future param map being reintroduced as an open one — which would be
        // a 400 at run time and silence here otherwise.
        let body = body("show me the tester");
        let schema = &body["tools"][0]["input_schema"];
        fn walk(value: &Value, path: &str) {
            if let Some(object) = value.as_object() {
                if object.get("type").and_then(Value::as_str) == Some("object") {
                    assert_eq!(
                        object.get("additionalProperties"),
                        Some(&Value::Bool(false)),
                        "{path} is an object without `additionalProperties: false`"
                    );
                }
                for (key, child) in object {
                    walk(child, &format!("{path}.{key}"));
                }
            }
        }
        walk(schema, "input_schema");
        assert_eq!(schema["required"], json!(["action"]));
    }

    #[test]
    fn voice_remote_request_enumerates_the_tables_params_rather_than_an_open_map() {
        let body = body("show me the tester");
        let params = &body["tools"][0]["input_schema"]["properties"]["params"];
        assert_eq!(params["properties"]["agent"]["type"], "string");
        assert_eq!(params["additionalProperties"], false);
        // Optional: a paramless command supplies none, and `none` supplies an
        // empty object.
        assert!(params["required"].is_null());
    }

    #[test]
    fn voice_remote_request_splits_the_turns_by_trust_and_puts_the_utterance_last() {
        let body = body("show me the tester");
        let system = body["system"].as_str().expect("a string");
        assert!(system.contains("open_agent"), "{system}");
        // The observed labels are NOT in the system role (audit finding A2).
        assert!(!system.contains("\"agents_on_screen\":"), "{system}");
        assert!(!system.contains("\"label\":\"build tester\""), "{system}");
        assert!(!system.contains("show me the tester"), "{system}");
        assert_eq!(body["messages"].as_array().expect("an array").len(), 1);
        assert_eq!(body["messages"][0]["role"], "user");
        let content = body["messages"][0]["content"].as_array().expect("blocks");
        assert_eq!(content.len(), 2, "{body}");
        let data = content[0]["text"].as_str().expect("a string");
        assert!(data.starts_with(UNTRUSTED_STATE_PREAMBLE), "{data}");
        assert!(data.contains("\"label\":\"build tester\""), "{data}");
        // The utterance is last, verbatim.
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[1]["text"], "show me the tester");
    }

    #[test]
    fn voice_remote_request_keeps_a_hostile_directory_name_out_of_the_system_role() {
        let commands = commands();
        let transcript = Transcript::new("open docs");
        let listing = hostile_listing();
        let body = request_body(
            &IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: Some(&listing),
                new_agent: None,
                dashboard: None,
            },
            HOSTED_COMMAND_MODEL,
            TokenCeiling::default(),
        );
        let system = body["system"].as_str().expect("a string");
        assert!(!system.contains(HOSTILE_NAME), "{system}");
        let content = body["messages"][0]["content"].as_array().expect("blocks");
        assert!(
            content[0]["text"]
                .as_str()
                .expect("a string")
                .contains(HOSTILE_NAME)
        );
        assert_eq!(content[1]["text"], "open docs");
    }

    #[test]
    fn voice_remote_request_sends_only_the_utterance_when_nothing_was_observed() {
        let commands = commands();
        let transcript = Transcript::new("go back");
        let body = request_body(
            &IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            },
            HOSTED_COMMAND_MODEL,
            TokenCeiling::default(),
        );
        let content = body["messages"][0]["content"].as_array().expect("blocks");
        assert_eq!(content.len(), 1, "{body}");
        assert_eq!(content[0]["text"], "go back");
        assert!(!body.to_string().contains("untrusted_state"), "{body}");
    }

    #[test]
    fn voice_remote_request_never_carries_a_rows_report_wording() {
        let rendered = body("show me the tester").to_string();
        for row in table().rows() {
            assert!(!rendered.contains(&row.report), "`{}` reached it", row.id);
        }
    }

    // -- the response shape ------------------------------------------------

    /// The parse under this build's default ceiling.
    ///
    /// Every case below is about the CONTENT of the reply, so the ceiling is a
    /// constant here; the one test that is about the ceiling passes its own.
    fn parse(payload: &Value) -> Result<IntentAnswer, IntentError> {
        parse_response(payload, TokenCeiling::default())
    }

    fn reply(input: Value) -> Value {
        json!({
            "stop_reason": "tool_use",
            "content": [{
                "type": "tool_use",
                "id": "toolu_abc123",
                "name": TOOL_NAME,
                "input": input,
            }],
        })
    }

    #[test]
    fn voice_remote_parses_a_tool_use_answer() {
        let answer = parse(&reply(
            json!({"action": "open_agent", "params": {"agent": "tester"}}),
        ))
        .expect("parses");
        assert_eq!(answer.action, "open_agent");
        assert_eq!(answer.params.get("agent"), Some(&"tester".to_string()));
    }

    /// Scenario: a command reply names the agent param twice — two values, or
    /// a value and a `null` in either order — as an object or as a list, in
    /// an Anthropic tool call and in an OpenAI-compatible answer. Read from
    /// the reply's bytes as the resolver reads it, each is refused rather
    /// than kept by position; the same replies naming it once still parse.
    #[test]
    fn voice_remote_a_command_reply_naming_a_param_twice_is_refused() {
        let ok = reqwest::StatusCode::OK;
        let anthropic = |params: &str| {
            format!(
                r#"{{"stop_reason": "tool_use", "content": [{{"type": "tool_use", "id": "toolu_1", "name": "{TOOL_NAME}", "input": {{"action": "open_agent", "params": {params}}}}}]}}"#
            )
        };
        let openai = |params: &str| {
            json!({
                "choices": [{
                    "finish_reason": "stop",
                    "message": {
                        "content": format!(r#"{{"action": "open_agent", "params": {params}}}"#),
                    },
                }],
            })
            .to_string()
        };
        let openai_protocol = Protocol::OpenAiCompatible {
            reasoning_effort: None,
        };
        for twice in [
            r#"{"agent": "tester", "agent": "coder"}"#,
            r#"{"agent": "tester", "agent": null}"#,
            r#"{"agent": null, "agent": "coder"}"#,
            r#"[{"name": "agent", "value": "tester"}, {"name": "agent", "value": "coder"}]"#,
        ] {
            for (protocol, reply) in [
                (Protocol::Anthropic, anthropic(twice)),
                (openai_protocol, openai(twice)),
            ] {
                let read =
                    answer_from_reply(protocol, ok, reply.as_bytes(), TokenCeiling::default());
                assert!(
                    matches!(&read, Err(IntentError::Backend(detail))
                        if detail.contains("could not read")),
                    "{protocol:?}: {twice}: {read:?}"
                );
            }
        }
        for once in [
            r#"{"agent": "coder"}"#,
            r#"{"agent": "coder", "deck": null}"#,
            r#"[{"name": "agent", "value": "coder"}]"#,
        ] {
            for (protocol, reply) in [
                (Protocol::Anthropic, anthropic(once)),
                (openai_protocol, openai(once)),
            ] {
                let answer =
                    answer_from_reply(protocol, ok, reply.as_bytes(), TokenCeiling::default())
                        .expect("parses");
                assert_eq!(
                    answer.params,
                    std::collections::BTreeMap::from([("agent".to_string(), "coder".to_string())]),
                    "{protocol:?}: {once}"
                );
            }
        }
    }

    #[test]
    fn voice_remote_parses_the_none_escape() {
        let answer = parse(&reply(json!({"action": "none"}))).expect("parses");
        assert!(answer.is_no_match());
    }

    #[test]
    fn voice_remote_skips_a_text_block_before_the_tool_call() {
        let payload = json!({
            "stop_reason": "tool_use",
            "content": [
                {"type": "text", "text": "Let me route that."},
                {"type": "tool_use", "name": TOOL_NAME, "input": {"action": "open_overview"}},
            ],
        });
        assert_eq!(parse(&payload).expect("parses").action, "open_overview");
    }

    #[test]
    fn voice_remote_keeps_an_action_outside_the_table() {
        // Not this function's refusal to make — `handle_utterance` turns it
        // into UnknownAction, which says something different.
        let answer = parse(&reply(json!({"action": "launch_missiles"}))).expect("parses");
        assert_eq!(answer.action, "launch_missiles");
    }

    #[test]
    fn voice_remote_reports_a_reply_with_no_tool_call() {
        let payload = json!({
            "stop_reason": "end_turn",
            "content": [{"type": "text", "text": "I think you want the tester."}],
        });
        let error = parse(&payload).expect_err("fails");
        assert!(
            error.detail().contains("without picking an action"),
            "{error}"
        );
    }

    /// Scenario: the Anthropic reply stops at `max_tokens`. The failure
    /// sentence is the same one the other dialect produces, naming the ceiling
    /// and the settings row.
    ///
    /// **This case was not told apart at all before the ceiling became a
    /// field.** A tool call cut off at the ceiling arrives as a `tool_use`
    /// block with truncated `input`, so it fell through to *"picked an action
    /// this build could not read"* — a sentence that blames the model for
    /// something the request did. One sentence for both protocols because it is
    /// one setting; two wordings for one field would be a distinction the user
    /// has no way to act on.
    #[test]
    fn voice_remote_reports_an_answer_cut_off_at_the_ceiling() {
        let payload = json!({
            "stop_reason": "max_tokens",
            "content": [{
                "type": "tool_use",
                "id": "toolu_abc123",
                "name": TOOL_NAME,
                "input": { "action": "open_ag" },
            }],
        });
        let error = parse(&payload).expect_err("fails");
        assert_eq!(
            error.detail(),
            format!(
                "the command backend's answer was cut off at its {DEFAULT_TOKEN_CEILING}-token \
                 ceiling — raise Max tokens under Settings → Voice"
            ),
        );
        assert_eq!(
            error.detail(),
            super::truncated_at(TokenCeiling::default()).detail(),
            "the two dialects must say the same thing about the same field"
        );

        let error = parse_response(&payload, TokenCeiling::parse(512).expect("in range"))
            .expect_err("fails");
        assert!(error.detail().contains("512-token ceiling"), "{error}");
    }

    #[test]
    fn voice_remote_reports_a_refusal_as_its_own_failure() {
        let payload = json!({"stop_reason": "refusal", "content": []});
        let error = parse(&payload).expect_err("fails");
        assert!(error.detail().contains("declined"), "{error}");
    }

    #[test]
    fn voice_remote_reports_an_unreadable_tool_input() {
        let error = parse(&reply(json!({"action": 7}))).expect_err("fails");
        assert!(error.detail().contains("could not read"), "{error}");
        let error = parse(&reply(json!({}))).expect_err("fails");
        assert!(error.detail().contains("could not read"), "{error}");
    }

    #[test]
    fn voice_remote_reports_an_api_error_with_its_message() {
        let detail = api_error_detail(
            reqwest::StatusCode::UNAUTHORIZED,
            &json!({"error": {"type": "authentication_error", "message": "invalid x-api-key"}}),
        );
        assert!(detail.contains("401"), "{detail}");
        assert!(detail.contains("invalid x-api-key"), "{detail}");
    }

    #[test]
    fn voice_remote_reports_an_api_error_with_no_readable_body() {
        let detail = api_error_detail(reqwest::StatusCode::BAD_GATEWAY, &json!({}));
        assert!(detail.contains("502"), "{detail}");
    }

    // -- the credential ----------------------------------------------------

    /// Scenario: PRD #1733's meaning check goes over the same connection in
    /// both dialects and fails closed in each: with no key stored for a hosted
    /// endpoint it is not configured and opens no socket, and against a server
    /// on this machine (the local-model case) that is not listening it is a
    /// transport failure — either way an error, which the pipeline refuses on,
    /// and never a verdict.
    #[tokio::test]
    async fn voice_remote_meaning_check_fails_closed_in_both_dialects() {
        let transcript = Transcript::new("destroy the tester");
        for protocol in [
            Protocol::Anthropic,
            Protocol::OpenAiCompatible {
                reasoning_effort: None,
            },
        ] {
            for (endpoint, keyless) in [
                ("https://voice-intent.invalid/never", false),
                ("http://127.0.0.1:1/v1/chat/completions", true),
            ] {
                let resolver = RemoteResolver::new(
                    protocol,
                    Arc::new(MemorySecretStore::new()),
                    ServiceUrl::parse(endpoint).expect("valid"),
                    ModelId::parse(HOSTED_COMMAND_MODEL).expect("valid"),
                    TokenCeiling::default(),
                );
                let table = crate::voice::table::table();
                let request = crate::voice::meaning::MeaningRequest::new(
                    &transcript,
                    table,
                    &crate::voice::meaning::every_action(table),
                );
                let error = resolver
                    .judge_meaning(request)
                    .await
                    .expect_err("no verdict without an answer");
                if keyless {
                    assert!(
                        matches!(&error, IntentError::Backend(_)),
                        "{protocol:?} {endpoint}: {error:?}"
                    );
                } else {
                    assert!(
                        matches!(&error, IntentError::NotConfigured(detail) if detail.contains("no key is stored")),
                        "{protocol:?} {endpoint}: {error:?}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn voice_remote_without_a_key_is_not_configured_and_opens_no_socket() {
        // The endpoint is unroutable on purpose: reaching it would be a
        // failure of this test's premise, not a flake.
        let resolver = resolver(Arc::new(MemorySecretStore::new()));
        let commands = commands();
        let transcript = Transcript::new("show me the tester");
        let error = resolver
            .resolve(IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            })
            .await
            .expect_err("fails");
        assert!(
            matches!(&error, IntentError::NotConfigured(detail) if detail.contains("no key is stored")),
            "got {error:?}"
        );
    }

    #[tokio::test]
    async fn voice_remote_reports_an_unreachable_keychain_rather_than_a_missing_key() {
        // PRD #802 M4's rule, one layer up: "I could not find out" must not
        // render as "nothing stored", or the user retypes their key into a
        // store that cannot hold it.
        let store = MemorySecretStore::failing(SecretErrorKind::Unavailable, "test");
        let resolver = resolver(Arc::new(store));
        let commands = commands();
        let transcript = Transcript::new("show me the tester");
        let error = resolver
            .resolve(IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            })
            .await
            .expect_err("fails");
        assert!(
            matches!(&error, IntentError::NotConfigured(_)),
            "got {error:?}"
        );
        assert!(!error.detail().contains("no key is stored"), "{error}");
    }

    /// Scenario: resolve one utterance and note which thread the keychain was
    /// read on. It is not the one the resolver is running on.
    ///
    /// The regression: `run` called `SecretStore::load` directly inside its
    /// own `async fn`, so a keychain entitled to raise an unlock prompt parked
    /// a shared runtime worker for as long as the prompt stayed on screen.
    /// Invisible in the answer, which is why it is asserted as an identity.
    #[tokio::test]
    async fn voice_remote_reads_the_keychain_off_the_runtime() {
        let store = Arc::new(ThreadRecordingStore::new());
        let resolver = resolver(Arc::clone(&store) as Arc<dyn SecretStore>);
        let commands = commands();
        let transcript = Transcript::new("show me the tester");
        let error = resolver
            .resolve(IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            })
            .await
            .expect_err("no key is stored");
        assert!(
            matches!(&error, IntentError::NotConfigured(detail) if detail.contains("no key is stored")),
            "got {error:?}"
        );
        assert_ne!(
            store.read_on().expect("the store was read"),
            std::thread::current().id(),
            "the keychain read ran on the runtime thread resolving the utterance"
        );
    }

    #[test]
    fn voice_remote_never_puts_the_credential_in_the_body() {
        // The key travels in a header and nowhere else. A body carrying it
        // would reach any logging or error path that prints a request.
        let store = MemorySecretStore::new();
        store
            .store(
                SecretId::VoiceIntent,
                &Secret::new("sk-not-a-real-key-0123"),
            )
            .expect("stores");
        let rendered = body("show me the tester").to_string();
        assert!(!rendered.contains("sk-not-a-real-key"), "{rendered}");
        assert!(!rendered.contains("x-api-key"), "{rendered}");
    }

    #[test]
    fn voice_remote_names_the_protocol_for_the_surface() {
        // The PROTOCOL, not the transport: it is rendered beside the latency,
        // and `remote, 0.9 s` says nothing actionable once every backend is
        // remote.
        assert_eq!(
            resolver(Arc::new(MemorySecretStore::new())).backend_name(),
            "anthropic"
        );
        assert_eq!(
            RemoteResolver::new(
                Protocol::OpenAiCompatible {
                    reasoning_effort: None,
                },
                Arc::new(MemorySecretStore::new()),
                ServiceUrl::parse("https://voice-intent.invalid/never").expect("valid"),
                ModelId::parse(HOSTED_COMMAND_MODEL).expect("valid"),
                TokenCeiling::default(),
            )
            .backend_name(),
            "openai"
        );
    }

    /// Scenario: resolve one utterance against a LOOPBACK endpoint with a
    /// keychain that records whether it was read. It was not.
    ///
    /// A server on this machine is one the user started and has no notion of a
    /// key, so the rule is *no key is asked for* rather than *no key was
    /// found* — the same distinction `HttpTranscriber::keyless` draws, reached
    /// from the endpoint rather than from a backend token. Asserted as an
    /// identity rather than through the answer, because the observable
    /// difference is which store call happened.
    #[tokio::test]
    async fn voice_remote_asks_for_no_key_when_the_endpoint_is_on_this_machine() {
        let store = Arc::new(ThreadRecordingStore::new());
        // Port 1 on loopback: nothing listens there, so this fails in the
        // transport — AFTER the credential decision, which is the point.
        let resolver = resolver_at(
            Arc::clone(&store) as Arc<dyn SecretStore>,
            "http://127.0.0.1:1/v1/messages",
        );
        let commands = commands();
        let transcript = Transcript::new("show me the tester");
        let error = resolver
            .resolve(IntentRequest {
                transcript: &transcript,
                commands: &commands,
                agents: &[],
                decks: &[],
                directories: None,
                new_agent: None,
                dashboard: None,
            })
            .await
            .expect_err("nothing is listening on port 1");
        assert!(
            matches!(&error, IntentError::Backend(_)),
            "a loopback endpoint must reach the transport, not stop at the credential: {error:?}"
        );
        assert!(
            store.read_on().is_none(),
            "the keychain was consulted for a loopback endpoint"
        );
    }

    #[test]
    fn voice_remote_transport_failures_carry_no_debugging_output() {
        // `reqwest::Error`'s own Display carries the URL and a source chain.
        // What reaches a sentence is this file's wording.
        assert!(transport_detail_is_clean(&timeout_error()));
    }

    fn timeout_error() -> reqwest::Error {
        // The only way to obtain a typed `reqwest::Error` without a socket is
        // to let the builder produce one; a malformed URL yields `is_builder`,
        // which lands in the catch-all arm — the arm most likely to leak.
        reqwest::Client::new()
            .post("not a url")
            .build()
            .expect_err("a builder error")
    }

    fn transport_detail_is_clean(error: &reqwest::Error) -> bool {
        let detail = transport_detail(error);
        detail == "the request to the command backend failed"
    }
}
