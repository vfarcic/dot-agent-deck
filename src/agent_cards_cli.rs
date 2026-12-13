//! PRD #2374: the `dot-agent-deck card` command group — `publish`, `list`,
//! `catalog` and `act`.
//!
//! `publish` runs inside an agent's pane and sends its report over the hook
//! socket, authenticated by the pane's hook capability token, and only after
//! the daemon confirms on the same connection that it stores cards. The other
//! three use the attach socket through [`DaemonClient`], which withholds each
//! request from a daemon that does not advertise
//! [`crate::daemon_protocol::CAP_AGENT_CARDS`].
//!
//! Exit codes, shared by all four: 0 done; 1 refused, invalid input or failed
//! (the message names a stable `[code]`); 2 the running daemon does not
//! support agent cards; 3 no deck daemon is running.

use std::io::Read;

use crate::agent_cards::{
    AgentReport, CODE_REPORT_INVALID, CODE_REPORT_TOO_LARGE, MAX_REPORT_BYTES, ReportAction,
    ReportError, ReportField, ReportStatus, split_key,
};
use crate::card_catalog::{FieldType, ResolvedCatalog};
use crate::close_cli::{EXIT_DAEMON_TOO_OLD, EXIT_OK, EXIT_REFUSED, EXIT_UNREACHABLE};
use crate::daemon_client::{ClientError, DaemonClient, GatedQuery};
use crate::roles_cli::CliOutput;

/// The code a refusal names when no deck daemon is running.
pub const CODE_NO_DAEMON: &str = "no_daemon";
/// The code a refusal names when the running daemon does not support cards.
pub const CODE_UNSUPPORTED: &str = "unsupported";
/// `card publish` outside a deck pane.
pub const CODE_NOT_IN_PANE: &str = "not_in_pane";
/// `card act` from an agent's pane.
pub const CODE_AGENT_CALLER: &str = "agent_caller";
/// The daemon took the request and its answer never arrived.
pub const CODE_UNCONFIRMED: &str = "unconfirmed";

fn error(sentence: impl std::fmt::Display, code: &str, exit: u8) -> CliOutput {
    CliOutput {
        stdout: String::new(),
        stderr: format!("Error: {sentence} [{code}]\n"),
        code: exit,
    }
}

fn ok(stdout: String) -> CliOutput {
    CliOutput {
        stdout,
        stderr: String::new(),
        code: EXIT_OK,
    }
}

fn no_daemon() -> CliOutput {
    error(
        "no deck daemon is running.",
        CODE_NO_DAEMON,
        EXIT_UNREACHABLE,
    )
}

fn unsupported(what: &str) -> CliOutput {
    error(
        format!("the running deck daemon does not support agent cards; upgrade it to {what}."),
        CODE_UNSUPPORTED,
        EXIT_DAEMON_TOO_OLD,
    )
}

/// Whether a client error means nothing answered at the attach socket.
fn is_unreachable(e: &ClientError) -> bool {
    match e {
        ClientError::SocketMissing(_) => true,
        ClientError::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::NotFound
                | std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::AddrNotAvailable
        ),
        _ => false,
    }
}

fn client_error(e: ClientError) -> CliOutput {
    if is_unreachable(&e) {
        return no_daemon();
    }
    error(
        format!("the deck daemon could not answer: {e}"),
        "failed",
        EXIT_REFUSED,
    )
}

// ---------------------------------------------------------------------------
// publish
// ---------------------------------------------------------------------------

/// The input format of `card publish --file`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportFormat {
    Json,
    Toml,
}

impl ReportFormat {
    pub fn parse(raw: &str) -> Option<ReportFormat> {
        match raw {
            "json" => Some(ReportFormat::Json),
            "toml" => Some(ReportFormat::Toml),
            _ => None,
        }
    }
}

/// `card publish`'s arguments, as clap parsed them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishArgs {
    pub file: Option<String>,
    pub format: Option<ReportFormat>,
    pub status: Option<String>,
    pub summary: Option<String>,
    pub fields: Vec<String>,
    pub actions: Vec<String>,
    pub clear: bool,
    pub json: bool,
}

/// The format of `--file`: `--format` wins, else a `.toml` extension is TOML
/// and everything else (stdin included) JSON.
pub fn format_of(path: &str, format: Option<ReportFormat>) -> ReportFormat {
    format.unwrap_or_else(|| {
        if path != "-"
            && std::path::Path::new(path)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
        {
            ReportFormat::Toml
        } else {
            ReportFormat::Json
        }
    })
}

