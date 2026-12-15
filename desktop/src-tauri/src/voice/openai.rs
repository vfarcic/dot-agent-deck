//! The OpenAI-compatible chat-completions protocol.
//!
//! The second half of PRD #802's provider choice. [`super::remote`] owns the
//! transport, the credential and the failure wording; this module owns one wire
//! dialect — the request body, the response schema, and reading the answer back
//! out of a chat completion. [`super::remote::Protocol`] is what selects it.
//!
//! # Why a second protocol at all
//!
//! Because a provider choice with one implementation is not a choice. Commands
//! needs a key ([`crate::settings::IntentBackend`] has the measurements that
//! made that deliberate), and the moment it does, the endpoint, the model and
//! the key have to be the user's to pick — which means speaking the dialect
//! their provider speaks. `/v1/chat/completions` with a `json_schema` response
//! format is the one most of them speak: OpenAI's own service, the gateways in
//! front of it, and `llama.cpp`'s server all answer it.
//!
//! # The envelope, and the shorthand that must NOT be used
//!
//! ```json
//! "response_format": {
//!   "type": "json_schema",
//!   "json_schema": { "name": "…", "strict": true, "schema": { … } }
//! }
//! ```
//!
//! **`llama.cpp` also accepts `{"type": "json_schema", "schema": {…}}`** — the
//! schema hoisted one level, with no `json_schema` wrapper and no `strict`. That
//! shorthand returns **HTTP 200 and is silently not enforced**, which is the
//! worst failure shape available: a constraint the caller believes it has. The
//! nested form above is the one that is enforced, and it is the only one
//! [`request_body`] can emit.
//!
//! **Enforcement was probed rather than assumed.** Against Anthropic's own
//! OpenAI-compatible endpoint on 2026-09-20, a request whose `action` enum held
//! a single bogus token came back holding that token — over the answer the model
//! plainly wanted to give. So the grammar is doing the work, not the prompt.
//!
//! # Where it has and has not been run
//!
//! Two servers: a local `llama.cpp` in PRD #802's reconnaissance, and
//! Anthropic's `/v1/chat/completions` compatibility endpoint above. It has
//! **not** been run against `api.openai.com`, whose coordinates are this
//! protocol's preset — the key available on the development box had no credits.
//! What that leaves unverified is the preset's provider and model, not the
//! protocol; `docs/develop/desktop-gui.md` carries the same statement in its
//! **what is NOT verified** list rather than leaving a green check to imply
//! otherwise.
//!
//! # Three differences from the Anthropic protocol, each forced
//!
//! - **The instructions go in the `system` turn.** There is no tool, so there is
//!   no `description` field to put them in. The command table goes with them;
//!   the observed labels go in a user turn of their own marked untrusted
//!   ([`super::prompt::data_turn`]), and the transcript stays the last turn,
//!   exactly as [`super::remote::request_body`] orders them.
//! - **Every property is `required`.** OpenAI's strict structured outputs refuse
//!   a schema where a declared property is optional, so `params` cannot simply
//!   be an object whose params may be left out, the way the tool-use schema
//!   leaves them. It is a list of `{"name", "value"}` pairs instead, one per
//!   param the user referred to ([`response_schema`]), which
//!   [`super::IntentAnswer`]'s own deserializer reads into the same map — so a
//!   param the user did not refer to arrives downstream as absent and becomes
//!   [`super::VoiceOutcome::ParamMissing`] exactly as before.
//! - **The answer is text.** A `tool_use` block is a JSON value; a chat
//!   completion's `content` is a string that has to be parsed. It is read
//!   through [`super::prompt::extract_answer`], whose tolerance is what keeps a
//!   server that accepted the envelope without enforcing it from turning a
//!   fenced-but-correct answer into a failure sentence.

use serde_json::{Value, json};

use crate::model_service::TokenCeiling;

use super::prompt::{action_enum, commands_state, data_turn, param_names};
use super::remote::truncated_at;
use super::resolver::{IntentAnswer, IntentError, IntentRequest};
use super::schema::{AnnotatedCommand, CHAIN_INSTRUCTIONS, TOOL_INSTRUCTIONS, TOOL_NAME};

/// What `params` is described as to the model.
const PARAMS_DESCRIPTION: &str = "The params the chosen action declares, as the user referred to \
    them — or the agent's `label`, for a reference the user made by state. List only a param the \
    user's own words refer to; leave out every other, including one the chosen action takes but \
    the user did not mention — never fill one in from the screen. The app resolves each one \
    against live state.";

/// The `json_schema` the reply is constrained to: `{"action": …, "params":
/// [{"name": …, "value": …}, …]}`, the action one of the annotated command list
/// the backend was handed or `none`, and `params` the params the user referred
/// to, each named from every param the table declares
/// ([`super::IntentAnswer`] reads the list into the same map as an object).
///
/// **A list of named values, not an object of every param** (PRD #1733). Strict
/// structured outputs require every declared property, so an object had to
/// list every param the table declares and the model wrote all of them, `null`
/// but for one or two, on every answer — 75 output tokens a reply, measured on
/// `gpt-5-mini` (2026-10-20), where a list writes about 33, and a reply's
/// length is most of its latency: over the same 213 captured requests, sent
/// three times each, interleaved, the median call went from 1.36 s to 0.90 s
/// and its p95 from 1.68 s to 1.28 s. Two shorter shapes were measured and
/// refused. One `anyOf` branch per action, carrying that action's own params,
/// let the params steer the pick: "switch to the Codex agent" answered as the
/// dashboard filter, whose `agent_type` fits "Codex", 9 times in 20, and a bare
/// "stop" over an agent's pane as an action with no params to fill, 7 in 20
/// (this shape: 0 in 15 for both). One action enum with an `anyOf` of the
/// param sets paired the dashboard filter with the empty set for "show me all
/// orchestration agents" 11 times in 15, which is a filter with no facet. A
/// list's names are the table's, so a row that adds a param adds a name
/// without anyone editing this file.
pub fn response_schema(commands: &[AnnotatedCommand]) -> Value {
    let param = json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "enum": param_names(commands) },
            "value": { "type": "string" },
        },
        "required": ["name", "value"],
        "additionalProperties": false,
    });
    json!({
        "type": "object",
        "properties": {
            // PRD #1184: first, as M1 measured it — the order strict mode
            // generates in. `null` for every single command.
            "steps": {
                "type": ["array", "null"],
                "description": CHAIN_INSTRUCTIONS,
                "items": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": action_enum(commands) },
                        "params": { "type": "array", "items": param.clone() },
                        "said": { "type": "string" },
                    },
                    "required": ["action", "params", "said"],
                    "additionalProperties": false,
                },
            },
            "action": {
                "type": "string",
                "description": "The id of the action to run, or `none` when nothing listed matches.",
                "enum": action_enum(commands),
            },
            "params": {
                "type": "array",
                "description": PARAMS_DESCRIPTION,
                "items": param,
            },
        },
        "required": ["steps", "action", "params"],
        "additionalProperties": false,
    })
}

/// The whole request body.
///
/// Three turns, and the split is by TRUST before it is by volatility (audit
/// finding A2): the instructions and the command table — this build's own
/// words — are the system turn; the labels the app observed are a user turn
/// marked untrusted, present only when there are any
/// ([`super::prompt::data_turn`]); and the transcript is the last turn. That is
/// the order [`super::remote::request_body`] uses, and it still keeps the
/// volatile half last.
///
/// **`max_tokens` is the older spelling of the ceiling and is deliberately not
/// sent.** OpenAI deprecated it for chat completions and its newer models
/// reject it outright, while every server measured here accepts
/// `max_completion_tokens` — including Anthropic's compatibility endpoint,
/// checked rather than assumed. The two spellings carry the same
/// [`TokenCeiling`], which is why the settings field is one number and not one
/// per dialect.
///
/// # `reasoning_effort` is added only when it is handed one
///
/// It is an **OpenAI-family** parameter and not part of the
/// `/v1/chat/completions` shape every server implementing that path accepts, so
/// an unconditional field here would be a 400 on somebody's gateway or local
/// server — the `llama.cpp` server probed for PRD #802 wanted
/// `chat_template_kwargs` instead, and even `api.openai.com` refuses it for
/// models that do not reason. This function therefore has no opinion about when
/// to send it: [`crate::settings::IntentSettings::reasoning_effort`] decides,
/// against the endpoint and the model together, and `None` leaves the key out
/// of the body entirely rather than sending a null.
pub fn request_body(
    request: &IntentRequest<'_>,
    model: &str,
    max_tokens: TokenCeiling,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut messages = vec![json!({
        "role": "system",
        "content": format!(
            "You route ONE spoken utterance to ONE action in a desktop app.\n\n{}\n\nCommands:\n{}",
            TOOL_INSTRUCTIONS,
            commands_state(request),
        ),
    })];
    if let Some(data) = data_turn(request) {
        messages.push(json!({ "role": "user", "content": data }));
    }
    messages.push(json!({ "role": "user", "content": request.transcript.text() }));
    let mut body = json!({
        "model": model,
        "max_completion_tokens": max_tokens.get(),
        "messages": messages,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": TOOL_NAME,
                "strict": true,
                "schema": response_schema(request.commands),
            },
        },
    });
    if let Some(effort) = reasoning_effort {
        // Inserted rather than declared with a null default: a provider that
        // does not know the field should see a body that does not mention it,
        // not one that mentions it emptily.
        body["reasoning_effort"] = Value::String(effort.to_string());
    }
    body
}