/// Build the report `card publish` sends from its arguments, reading
/// `--file` (or stdin for `-`), and check what does not depend on a catalog.
/// Which names are catalog entries, and so what their values must be, is the
/// daemon's to decide against the catalog it resolves cards with (product
/// decision (b)): `catalog` is that daemon's catalog when it could be read,
/// and is used only to type `--field NAME=VALUE` values.
pub fn build_report(
    args: &PublishArgs,
    catalog: Option<&ResolvedCatalog>,
    stdin: impl Read,
) -> Result<AgentReport, ReportError> {
    let report = if args.clear {
        AgentReport::default()
    } else if let Some(path) = &args.file {
        let raw = crate::bounded_read::read_task_input(path, stdin).map_err(|e| ReportError {
            code: CODE_REPORT_INVALID,
            message: e,
        })?;
        if raw.len() > MAX_REPORT_BYTES {
            return Err(ReportError {
                code: CODE_REPORT_TOO_LARGE,
                message: format!("the report is larger than {MAX_REPORT_BYTES} bytes"),
            });
        }
        match format_of(path, args.format) {
            ReportFormat::Json => AgentReport::parse_json(&raw)?,
            ReportFormat::Toml => AgentReport::parse_toml(&raw)?,
        }
    } else {
        report_from_flags(args, catalog)?
    };
    report.validate_schema()?;
    Ok(report)
}

fn invalid(message: impl Into<String>) -> ReportError {
    ReportError {
        code: CODE_REPORT_INVALID,
        message: message.into(),
    }
}

fn report_from_flags(
    args: &PublishArgs,
    catalog: Option<&ResolvedCatalog>,
) -> Result<AgentReport, ReportError> {
    let status = match &args.status {
        None => None,
        Some(raw) => Some(ReportStatus::parse(raw).ok_or_else(|| {
            invalid(format!(
                "status {raw:?} is not one of working, waiting, done, failed"
            ))
        })?),
    };
    let mut fields = Vec::new();
    for raw in &args.fields {
        let Some((name, value)) = raw.split_once('=') else {
            return Err(invalid(format!("--field {raw:?} is not NAME=VALUE")));
        };
        let field_type = catalog.and_then(|c| c.field(name)).map(|f| f.field_type);
        let value = match field_type {
            Some(FieldType::Number) => {
                let n: f64 = value
                    .trim()
                    .parse()
                    .map_err(|_| invalid(format!("field {name:?} must be a number")))?;
                serde_json::Number::from_f64(n)
                    .map(serde_json::Value::Number)
                    .ok_or_else(|| invalid(format!("field {name:?} must be a finite number")))?
            }
            Some(FieldType::Boolean) => match value {
                "true" => serde_json::Value::Bool(true),
                "false" => serde_json::Value::Bool(false),
                _ => return Err(invalid(format!("field {name:?} must be true or false"))),
            },
            Some(FieldType::List) => {
                return Err(invalid(format!(
                    "field {name:?} is a list; publish it with --file"
                )));
            }
            _ => serde_json::Value::String(value.to_string()),
        };
        fields.push(ReportField {
            name: name.to_string(),
            value,
            field_type: None,
            label: None,
        });
    }
    let actions = args
        .actions
        .iter()
        .map(|name| ReportAction {
            name: name.clone(),
            label: None,
            prompt: None,
            confirm: None,
        })
        .collect();
    Ok(AgentReport {
        status,
        summary: args.summary.clone(),
        fields,
        questions: Vec::new(),
        actions,
    })
}

/// The pane identity `card publish` sends with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneIdentity {
    pub pane_id: String,
    pub agent_id: Option<String>,
    pub token: Option<String>,
}

/// The pane identity from this process's environment, `None` outside a deck
/// pane.
pub fn pane_identity() -> Option<PaneIdentity> {
    let read = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    Some(PaneIdentity {
        pane_id: read(crate::agent_pty::DOT_AGENT_DECK_PANE_ID)?,
        agent_id: read(crate::agent_pty::DOT_AGENT_DECK_AGENT_ID),
        token: crate::hook_provenance::token_from_env(),
    })
}

/// What `card publish` prints and exits with for the gated send's outcome.
pub fn publish_output(sent: crate::hook::Gated, json: bool) -> CliOutput {
    use crate::hook::Gated;
    let line = match sent {
        Gated::NotConfirmed {
            refusal: Some((code, message)),
            ..
        } => {
            return error(
                format!("the daemon did not accept this card: {message}"),
                &code,
                EXIT_REFUSED,
            );
        }
        Gated::NotConfirmed { why, .. } if why == crate::hook::GATED_NO_DAEMON => {
            return no_daemon();
        }
        Gated::NotConfirmed { .. } => {
            return unsupported("publish a card");
        }
        Gated::Unconfirmed(why) => {
            return error(
                format!("the deck daemon did not confirm this card was published ({why})"),
                CODE_UNCONFIRMED,
                EXIT_REFUSED,
            );
        }
        Gated::Reply(line) => line,
    };
    let Ok(reply) = serde_json::from_str::<crate::event::CardPublishReply>(line.trim()) else {
        return error(
            "the deck daemon's answer could not be read",
            CODE_UNCONFIRMED,
            EXIT_REFUSED,
        );
    };
    if !reply.accepted {
        let code = reply.code.unwrap_or_else(|| "refused".to_string());
        let message = reply.message.unwrap_or_default();
        let sentence = if code == CODE_REPORT_INVALID || code == CODE_REPORT_TOO_LARGE {
            format!("this card was not published: {message}")
        } else {
            format!("the daemon did not accept this card: {message}")
        };
        return error(sentence, &code, EXIT_REFUSED);
    }
    let revision = reply.revision.unwrap_or_default();
    if json {
        let body = serde_json::json!({
            "key": reply.key.unwrap_or_default(),
            "revision": revision,
        });
        ok(format!("{body}\n"))
    } else {
        ok(format!("Card published (revision {revision}).\n"))
    }
}

/// `card publish`. `daemon_catalog` asks the running daemon for the catalog
/// it resolves cards with; it is called only when `--field` flags need their
/// values typed, and answers `None` when the daemon could not say, when every
/// value is sent as text and the daemon's own check decides.
pub fn run_publish(
    args: &PublishArgs,
    daemon_catalog: impl FnOnce() -> Option<ResolvedCatalog>,
) -> CliOutput {
    let Some(identity) = pane_identity() else {
        return error(
            "card publish runs inside a dot-agent-deck pane; DOT_AGENT_DECK_PANE_ID is not set.",
            CODE_NOT_IN_PANE,
            EXIT_REFUSED,
        );
    };
    let catalog = (args.file.is_none() && !args.clear && !args.fields.is_empty())
        .then(daemon_catalog)
        .flatten();
    let report = match build_report(args, catalog.as_ref(), std::io::stdin()) {
        Ok(report) => report,
        Err(e) => {
            return error(
                format!("this card was not published: {}", e.message),
                e.code,
                EXIT_REFUSED,
            );
        }
    };
    let request = crate::event::CardPublishRequest {
        pane_id: identity.pane_id,
        agent_id: identity.agent_id,
        token: identity.token,
        report,
        timestamp: chrono::Utc::now(),
    };
    publish_output(crate::hook::send_card_publish(&request), args.json)
}

// ---------------------------------------------------------------------------
// list / catalog
// ---------------------------------------------------------------------------

/// `card list`: every live entry, as pretty-printed JSON.
pub async fn run_list(client: &DaemonClient) -> CliOutput {
    match client.list_agent_cards().await {
        Ok(GatedQuery::Answered(list)) => match serde_json::to_string_pretty(&list) {
            Ok(json) => ok(format!("{json}\n")),
            Err(e) => error(
                format!("the list could not be printed: {e}"),
                "failed",
                EXIT_REFUSED,
            ),
        },
        Ok(GatedQuery::Unsupported) => unsupported("list cards"),
        Err(e) => client_error(e),
    }
}

/// `card catalog`: the dispatch text block (or, with `json`, the resolved
/// catalog). Catalog errors are warnings and do not change the exit code.
pub async fn run_catalog(client: &DaemonClient, json: bool) -> CliOutput {
    match client.agent_card_catalog().await {
        Ok(GatedQuery::Answered(catalog)) => {
            if json {
                return match serde_json::to_string_pretty(&catalog) {
                    Ok(text) => ok(format!("{text}\n")),
                    Err(e) => error(
                        format!("the catalog could not be printed: {e}"),
                        "failed",
                        EXIT_REFUSED,
                    ),
                };
            }
            let bin = crate::platform::paths::binary_name();
            CliOutput {
                stdout: crate::card_catalog::dispatch_text(&catalog, &bin),
                stderr: catalog
                    .errors
                    .iter()
                    .map(|e| format!("warning: catalog: {e}\n"))
                    .collect(),
                code: EXIT_OK,
            }
        }
        Ok(GatedQuery::Unsupported) => unsupported("print the card catalog"),
        Err(e) => client_error(e),
    }
}

// ---------------------------------------------------------------------------
// act
// ---------------------------------------------------------------------------

/// `card act`'s arguments, as clap parsed them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActArgs {
    pub entry: String,
    pub action: String,
    /// The action's `token` from `card list`.
    pub token: String,
    /// The list's `instance_id`: the daemon process that listed the card.
    pub instance: String,
    pub confirm: bool,
    pub text: Option<String>,
    pub text_file: Option<String>,
    pub json: bool,
}

/// A fresh random request id.
pub fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes[..16].copy_from_slice(&nanos.to_le_bytes());
    }
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("card-{hex}")
}