/// The answer, out of `choices[0].message.content`.
///
/// Three replies that are not an answer are told apart, because the remedies
/// differ: a **refusal** (the model declined, which is not the backend being
/// broken), a reply cut off at the token ceiling, and a reply with no content at
/// all.
///
/// The ceiling is passed in so the truncation sentence can **name it**. That
/// used to read *"the command backend's answer was cut off before it finished"*,
/// which told the user a fact about the request and nothing they could act on —
/// honestly so, at the time, because the ceiling was a `const` nobody could
/// change. Now that it is a settings field, a sentence that does not name the
/// number or the row that changes it is withholding the whole remedy. See
/// [`truncated_at`].
pub fn parse_response(
    payload: &Value,
    max_tokens: TokenCeiling,
) -> Result<IntentAnswer, IntentError> {
    let choice = &payload["choices"][0];
    if let Some(refusal) = choice["message"]["refusal"].as_str()
        && !refusal.trim().is_empty()
    {
        return Err(IntentError::Backend(
            "the command backend declined to answer that".into(),
        ));
    }
    if choice["finish_reason"] == "length" {
        return Err(truncated_at(max_tokens));
    }
    let Some(content) = choice["message"]["content"].as_str() else {
        return Err(IntentError::Backend(
            "the command backend answered without picking an action".into(),
        ));
    };
    super::prompt::extract_answer(content).map_err(|_| {
        IntentError::Backend(
            "the command backend picked an action this build could not read".into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_service::{DEFAULT_TOKEN_CEILING, MAX_TOKEN_CEILING, MIN_TOKEN_CEILING};
    use crate::settings::OPENAI_COMMAND_REASONING_EFFORT;
    use crate::voice::Transcript;
    use crate::voice::fixtures::role_agent as agent;
    use crate::voice::prompt::UNTRUSTED_STATE_PREAMBLE;
    use crate::voice::prompt::tests::{HOSTILE_NAME, hostile_listing};
    use crate::voice::schema::annotate;
    use crate::voice::table::{Screen, table};

    // Pure, like `remote`'s: a `Value` in and a `Value` out, no socket opened
    // at all. What the request and the reply look like on the wire is exactly
    // what these assert; the transport belongs to the credentialed lane.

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
            "a-model",
            TokenCeiling::default(),
            // The default body carries NO reasoning parameter, which is the
            // case every assertion below but one is about: the preset decides
            // to send it, this function never does.
            None,
        )
    }

    // -- the request shape -------------------------------------------------

    #[test]
    fn voice_openai_request_uses_the_nested_json_schema_envelope() {
        // The shorthand `{"type":"json_schema","schema":{…}}` is accepted by
        // llama.cpp, returns 200, and is NOT enforced. This asserts the nested
        // form — the one that is — rather than merely that a schema is present.
        let body = body("show me the tester");
        let format = &body["response_format"];
        assert_eq!(format["type"], "json_schema");
        assert_eq!(format["json_schema"]["name"], TOOL_NAME);
        assert_eq!(format["json_schema"]["strict"], true);
        assert!(
            format["schema"].is_null(),
            "the schema must be nested under `json_schema`, not hoisted: {format}"
        );
        assert_eq!(format["json_schema"]["schema"]["type"], "object");
    }

    /// Scenario: build an OpenAI-compatible request and check that its strict
    /// action enum includes the shipped deck-switch command.
    #[test]
    fn voice_openai_request_constrains_the_action_to_the_table_plus_the_escape() {
        let schema = &body("show me the tester")["response_format"]["json_schema"]["schema"];
        let actions: Vec<&str> = schema["properties"]["action"]["enum"]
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
    fn voice_openai_request_schema_is_strict_legal_everywhere() {
        // Strict structured outputs refuse an object that does not set
        // `additionalProperties: false`, and refuse a declared property that is
        // not in `required`. Both are a 400 at run time and silence here
        // otherwise, so both are walked.
        let schema = body("show me the tester")["response_format"]["json_schema"]["schema"].clone();
        fn walk(value: &Value, path: &str) {
            if let Some(object) = value.as_object() {
                if object.get("type").and_then(Value::as_str) == Some("object") {
                    assert_eq!(
                        object.get("additionalProperties"),
                        Some(&Value::Bool(false)),
                        "{path} is an object without `additionalProperties: false`"
                    );
                    let declared: Vec<&String> = object
                        .get("properties")
                        .and_then(Value::as_object)
                        .map(|properties| properties.keys().collect())
                        .unwrap_or_default();
                    let required: Vec<&str> = object
                        .get("required")
                        .and_then(Value::as_array)
                        .map(|names| names.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    for name in declared {
                        assert!(
                            required.contains(&name.as_str()),
                            "{path}.{name} is declared and not required, which strict mode refuses"
                        );
                    }
                }
                for (key, child) in object {
                    walk(child, &format!("{path}.{key}"));
                }
            }
            for (at, child) in value.as_array().into_iter().flatten().enumerate() {
                walk(child, &format!("{path}[{at}]"));
            }
        }
        walk(&schema, "schema");
    }

    /// Scenario: `params` is a list of `{name, value}` pairs, both required,
    /// the value a string and the name one of every param the table declares,
    /// in table order; and `action` is written before `params`.
    #[test]
    fn voice_openai_request_lists_the_params_by_name() {
        let schema = &body("show me the tester")["response_format"]["json_schema"]["schema"];
        let params = &schema["properties"]["params"];
        assert_eq!(params["type"], "array");
        let item = &params["items"];
        assert_eq!(item["required"], json!(["name", "value"]));
        assert_eq!(item["properties"]["value"]["type"], "string");
        let names: Vec<&str> = item["properties"]["name"]["enum"]
            .as_array()
            .expect("a name enum")
            .iter()
            .map(|name| name.as_str().expect("a string"))
            .collect();
        let mut declared: Vec<&str> = Vec::new();
        for row in table().rows() {
            for param in &row.params {
                if !declared.contains(&param.name.as_str()) {
                    declared.push(&param.name);
                }
            }
        }
        assert_eq!(names, declared);
        let wire = schema.to_string();
        assert!(wire.find("\"action\"") < wire.find("\"params\""), "{wire}");
    }

    /// Scenario: a reply in the shape the schema asks for parses into the
    /// action and the named params.
    #[test]
    fn voice_openai_reply_with_listed_params_parses() {
        let payload = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "content": r#"{"action":"filter_dashboard","params":[{"name":"kind","value":"orchestration"}]}"#,
                },
            }],
        });
        let answer = parse_response(&payload, TokenCeiling::default()).expect("an answer");
        assert_eq!(answer.action, "filter_dashboard");
        assert_eq!(
            answer.params.get("kind").map(String::as_str),
            Some("orchestration")
        );
        assert_eq!(answer.params.len(), 1);
    }

    #[test]
    fn voice_openai_request_splits_the_turns_by_trust_and_puts_the_utterance_last() {
        let body = body("show me the tester");
        let messages = body["messages"].as_array().expect("an array");
        assert_eq!(messages.len(), 3, "{body}");
        let system = messages[0]["content"].as_str().expect("a string");
        assert_eq!(messages[0]["role"], "system");
        assert!(system.contains(TOOL_INSTRUCTIONS), "{system}");
        assert!(system.contains("open_agent"), "{system}");
        // The observed labels are NOT in the system turn (audit finding A2).
        assert!(!system.contains("\"agents_on_screen\":"), "{system}");
        assert!(!system.contains("\"label\":\"build tester\""), "{system}");
        assert!(!system.contains("show me the tester"), "{system}");
        // They are the data turn, framed as untrusted …
        assert_eq!(messages[1]["role"], "user");
        let data = messages[1]["content"].as_str().expect("a string");
        assert!(data.starts_with(UNTRUSTED_STATE_PREAMBLE), "{data}");
        assert!(data.contains("\"label\":\"build tester\""), "{data}");
        // … and the utterance is last, verbatim.
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"], "show me the tester");
    }

    #[test]
    fn voice_openai_request_keeps_a_hostile_directory_name_out_of_the_system_turn() {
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
            "a-model",
            TokenCeiling::default(),
            None,
        );
        let system = body["messages"][0]["content"].as_str().expect("a string");
        assert!(!system.contains(HOSTILE_NAME), "{system}");
        let data = body["messages"][1]["content"].as_str().expect("a string");
        assert!(data.contains(HOSTILE_NAME), "{data}");
        assert_eq!(body["messages"][2]["content"], "open docs");
    }

    #[test]
    fn voice_openai_request_sends_no_data_turn_when_nothing_was_observed() {
        // What `labels = "withheld"` produces: the instructions, the command
        // table and the transcript, and nothing else.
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
            "a-model",
            TokenCeiling::default(),
            None,
        );
        let messages = body["messages"].as_array().expect("an array");
        assert_eq!(messages.len(), 2, "{body}");
        assert_eq!(messages[1]["content"], "go back");
        assert!(!body.to_string().contains("untrusted_state"), "{body}");
    }

    #[test]
    fn voice_openai_request_bounds_the_answer_with_the_current_spelling() {
        // `max_tokens` is the deprecated name and newer models reject it.
        let body = body("show me the tester");
        assert_eq!(body["max_completion_tokens"], DEFAULT_TOKEN_CEILING);
        assert!(body["max_tokens"].is_null(), "{body}");
    }

    /// Scenario: the ceiling in the request body is the one the settings carry,
    /// and it is spelled `max_completion_tokens` at every value.
    ///
    /// The defect this field exists for is specific to this dialect:
    /// `max_completion_tokens` counts reasoning tokens, so a hardwired 256 made
    /// every reasoning model return `finish_reason: "length"` with nothing
    /// written. A configured ceiling that did not reach the wire would leave
    /// that exactly as it was.
    #[test]
    fn voice_openai_request_carries_the_configured_ceiling() {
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
            let body = request_body(&request, "a-model", ceiling, None);
            assert_eq!(body["max_completion_tokens"], ceiling.get());
            assert!(body["max_tokens"].is_null(), "{body}");
        }
    }

    /// Scenario: the body carries `reasoning_effort` when the caller hands one
    /// over, and does not mention the key at all when it does not.
    ///
    /// **"Does not mention" is the assertion, not "sends null".** A server that
    /// has never heard of this field should see a body without it; a `null` is
    /// still an unknown key to a strict parser, which is the failure this
    /// scoping exists to avoid. `IntentSettings::reasoning_effort` is what
    /// decides, and `resolver.rs` pins the deciding.
    #[test]
    fn voice_openai_request_carries_the_reasoning_parameter_only_when_handed_one() {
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

        let bare = request_body(&request, "a-model", TokenCeiling::default(), None);
        assert!(
            !bare
                .as_object()
                .expect("an object")
                .contains_key("reasoning_effort"),
            "an absent parameter must not appear as a null: {bare}"
        );

        let effort = request_body(
            &request,
            "gpt-5-mini",
            TokenCeiling::default(),
            Some(OPENAI_COMMAND_REASONING_EFFORT),
        );
        assert_eq!(effort["reasoning_effort"], "none");
        // And it changes nothing else about the body.
        assert_eq!(effort["response_format"], bare["response_format"]);
        assert_eq!(effort["messages"], bare["messages"]);
    }

    #[test]
    fn voice_openai_request_never_carries_a_rows_report_wording() {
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

    fn reply(content: &str) -> Value {
        json!({
            "choices": [{
                "finish_reason": "stop",
                "index": 0,
                "message": { "role": "assistant", "content": content },
            }],
        })
    }

    #[test]
    fn voice_openai_parses_a_schema_constrained_answer() {
        let answer = parse(&reply(
            r#"{"action":"open_agent","params":{"agent":"tester"}}"#,
        ))
        .expect("parses");
        assert_eq!(answer.action, "open_agent");
        assert_eq!(answer.params.get("agent"), Some(&"tester".to_string()));
    }

    #[test]
    fn voice_openai_drops_the_nulls_strict_mode_forces_the_model_to_send() {
        // The whole reason `params` enumerates and requires every name: an
        // action that takes none still has to fill the object.
        let answer = parse(&reply(
            r#"{"action":"open_overview","params":{"agent":null}}"#,
        ))
        .expect("parses");
        assert_eq!(answer.action, "open_overview");
        assert!(
            answer.params.is_empty(),
            "a null param must arrive as absent, not as an empty match: {:?}",
            answer.params
        );
    }

    #[test]
    fn voice_openai_parses_the_none_escape() {
        let answer = parse(&reply(r#"{"action":"none","params":{"agent":null}}"#)).expect("parses");
        assert!(answer.is_no_match());
    }

    #[test]
    fn voice_openai_reads_an_answer_a_server_fenced_anyway() {
        // Under the nested envelope the content is grammar-enforced and this
        // does not arise. It arises on a server that took the envelope and did
        // not enforce it, which is a real shape — and a fenced but correct
        // answer is not a reason to show a failure sentence.
        let answer = parse(&reply(
            "```json\n{\"action\":\"open_overview\",\"params\":{\"agent\":null}}\n```",
        ))
        .expect("parses");
        assert_eq!(answer.action, "open_overview");
    }

    #[test]
    fn voice_openai_keeps_an_action_outside_the_table() {
        // Not this function's refusal to make — `handle_utterance` turns it
        // into UnknownAction, which says something different.
        let answer = parse(&reply(r#"{"action":"launch_missiles","params":{}}"#)).expect("parses");
        assert_eq!(answer.action, "launch_missiles");
    }

    #[test]
    fn voice_openai_reports_a_refusal_as_its_own_failure() {
        let payload = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": { "role": "assistant", "content": null, "refusal": "I can't help with that." },
            }],
        });
        let error = parse(&payload).expect_err("fails");
        assert!(error.detail().contains("declined"), "{error}");
    }

    /// Scenario: the reply comes back `finish_reason: "length"`. The failure
    /// sentence names the ceiling that cut it off and the settings row that
    /// changes it.
    ///
    /// **The sentence used to name neither**, and was honest about it: the
    /// ceiling was a `const`, so there was nothing to point at. It is a
    /// settings field now, which makes *"cut off before it finished"* a
    /// withheld remedy rather than a complete answer. Naming the CURRENT value
    /// is the half that carries information — it is what tells the user whether
    /// raising it is plausible or whether the model is looping.
    #[test]
    fn voice_openai_reports_an_answer_cut_off_at_the_ceiling() {
        let payload = json!({
            "choices": [{
                "finish_reason": "length",
                "message": { "role": "assistant", "content": "{\"action\":\"open_ag" },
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

        // The number is the CONFIGURED one, not a constant this file owns —
        // which is the whole difference between a remedy and a restatement.
        let error = parse_response(&payload, TokenCeiling::parse(512).expect("in range"))
            .expect_err("fails");
        assert!(error.detail().contains("512-token ceiling"), "{error}");
        assert!(error.detail().contains("Max tokens"), "{error}");
    }

    #[test]
    fn voice_openai_reports_a_reply_with_no_content() {
        let payload = json!({ "choices": [] });
        let error = parse(&payload).expect_err("fails");
        assert!(
            error.detail().contains("without picking an action"),
            "{error}"
        );
    }

    #[test]
    fn voice_openai_reports_unreadable_content() {
        let error = parse(&reply("I think you want the tester.")).expect_err("fails");
        assert!(error.detail().contains("could not read"), "{error}");
        let error = parse(&reply(r#"{"action":7}"#)).expect_err("fails");
        assert!(error.detail().contains("could not read"), "{error}");
    }
}