/// What `card act` prints for the daemon's result.
pub fn act_output(result: &crate::agent_cards::CardActionResult, json: bool) -> CliOutput {
    if result.is_refused() {
        let code = result.code.as_deref().unwrap_or("refused");
        let message = result.message.as_deref().unwrap_or("refused");
        if json {
            let body = serde_json::to_string(result).unwrap_or_default();
            return CliOutput {
                stdout: format!("{body}\n"),
                stderr: format!("Error: {message} [{code}]\n"),
                code: EXIT_REFUSED,
            };
        }
        return error(message, code, EXIT_REFUSED);
    }
    if json {
        return ok(format!(
            "{}\n",
            serde_json::to_string(result).unwrap_or_default()
        ));
    }
    let name = result.message.as_deref().unwrap_or("the agent");
    match result.outcome.as_str() {
        "sent" => ok(format!(
            "Sent to {name}: message {} (queued).\n",
            result.message_id.as_deref().unwrap_or("?")
        )),
        "closed" => match &result.kept_worktree {
            Some(path) => ok(format!("Closed {name}, kept its worktree at {path}.\n")),
            None => ok(format!("Closed {name}.\n")),
        },
        other => ok(format!("{other}\n")),
    }
}

/// `card act`. `in_pane` is whether this process runs in an agent's pane.
pub async fn run_act(
    client: &DaemonClient,
    args: &ActArgs,
    in_pane: bool,
    stdin: impl Read,
) -> CliOutput {
    if in_pane {
        return error(
            "card act runs from the user's shell, not from an agent's pane.",
            CODE_AGENT_CALLER,
            EXIT_REFUSED,
        );
    }
    let Some((pane_id, agent_id)) = split_key(&args.entry) else {
        return error(
            format!("there is no card {}", args.entry),
            crate::agent_cards::CODE_UNKNOWN_ENTRY,
            EXIT_REFUSED,
        );
    };
    let text = match (&args.text, &args.text_file) {
        (Some(text), _) => Some(text.clone()),
        (None, Some(path)) => match crate::bounded_read::read_task_input(path, stdin) {
            Ok(text) => Some(text),
            Err(e) => return error(e, crate::agent_cards::CODE_TEXT_REQUIRED, EXIT_REFUSED),
        },
        (None, None) => None,
    };
    let request_id = new_request_id();
    let target = crate::agent_cards::CardActionTarget {
        instance_id: args.instance.clone(),
        pane_id: pane_id.to_string(),
        agent_id: agent_id.to_string(),
        action_id: args.action.clone(),
        action_token: args.token.clone(),
    };
    // Issue #2620: a press goes the typed way when the daemon offers it; an
    // older daemon, and an action that sends no text (close, open), take
    // the inbox verb as before.
    let typed = crate::typed_delivery::TypedPressRequest {
        request_id: request_id.clone(),
        press: crate::typed_delivery::PressSource::CardAction {
            pane_id: target.pane_id.clone(),
            agent_id: target.agent_id.clone(),
            action_id: target.action_id.clone(),
            action_token: target.action_token.clone(),
            instance_id: target.instance_id.clone(),
            confirm: args.confirm,
            text: text.clone(),
        },
    };
    match client.typed_press(&typed).await {
        Ok(GatedQuery::Answered(result)) if !crate::typed_delivery::sends_no_text(&result) => {
            return typed_act_output(&result, args.json);
        }
        Ok(_) => {}
        Err(e) => return act_error(client, e),
    }
    match client
        .invoke_card_action(&target, &request_id, args.confirm, text.as_deref())
        .await
    {
        Ok(GatedQuery::Answered(result)) => act_output(&result, args.json),
        Ok(GatedQuery::Unsupported) => unsupported("act on cards"),
        Err(e) => act_error(client, e),
    }
}

/// What `card act` prints for an error reaching the daemon.
fn act_error(_client: &DaemonClient, e: ClientError) -> CliOutput {
    match e {
        ClientError::DaemonRestarted | ClientError::DaemonUnnamed => error(
            "the deck's daemon was restarted after this card was read; list the cards again",
            crate::agent_cards::CODE_DAEMON_REPLACED,
            EXIT_REFUSED,
        ),
        // Issue #2490 review (Qodo 2): the request was sent and its answer
        // was lost, so whether the action ran is not known.
        ClientError::Unanswered(why) => error(
            format!(
                "the deck daemon did not confirm this action ({why}); it may have been carried out, so check the agent before acting again"
            ),
            CODE_UNCONFIRMED,
            EXIT_REFUSED,
        ),
        e => client_error(e),
    }
}

/// Issue #2620 (ruling 1): why a press went to the agent's inbox, and what
/// the user can do about it, in the desktop's words
/// (`desktop/src/lib/typedDelivery.ts`, `inboxReasonWords`); `None` for a
/// reason this build does not know.
pub fn inbox_reason_words(reason: crate::typed_delivery::InboxReason) -> Option<&'static str> {
    use crate::typed_delivery::InboxReason;
    Some(match reason {
        InboxReason::IntegrationOutdated => {
            "this agent was started with the deck's OpenCode plugin or Pi extension from an earlier release. Restart it from the deck to update it; for OpenCode, run dot-agent-deck hooks install --agent opencode first if its presses still go to its inbox after the restart"
        }
        InboxReason::IntegrationNotConnected => {
            "the deck's OpenCode plugin or Pi extension in this agent is not connected to the deck. Restart it from the deck if this keeps happening"
        }
        InboxReason::NoInputSignal => {
            "the deck can't see whether this agent's input box is empty, so it can't type into it"
        }
        InboxReason::ScreenNotRecognised => {
            "the deck doesn't recognise this agent's screen, so it can't type into it"
        }
        InboxReason::CannotCheckInput => {
            "the deck couldn't check that this agent's input box was empty for two minutes, so it sent it to its inbox instead of typing it"
        }
        InboxReason::Unknown => return None,
    })
}

/// Issue #2620: what `card act` prints for the typed verb's answer.
///
/// PR #2639 review (Greptile): stdout keeps the inbox verb's contract on
/// every route, so a script that read `card act` before reads it the same
/// way. Plain output's line is `Sent to <name>: message <id> (queued).` and
/// `--json` carries the inbox verb's keys (`request_id`, `outcome: "sent"`,
/// `message_id`, `message`, `entry_revision`) through
/// [`crate::typed_delivery::typed_card_result`], the answer the desktop reads
/// too. On the typed and the native route `--json` adds what only the typed
/// verb knows as new keys (`delivery_id`, `route`, `state`, `wait_reason`,
/// `fail_reason`, `typed_text`); a press posted to the inbox prints exactly
/// the inbox verb's answer. Plain output says on stderr which way the press
/// went. On the typed and the native route the id is the
/// delivery's (`t-…`), which the card's delivery history lists the press
/// under, not an inbox message's: such a press is not in the agent's inbox.
/// A refusal carries the card path's own code where it has one.
pub fn typed_act_output(result: &crate::typed_delivery::TypedPressResult, json: bool) -> CliOutput {
    use crate::typed_delivery::{OUTCOME_REFUSED, Route};
    let card = crate::typed_delivery::typed_card_result(result);
    if result.outcome == OUTCOME_REFUSED {
        return act_output(&card, json);
    }
    let typed_route = matches!(result.route, Some(Route::Typed | Route::Native));
    if json && !typed_route {
        return act_output(&card, true);
    }
    if json {
        let mut body = serde_json::to_value(&card).unwrap_or_default();
        if let (Some(body), Ok(serde_json::Value::Object(typed))) =
            (body.as_object_mut(), serde_json::to_value(result))
        {
            for key in [
                "delivery_id",
                "route",
                "state",
                "wait_reason",
                "fail_reason",
                "typed_text",
            ] {
                if let Some(value) = typed.get(key) {
                    body.insert(key.to_string(), value.clone());
                }
            }
        }
        return ok(format!("{body}\n"));
    }
    let mut out = act_output(&card, false);
    let name = result.message.as_deref().unwrap_or("the agent");
    let word = |value: Option<serde_json::Value>| {
        value
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    };
    let state = match (result.state, result.wait_reason) {
        (Some(state), Some(reason)) => format!(
            "{}: {}",
            word(serde_json::to_value(state).ok()),
            word(serde_json::to_value(reason).ok())
        ),
        (Some(state), None) => word(serde_json::to_value(state).ok()),
        _ => "waiting".into(),
    };
    match result.route {
        Some(Route::Typed) => out.stderr.push_str(&format!(
            "It will be typed into {name}'s input box once it is idle and empty ({state}).\n"
        )),
        Some(Route::Native) => out.stderr.push_str(&format!(
            "It will be sent to {name} as your message once it is idle ({state}).\n"
        )),
        // Ruling 1: say why it went to the inbox, as the desktop does.
        _ => {
            if let Some(why) = result.inbox_reason.and_then(inbox_reason_words) {
                out.stderr
                    .push_str(&format!("It went to its inbox: {why}.\n"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card_catalog::resolve;

    /// A deck that answers every `Hello` as process `a` with this build's
    /// capabilities, and reads an `invoke-card-action` or a `typed-press`
    /// and closes the connection without answering it. Answers how many it
    /// read.
    #[cfg(unix)]
    async fn deck_that_drops_card_actions(
        socket: std::path::PathBuf,
    ) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        use crate::daemon_protocol::{AttachResponse, PROTOCOL_VERSION, read_frame, write_resp};
        let listener = tokio::net::UnixListener::bind(&socket).expect("bind the fake deck");
        let read = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = std::sync::Arc::clone(&read);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let counted = std::sync::Arc::clone(&counted);
                tokio::spawn(async move {
                    while let Ok(Some((_, payload))) = read_frame(&mut stream).await {
                        let request: serde_json::Value =
                            serde_json::from_slice(&payload).unwrap_or_default();
                        let reply = match request["op"].as_str().unwrap_or_default() {
                            "hello" => {
                                let mut hello =
                                    AttachResponse::hello(PROTOCOL_VERSION).with_capabilities();
                                hello.instance_id = Some("a".into());
                                hello.build_version = Some(crate::build_id::local_build_id());
                                hello
                            }
                            // Issue #2620: `card act` sends the typed verb
                            // first; its answer is lost the same way.
                            "invoke-card-action" | "typed-press" => {
                                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                return;
                            }
                            _ => AttachResponse::ok(),
                        };
                        if write_resp(&mut stream, &reply).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        read
    }

    #[cfg(unix)]
    fn act_args(text: Option<String>) -> ActArgs {
        ActArgs {
            entry: "pane-1/1".into(),
            action: "go".into(),
            token: "token".into(),
            instance: "a".into(),
            text,
            ..ActArgs::default()
        }
    }

    /// Issue #2490 review (Qodo 2): `card act` whose request the daemon read
    /// and never answered says the action may have been carried out, with
    /// the stable `unconfirmed` code rather than `failed`, and sends it once.
    #[cfg(unix)]
    #[tokio::test]
    async fn agent_cards_145_card_act_whose_answer_is_lost_is_unconfirmed_not_failed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("s");
        let read = deck_that_drops_card_actions(socket.clone()).await;
        let client = DaemonClient::new(socket);
        let out = run_act(&client, &act_args(None), false, std::io::empty()).await;
        assert_eq!(out.code, EXIT_REFUSED, "{out:?}");
        assert!(
            out.stderr.ends_with(&format!("[{CODE_UNCONFIRMED}]\n")),
            "{}",
            out.stderr
        );
        assert!(
            out.stderr.contains("may have been carried out"),
            "{}",
            out.stderr
        );
        assert_eq!(read.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Issue #2490 review (Qodo 1): a `card act` whose text is too large to
    /// be framed is refused as not sent, not as unconfirmed, and the deck
    /// reads no `invoke-card-action`.
    #[cfg(unix)]
    #[tokio::test]
    async fn agent_cards_145_card_act_too_large_to_frame_is_not_sent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket = dir.path().join("s");
        let read = deck_that_drops_card_actions(socket.clone()).await;
        let client = DaemonClient::new(socket);
        let text = "x".repeat(crate::daemon_protocol::MAX_FRAME_LEN + 1);
        let out = run_act(&client, &act_args(Some(text)), false, std::io::empty()).await;
        assert_eq!(out.code, EXIT_REFUSED, "{out:?}");
        assert!(out.stderr.contains("nothing was sent"), "{}", out.stderr);
        assert!(!out.stderr.contains(CODE_UNCONFIRMED), "{}", out.stderr);
        assert_eq!(read.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    /// Scenario: `card act` presses an action that the deck posts to the agent's inbox because the agent's OpenCode plugin is from an earlier release. Its standard output is the inbox verb's one line saying it was sent, and its standard error says why it went to the inbox and how to update the integration; the JSON output stays the inbox verb's answer (issue #2620, ruling 1).
    #[test]
    fn typed_delivery_card_act_says_why_a_press_went_to_the_inbox() {
        use crate::typed_delivery::{InboxReason, OUTCOME_ACCEPTED, Route, TypedPressResult};
        let result = TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_ACCEPTED.into(),
            delivery_id: Some("m-1".into()),
            route: Some(Route::Inbox),
            inbox_reason: Some(InboxReason::IntegrationOutdated),
            message: Some("coder".into()),
            ..TypedPressResult::default()
        };
        let text = typed_act_output(&result, false);
        assert_eq!(text.code, 0);
        assert_eq!(text.stdout, "Sent to coder: message m-1 (queued).\n");
        assert!(text.stderr.contains("It went to its inbox: this agent was started with the deck's OpenCode plugin or Pi extension from an earlier release."));
        assert!(
            text.stderr
                .contains("dot-agent-deck hooks install --agent opencode")
        );
        let json = typed_act_output(&result, true);
        assert!(!json.stdout.contains("inbox_reason"));
        let unknown = TypedPressResult {
            inbox_reason: Some(InboxReason::Unknown),
            ..result
        };
        assert_eq!(
            typed_act_output(&unknown, false).stdout,
            "Sent to coder: message m-1 (queued).\n"
        );
    }

    /// Scenario: `card act` presses an action the deck types into the agent's input box, then one it hands to the agent's integration as the user's message, then one it posts to the agent's inbox. Standard output is the line it always printed, `Sent to <name>: message <id> (queued).`, for each, and standard error says which way the press went; the JSON output keeps the inbox verb's keys and values (`outcome: "sent"`, `message_id`) and, on the typed and native routes, adds `delivery_id`, `route` and `state` (PR #2639 review). A refusal prints the inbox verb's refusal.
    #[test]
    fn typed_delivery_card_act_keeps_its_stdout_on_every_route() {
        use crate::typed_delivery::{
            InboxReason, OUTCOME_ACCEPTED, Route, TypedPressResult, TypedState, WaitReason,
        };
        let typed = TypedPressResult {
            request_id: "r".into(),
            outcome: OUTCOME_ACCEPTED.into(),
            delivery_id: Some("t-1".into()),
            route: Some(Route::Typed),
            state: Some(TypedState::Waiting),
            wait_reason: Some(WaitReason::AgentBusy),
            typed_text: Some("Merge it".into()),
            message: Some("coder".into()),
            entry_revision: Some(4),
            ..TypedPressResult::default()
        };
        let native = TypedPressResult {
            route: Some(Route::Native),
            wait_reason: None,
            ..typed.clone()
        };
        let inbox = TypedPressResult {
            delivery_id: Some("m-1".into()),
            route: Some(Route::Inbox),
            state: None,
            wait_reason: None,
            typed_text: None,
            inbox_reason: Some(InboxReason::NoInputSignal),
            ..typed.clone()
        };
        for (result, id, said) in [
            (
                &typed,
                "t-1",
                "It will be typed into coder's input box once it is idle and empty (waiting: agent_busy).\n",
            ),
            (
                &native,
                "t-1",
                "It will be sent to coder as your message once it is idle (waiting).\n",
            ),
            (
                &inbox,
                "m-1",
                "It went to its inbox: the deck can't see whether this agent's input box is empty, so it can't type into it.\n",
            ),
        ] {
            let plain = typed_act_output(result, false);
            assert_eq!(plain.code, 0, "{plain:?}");
            assert_eq!(
                plain.stdout,
                format!("Sent to coder: message {id} (queued).\n")
            );
            assert_eq!(plain.stderr, said);
            let json = typed_act_output(result, true);
            assert_eq!(json.code, 0, "{json:?}");
            assert!(json.stderr.is_empty(), "{json:?}");
            let body: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
            assert_eq!(body["request_id"], "r", "{body}");
            assert_eq!(body["outcome"], "sent", "{body}");
            assert_eq!(body["message_id"], id, "{body}");
            assert_eq!(body["message"], "coder", "{body}");
            assert_eq!(body["entry_revision"], 4, "{body}");
            if result.route == Some(Route::Inbox) {
                let legacy =
                    serde_json::to_value(crate::typed_delivery::typed_card_result(result)).unwrap();
                assert_eq!(body, legacy, "the inbox verb's answer, exactly");
            } else {
                assert_eq!(body["delivery_id"], "t-1", "{body}");
                assert_eq!(body["route"], serde_json::to_value(result.route).unwrap());
                assert_eq!(body["state"], "waiting", "{body}");
                assert_eq!(body["typed_text"], "Merge it", "{body}");
            }
        }
        let refused = TypedPressResult {
            request_id: "r".into(),
            outcome: crate::typed_delivery::OUTCOME_REFUSED.into(),
            code: Some(crate::typed_delivery::CODE_CARD_REFUSED.into()),
            message: Some("stale_entry: the card changed".into()),
            ..TypedPressResult::default()
        };
        let plain = typed_act_output(&refused, false);
        assert_eq!(plain.code, EXIT_REFUSED);
        assert!(plain.stdout.is_empty(), "{plain:?}");
        assert!(plain.stderr.contains("[stale_entry]"), "{plain:?}");
        let json = typed_act_output(&refused, true);
        let body: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(body["outcome"], "refused", "{body}");
        assert_eq!(body["code"], "stale_entry", "{body}");
    }

    #[test]
    fn flags_build_a_typed_report() {
        let catalog = resolve(Some(
            "[[catalog.fields]]\nname = \"build-time\"\ndescription = \"d\"\ntype = \"number\"\n",
        ));
        let args = PublishArgs {
            status: Some("waiting".into()),
            summary: Some("s".into()),
            fields: vec!["progress=a=b".into(), "build-time=42".into()],
            actions: vec!["merge".into()],
            ..PublishArgs::default()
        };
        let report = build_report(&args, Some(&catalog), std::io::empty()).unwrap();
        assert_eq!(report.status, Some(ReportStatus::Waiting));
        assert_eq!(report.fields[0].value, serde_json::json!("a=b"));
        assert_eq!(report.fields[1].value, serde_json::json!(42.0));
        assert_eq!(report.actions[0].name, "merge");
        let list = PublishArgs {
            fields: vec!["links=x".into()],
            ..PublishArgs::default()
        };
        assert!(build_report(&list, Some(&catalog), std::io::empty()).is_err());
        let clear = PublishArgs {
            clear: true,
            ..PublishArgs::default()
        };
        assert_eq!(
            build_report(&clear, Some(&catalog), std::io::empty()).unwrap(),
            AgentReport::default()
        );
    }

    /// Product decision (b): catalog membership is the daemon's to decide.
    /// The CLI sends a suggestion of a name its own environment does not
    /// know, a catalog-only suggestion with no label, and a report-typed
    /// field, refusing only what no catalog could accept.
    #[test]
    fn the_cli_leaves_catalog_membership_to_the_daemon() {
        let flags = PublishArgs {
            fields: vec!["build-time=42".into()],
            actions: vec!["ship".into(), "zap".into()],
            ..PublishArgs::default()
        };
        let report = build_report(&flags, None, std::io::empty()).unwrap();
        assert_eq!(report.fields[0].value, serde_json::json!("42"));
        assert_eq!(report.actions.len(), 2);
        let file = PublishArgs {
            file: Some("-".into()),
            ..PublishArgs::default()
        };
        let raw = r#"{"fields": [{"name": "risk", "value": 3}], "actions": [{"name": "deploy"}]}"#;
        assert!(build_report(&file, None, raw.as_bytes()).is_ok());
        let confirm =
            r#"{"actions": [{"name": "zap", "label": "Zap", "prompt": "p", "confirm": true}]}"#;
        assert_eq!(
            build_report(&file, None, confirm.as_bytes())
                .unwrap_err()
                .code,
            CODE_REPORT_INVALID
        );
        let reserved = r#"{"actions": [{"name": "close"}]}"#;
        assert!(build_report(&file, None, reserved.as_bytes()).is_err());
    }

    #[test]
    fn stdin_reads_json_unless_toml_is_asked() {
        let args = PublishArgs {
            file: Some("-".into()),
            ..PublishArgs::default()
        };
        let report = build_report(&args, None, r#"{"summary": "hi"}"#.as_bytes()).unwrap();
        assert_eq!(report.summary.as_deref(), Some("hi"));
        let args = PublishArgs {
            file: Some("-".into()),
            format: Some(ReportFormat::Toml),
            ..PublishArgs::default()
        };
        let report = build_report(&args, None, "summary = \"hi\"\n".as_bytes()).unwrap();
        assert_eq!(report.summary.as_deref(), Some("hi"));
        assert_eq!(format_of("r.toml", None), ReportFormat::Toml);
        assert_eq!(format_of("r.json", None), ReportFormat::Json);
        assert_eq!(
            format_of("r.toml", Some(ReportFormat::Json)),
            ReportFormat::Json
        );
    }

    #[test]
    fn publish_outcomes_map_to_exit_codes() {
        use crate::hook::Gated;
        let none = publish_output(
            Gated::NotConfirmed {
                refusal: None,
                why: crate::hook::GATED_NO_DAEMON,
            },
            false,
        );
        assert_eq!(none.code, EXIT_UNREACHABLE);
        assert_eq!(
            none.stderr,
            "Error: no deck daemon is running. [no_daemon]\n"
        );
        let old = publish_output(
            Gated::NotConfirmed {
                refusal: None,
                why: "the daemon did not confirm the verb",
            },
            false,
        );
        assert_eq!(old.code, EXIT_DAEMON_TOO_OLD);
        assert!(old.stderr.ends_with("[unsupported]\n"));
        let refused = publish_output(
            Gated::NotConfirmed {
                refusal: Some(("missing_token".into(), "refused: x".into())),
                why: "",
            },
            false,
        );
        assert_eq!(refused.code, EXIT_REFUSED);
        assert_eq!(
            refused.stderr,
            "Error: the daemon did not accept this card: refused: x [missing_token]\n"
        );
        let accepted = publish_output(
            Gated::Reply(r#"{"accepted":true,"key":"p/1","revision":7}"#.into()),
            false,
        );
        assert_eq!(accepted.stdout, "Card published (revision 7).\n");
        let json = publish_output(
            Gated::Reply(r#"{"accepted":true,"key":"p/1","revision":7}"#.into()),
            true,
        );
        assert_eq!(json.stdout, "{\"key\":\"p/1\",\"revision\":7}\n");
        let invalid = publish_output(
            Gated::Reply(r#"{"accepted":false,"code":"report_invalid","message":"m"}"#.into()),
            false,
        );
        assert_eq!(
            invalid.stderr,
            "Error: this card was not published: m [report_invalid]\n"
        );
    }

    #[test]
    fn request_ids_are_fresh() {
        assert_ne!(new_request_id(), new_request_id());
    }
}
