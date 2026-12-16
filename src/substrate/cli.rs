//! PRD #2662: `dot-agent-deck substrate show | set <key> <value> | test`.
//!
//! Every subcommand talks to the running daemon over its attach socket and
//! never edits `substrate.toml` itself: the settings are the daemon's, and a
//! client for another machine's deck reaches them the same way. Connect-only:
//! a daemon this command started would have nothing to configure yet.

use std::time::Duration;

use crate::daemon_client::{ClientError, DaemonClient, GatedQuery};
use crate::roles_cli::CliOutput;

use super::check::SubstrateTestReport;
use super::settings::{SettingSource, SubstrateSettingsView};

fn out(stdout: String, code: u8) -> CliOutput {
    CliOutput {
        stdout,
        stderr: String::new(),
        code,
    }
}

fn err(message: String, code: u8) -> CliOutput {
    CliOutput {
        stdout: String::new(),
        stderr: format!("{message}\n"),
        code,
    }
}

// PRD #2662 M5c fix rounds 1 to 5: text this module prints from a kubeconfig,
// the cluster, the settings file or the daemon is escaped with this helper,
// so a hostile name cannot drive the terminal it is written to. A context
// name the guide offers is printed as it is: the offer holds only names with
// no character to escape (`discovery::offerable`).
use crate::untrusted_text::escape_control_and_bidi;

const UNSUPPORTED: &str = "The running daemon does not support Substrate settings: it is older than this command. Restart it on this version (`dot-agent-deck daemon restart`), then try again.";

/// A failed request as the CLI reports it. Exit 3, "start DOT Deck", only
/// when no daemon could be reached; a daemon that answered badly or stopped
/// answering after the request went out is exit 1, since a `set` may have
/// been written by then.
fn client_error(error: ClientError, was_set: bool) -> CliOutput {
    match error {
        // Fix round 3 (A3-2, R3-3): the daemon's words can quote a
        // kubeconfig or a cluster, so they are escaped as the report is.
        ClientError::Server(reason) => err(escape_control_and_bidi(&reason), 1),
        ClientError::SocketMissing(_) | ClientError::Io(_) => err(
            format!(
                "Could not reach the deck's daemon: {}. Start DOT Deck (`dot-agent-deck`), then try again.",
                escape_control_and_bidi(&error.to_string())
            ),
            3,
        ),
        ClientError::Unanswered(_) | ClientError::TimedOut(_) => err(
            format!(
                "The deck's daemon did not answer: {}.{}",
                escape_control_and_bidi(&error.to_string()),
                if was_set {
                    " The change was not confirmed: it may or may not have been saved. Run `dot-agent-deck substrate show` to see."
                } else {
                    ""
                }
            ),
            1,
        ),
        other => err(
            escape_control_and_bidi(&format!("The deck's daemon answered badly: {other}")),
            1,
        ),
    }
}

/// `request` within `timeout`, from connecting through the capability
/// exchange to the answer; a daemon that keeps the socket open and never
/// answers is [`ClientError::TimedOut`] once it runs out.
async fn within<T>(
    timeout: Duration,
    request: impl std::future::Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    tokio::time::timeout(timeout, request)
        .await
        .unwrap_or_else(|_| Err(ClientError::TimedOut(timeout)))
}

/// The settings as `substrate show` prints them.
pub fn render_settings(view: &SubstrateSettingsView) -> String {
    let width = view.entries.iter().map(|e| e.key.len()).max().unwrap_or(0);
    let mut text = format!(
        "Substrate settings ({})\n",
        escape_control_and_bidi(&view.file)
    );
    for entry in &view.entries {
        // Escaped (fix round 4, A4-4): a hand-edited file can hold anything.
        let value = escape_control_and_bidi(entry.value.as_deref().unwrap_or(""));
        let note = match (entry.source, entry.value.is_some(), entry.required) {
            (SettingSource::Set, _, _) => String::new(),
            (SettingSource::Default, true, _) => "  (default)".into(),
            (SettingSource::Default, false, _) => "  (default, decided when connecting)".into(),
            (SettingSource::Unset, _, true) => "  (not set; required)".into(),
            (SettingSource::Unset, _, false) => "  (not set)".into(),
            (SettingSource::Installed, _, _) => "  (fixed when the deck was installed)".into(),
        };
        text.push_str(&format!(
            "  {:width$}  {value}{note}\n",
            escape_control_and_bidi(&entry.key)
        ));
    }
    // PRD #2662 M5a: the deck's allow list as it resolves, from a daemon
    // that has the network keys.
    if view.entry("network.defaults").is_some() {
        let list = network_resolved(view);
        text.push_str(&format!(
            "  every agent may reach: {}\n",
            if list.is_empty() {
                "only its credential and git hosts".to_string()
            } else {
                escape_control_and_bidi(&list.join(", "))
            }
        ));
    }
    for problem in &view.problems {
        text.push_str(&format!("problem: {}\n", escape_control_and_bidi(problem)));
    }
    text
}

/// PRD #2662 M5a: the deck's own allow list (`network.allow` plus the
/// curated registries unless `network.defaults` is off), from the values in
/// effect `view` lists.
pub fn network_resolved(view: &SubstrateSettingsView) -> Vec<String> {
    let mut settings = super::settings::SubstrateSettings::default();
    for key in ["network.allow", "network.defaults"] {
        if let Some(value) = view.entry(key).and_then(|e| e.value.as_deref()) {
            let _ = settings.apply(key, value);
        }
    }
    super::egress::deck_list(&settings)
}

/// The report as `substrate test` prints it, its text escaped for the
/// terminal ([`SubstrateTestReport::for_display`]).
pub fn render_report(report: &SubstrateTestReport) -> String {
    let report = report.for_display();
    let mut text = String::new();
    for piece in &report.pieces {
        let mark = super::piece_mark(piece.state);
        text.push_str(&format!(
            "[{mark}] {}: {}\n",
            piece.id.label(),
            piece.message
        ));
        if let Some(remedy) = &piece.remedy {
            text.push_str(&format!("       → {remedy}\n"));
        }
    }
    text.push_str(if report.ok {
        super::VERDICT_OK
    } else {
        super::VERDICT_NOT_YET
    });
    text.push('\n');
    text
}

fn json<T: serde::Serialize>(value: &T) -> String {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

/// `substrate show`.
pub async fn run_show(client: &DaemonClient, as_json: bool) -> CliOutput {
    run_show_within(client, as_json, super::SETTINGS_TIMEOUT).await
}

/// `substrate show`, waiting at most `timeout` for the daemon.
pub async fn run_show_within(client: &DaemonClient, as_json: bool, timeout: Duration) -> CliOutput {
    match within(timeout, client.substrate_settings()).await {
        Ok(GatedQuery::Answered(view)) => out(
            if as_json {
                json(&view)
            } else {
                render_settings(&view)
            },
            0,
        ),
        Ok(GatedQuery::Unsupported) => err(UNSUPPORTED.into(), 2),
        Err(e) => client_error(e, false),
    }
}

/// `substrate set <key> <value>`.
pub async fn run_set(client: &DaemonClient, key: &str, value: &str, as_json: bool) -> CliOutput {
    run_set_within(client, key, value, as_json, super::SETTINGS_TIMEOUT).await
}

/// `substrate set`, waiting at most `timeout` for the daemon.
pub async fn run_set_within(
    client: &DaemonClient,
    key: &str,
    value: &str,
    as_json: bool,
    timeout: Duration,
) -> CliOutput {
    set_output(
        key,
        value,
        as_json,
        super::save_within(client, key, value, timeout).await,
    )
}

/// What `substrate set` prints for how the save of `key` ended: the
/// daemon's refusal and the stored value escaped (fix round 4, R4-3, A4-4).
fn set_output(
    key: &str,
    value: &str,
    as_json: bool,
    outcome: Result<GatedQuery<SubstrateSettingsView>, super::SaveFailure>,
) -> CliOutput {
    match outcome {
        Ok(GatedQuery::Answered(view)) => out(
            if as_json {
                json(&view)
            } else {
                let shown = view
                    .entry(key)
                    .and_then(|e| e.value.as_deref())
                    .map(escape_control_and_bidi)
                    .unwrap_or_default();
                if value.trim().is_empty() {
                    format!("Cleared {key}.\n")
                } else {
                    format!("Set {key} to {shown}.\n")
                }
            },
            0,
        ),
        Ok(GatedQuery::Unsupported) => err(UNSUPPORTED.into(), 2),
        Err(super::SaveFailure::Refused(reason)) => err(escape_control_and_bidi(&reason), 1),
        Err(super::SaveFailure::NotSent(e)) => not_sent(e),
        Err(super::SaveFailure::Unconfirmed(e)) => client_error(e, true),
    }
}

/// A `set` that never left this command (PR #2732 review): nothing was
/// saved. Exit 3 when no daemon could be reached, as for every subcommand;
/// otherwise exit 1, saying the change was not sent.
fn not_sent(error: ClientError) -> CliOutput {
    // An `InvalidInput` I/O error is the request refused before connecting
    // (over the frame limit), not an unreachable daemon.
    let unreachable = match &error {
        ClientError::SocketMissing(_) => true,
        ClientError::Io(io) => io.kind() != std::io::ErrorKind::InvalidInput,
        _ => false,
    };
    if unreachable {
        return client_error(error, false);
    }
    match error {
        ClientError::TimedOut(_) => err(
            format!(
                "The deck's daemon did not answer: {}. The change was not sent, so it was not saved; try again.",
                escape_control_and_bidi(&error.to_string())
            ),
            1,
        ),
        other => err(
            format!(
                "The change was not sent to the deck's daemon ({}), so it was not saved.",
                escape_control_and_bidi(&other.to_string())
            ),
            1,
        ),
    }
}

/// `substrate test`: exit 0 when every piece passes, 1 when one does not.
pub async fn run_test(client: &DaemonClient, as_json: bool) -> CliOutput {
    run_test_within(client, as_json, super::TEST_TIMEOUT).await
}

/// PRD #2662 M5a: `substrate allow <host> [--pane <id> | --deck]`: allow a
/// host through one agent's network (`pane`: its pane or agent id) or every
/// agent's on the deck. Refused from an agent's pane.
pub async fn run_allow(client: &DaemonClient, host: &str, pane: Option<&str>) -> CliOutput {
    use crate::daemon_protocol::AllowScope;
    let scope = if pane.is_some() {
        AllowScope::Agent
    } else {
        AllowScope::Deck
    };
    match within(
        ALLOW_TIMEOUT,
        client.allow_substrate_host(pane, host, scope),
    )
    .await
    {
        Ok(GatedQuery::Answered(_)) => out(
            match pane {
                Some(pane) => format!("Allowed {host} for agent {pane}.\n"),
                None => format!("Allowed {host} on this deck: every agent may reach it.\n"),
            },
            0,
        ),
        Ok(GatedQuery::Unsupported) => err(
            "The running daemon cannot allow hosts: it is older than this command. Restart it on \
             this version (`dot-agent-deck daemon restart`), then try again."
                .into(),
            2,
        ),
        Err(e) => client_error(e, true),
    }
}

/// How long `pane work` waits: the deck gives an agent 30 seconds for its
/// work, and may have to wake it first.
const WORK_TIMEOUT: Duration = Duration::from_secs(45);

/// PRD #2662 M5b: `pane work <pane> [--fetch]`: where the agent's work is
/// kept. Exit 1 when `--fetch` did not bring it all back, with what there is
/// printed all the same.
pub async fn run_work(client: &DaemonClient, pane: &str, fetch: bool, as_json: bool) -> CliOutput {
    match within(WORK_TIMEOUT, client.fetch_agent_work(pane, fetch)).await {
        Ok(GatedQuery::Answered(work)) => {
            let code = u8::from(fetch && work.error.is_some());
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            out(
                if as_json {
                    json(&work)
                } else {
                    render_work(&work, now)
                },
                code,
            )
        }
        Ok(GatedQuery::Unsupported) => err(
            "The running daemon does not keep agents' work: it is older than this command. Restart \
             it on this version (`dot-agent-deck daemon restart`), then try again."
                .into(),
            2,
        ),
        Err(e) => client_error(e, false),
    }
}

/// An agent's kept work as `pane work` prints it.
/// The daemon's words (the repository, the refs, the error) are escaped for
/// the terminal (PRD #2662 M5c fix round 5, R5-4).
pub fn render_work(work: &crate::daemon_protocol::AgentWork, now: u64) -> String {
    let repo = escape_control_and_bidi(&work.repo);
    let mut text = match work.saved_at {
        Some(at) => format!("Saved {} in {repo}\n", super::saved_work::ago(at, now)),
        None => format!("Nothing saved yet in {repo}\n"),
    };
    let refs: Vec<(String, String)> = work
        .refs
        .iter()
        .map(|kept| {
            let commit = kept.commit.get(..12).unwrap_or(&kept.commit);
            (
                escape_control_and_bidi(&kept.name),
                escape_control_and_bidi(commit),
            )
        })
        .collect();
    let width = refs.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
    for (name, commit) in &refs {
        text.push_str(&format!("  {name:width$}  {commit}\n"));
    }
    if let Some(error) = &work.error {
        text.push_str(&format!("not saved: {}\n", escape_control_and_bidi(error)));
    }
    text
}

/// How long `substrate allow` waits: the daemon rewrites agents' network
/// policies in the cluster.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(60);

/// `substrate test`, waiting at most `timeout` for the daemon.
pub async fn run_test_within(client: &DaemonClient, as_json: bool, timeout: Duration) -> CliOutput {
    match within(timeout, client.test_substrate_connection()).await {
        Ok(GatedQuery::Answered(report)) => {
            let code = if report.ok { 0 } else { 1 };
            out(
                if as_json {
                    json(&report)
                } else {
                    render_report(&report)
                },
                code,
            )
        }
        Ok(GatedQuery::Unsupported) => err(UNSUPPORTED.into(), 2),
        Err(e) => client_error(e, false),
    }
}

/// PRD #2662 M5c: how long the guide waits for the cluster's addresses.
const DISCOVERY_WAIT: Duration = Duration::from_secs(40);

/// What one answer to a guide prompt asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupAnswer {
    /// Keep what is in effect, or take the proposal when nothing is stored.
    Keep,
    /// Clear the stored value (`-`).
    Clear,
    /// Save this value.
    Value(String),
    /// End of input: stop, keeping what was saved.
    Stop,
}

/// One line typed at a guide prompt, read as an answer; `None` is end of
/// input. Keep and Clear are read with spaces ignored; a value is sent as
/// typed, so the daemon judges what the person wrote (PRD #2662 M5c fix
/// round 5, A5-3) and refuses a name with spaces at either end rather than
/// saving the name without them.
pub fn setup_answer(line: Option<&str>) -> SetupAnswer {
    match line {
        None => SetupAnswer::Stop,
        Some(line) if line.trim().is_empty() => SetupAnswer::Keep,
        Some(line) if line.trim() == "-" => SetupAnswer::Clear,
        Some(value) => SetupAnswer::Value(value.to_string()),
    }
}

/// The value `answer` saves for a setting shown as `entry` with `proposal`,
/// or `None` when it saves nothing. An answer that keeps a stored value or a
/// default saves nothing, so a default is not pinned; one that keeps an
/// unset value with a proposal saves the proposal, and so does one that keeps
/// a withheld value ([`withheld`]), as the TUI's and the desktop's guides
/// offer the proposal for it (MD1 fix round 4, R4-L3).
pub fn setup_save(
    answer: &SetupAnswer,
    entry: &super::settings::SettingEntry,
    proposal: Option<&str>,
) -> Option<String> {
    match answer {
        SetupAnswer::Keep if entry.source == SettingSource::Unset || withheld(entry) => {
            proposal.map(str::to_string)
        }
        SetupAnswer::Keep | SetupAnswer::Stop => None,
        SetupAnswer::Clear if entry.source == SettingSource::Set => Some(String::new()),
        SetupAnswer::Clear => None,
        SetupAnswer::Value(value) => Some(value.clone()),
    }
}

/// Whether the deck withholds `entry`'s saved value, which is not valid
/// ([`super::settings::WITHHELD_VALUE`]).
fn withheld(entry: &super::settings::SettingEntry) -> bool {
    entry.source == SettingSource::Set
        && entry.value.as_deref() == Some(super::settings::WITHHELD_VALUE)
}

/// `substrate setup`: the **Set up Substrate…** guide on the terminal, its
/// steps and words the daemon's ([`super::settings::SETUP_STEPS`]). Each
/// answer is saved as it is given, so stopping half-way (Ctrl+D) keeps what
/// was saved. Refused from an agent's pane: the daemon refuses an agent's
/// reading of the settings, which is the guide's first request. Answers the
/// exit code.
pub async fn run_setup(
    client: &DaemonClient,
    input: &mut dyn std::io::BufRead,
    output: &mut dyn std::io::Write,
    errors: &mut dyn std::io::Write,
) -> u8 {
    let mut view = match within(super::SETTINGS_TIMEOUT, client.substrate_settings()).await {
        Ok(GatedQuery::Answered(view)) => view,
        Ok(GatedQuery::Unsupported) => {
            let _ = writeln!(errors, "{UNSUPPORTED}");
            return 2;
        }
        Err(e) => {
            let failed = client_error(e, false);
            let _ = write!(errors, "{}", failed.stderr);
            return failed.code;
        }
    };
    if view.steps.is_empty() {
        let _ = writeln!(
            errors,
            "The running daemon has no setup guide: it is older than this command. Set each value with `dot-agent-deck substrate set <key> <value>`, or restart the daemon on this version (`dot-agent-deck daemon restart`) and try again."
        );
        return 2;
    }
    let _ = writeln!(
        output,
        "Set up Substrate for this deck ({}).\nEach answer is saved when you give it. Press Enter to keep what is shown, type - to clear a value, Ctrl+D to stop; what was saved stays.",
        escape_control_and_bidi(&view.file)
    );
    // What is wrong with the settings already saved, as `substrate show` and
    // both apps say it (fix round 4, A4-2): a value the deck does not use.
    for problem in &view.problems {
        let _ = writeln!(output, "Problem: {}", escape_control_and_bidi(problem));
    }
    let steps = view.steps.clone();
    let total = steps.len();
    for step in &steps {
        let _ = writeln!(
            output,
            "\nStep {} of {total}: {}\n  {}",
            step.order,
            escape_control_and_bidi(&step.title),
            escape_control_and_bidi(&step.intro)
        );
        let mut keys: Vec<String> = view
            .entries
            .iter()
            .filter(|e| e.step.as_ref().is_some_and(|s| s.order == step.order))
            .map(|e| e.key.clone())
            .collect();
        // PRD #2662 MD1: how Claude Code signs in is asked first on its step,
        // then, on a subscription, the token Secret it signs in with, so the
        // token is asked right after the choice that uses it.
        for (to, wanted) in [SIGN_IN_KEY, TOKEN_KEY].into_iter().enumerate() {
            if let Some(at) = keys.iter().position(|k| k == wanted) {
                let key = keys.remove(at);
                keys.insert(to.min(keys.len()), key);
            }
        }
        if keys.is_empty() {
            // The connection check, the guide's last step.
            let _ = write!(output, "Test the connection now? [Y/n] ");
            let _ = output.flush();
            match read_line(input) {
                None => return stopped(output),
                Some(line) if line.trim().eq_ignore_ascii_case("n") => {
                    let _ = writeln!(
                        output,
                        "Saved without testing. Run `dot-agent-deck substrate test` to check it."
                    );
                    return 0;
                }
                Some(_) => {}
            }
            let tested = run_test_within(client, false, super::TEST_TIMEOUT).await;
            let _ = write!(output, "{}", tested.stdout);
            let _ = write!(errors, "{}", tested.stderr);
            return tested.code;
        }
        let mut proposals = setup_proposals(client, &keys, output).await;
        let asks_context = keys.iter().any(|k| k == "context");
        for key in keys {
            // Asked again after a refusal, until it is saved or kept.
            while let Some(entry) = view.entry(&key).cloned() {
                if key == TOKEN_KEY && !signs_in_with_subscription(&view) {
                    break;
                }
                let proposal = proposals
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v.as_str());
                let shown = match (&entry.value, entry.source, proposal) {
                    (_, SettingSource::Unset, Some(p)) => {
                        format!(" [{}, found]", escape_control_and_bidi(p))
                    }
                    (_, _, Some(p)) if withheld(&entry) => {
                        format!(" [{}, found]", escape_control_and_bidi(p))
                    }
                    (Some(v), SettingSource::Set, _) => {
                        format!(" [{}]", escape_control_and_bidi(v))
                    }
                    (Some(v), _, _) => format!(" [{}, default]", escape_control_and_bidi(v)),
                    (None, SettingSource::Default, _) => " [decided when connecting]".into(),
                    (None, _, _) if entry.required => " (required)".into(),
                    (None, _, _) => String::new(),
                };
                let label = match key.as_str() {
                    "default_runs_in" => format!("{key} (local or substrate)"),
                    SIGN_IN_KEY => {
                        format!("Claude Code signs in with, {key} (api_key or subscription)")
                    }
                    // The TUI's and the desktop's note (MD1 fix round 1, L1).
                    "anthropic_key_secret" if signs_in_with_subscription(&view) => {
                        format!("{key} (with Subscription, for OpenCode only)")
                    }
                    _ => escape_control_and_bidi(&key),
                };
                let _ = write!(output, "  {label}{shown}: ");
                let _ = output.flush();
                let answer = setup_answer(read_line(input).as_deref());
                if answer == SetupAnswer::Stop {
                    return stopped(output);
                }
                let Some(value) = setup_save(&answer, &entry, proposal) else {
                    break;
                };
                // A kubeconfig or a context is saved with the other half of
                // the Cluster step's choice, which the deck judges as one
                // (fix round 6).
                let saved = match super::cluster_pair_for(&view, &key, &value) {
                    Some((kubeconfig, context)) => {
                        super::save_cluster(
                            client,
                            kubeconfig.as_deref(),
                            &context,
                            super::SETTINGS_TIMEOUT,
                        )
                        .await
                    }
                    None => super::save_within(client, &key, &value, super::SETTINGS_TIMEOUT).await,
                };
                match saved {
                    Ok(GatedQuery::Answered(next)) => {
                        let shown = escape_control_and_bidi(&key);
                        let _ = writeln!(
                            output,
                            "  {}",
                            if value.is_empty() {
                                format!("Cleared {shown}.")
                            } else {
                                format!("Saved {shown}.")
                            }
                        );
                        if super::context_cleared_by(&key, Some(&view), &next) {
                            let _ = writeln!(output, "  {}", super::CONTEXT_CLEARED);
                        }
                        view = next;
                        // A new kubeconfig has other contexts: read them
                        // again for the context prompt that follows.
                        if key == "kubeconfig" && asks_context {
                            let fresh =
                                setup_proposals(client, &["context".to_string()], output).await;
                            proposals.retain(|(k, _)| k != "context");
                            proposals.extend(fresh);
                        }
                        break;
                    }
                    Ok(GatedQuery::Unsupported) => {
                        let _ = writeln!(errors, "{UNSUPPORTED}");
                        return 2;
                    }
                    // The daemon's reason; ask again.
                    Err(super::SaveFailure::Refused(reason)) => {
                        let _ = writeln!(
                            output,
                            "  {} was not saved: {}",
                            escape_control_and_bidi(&key),
                            escape_control_and_bidi(&reason)
                        );
                    }
                    Err(super::SaveFailure::NotSent(e)) => {
                        let failed = not_sent(e);
                        let _ = write!(errors, "{}", failed.stderr);
                        return failed.code;
                    }
                    Err(super::SaveFailure::Unconfirmed(e)) => {
                        let failed = client_error(e, true);
                        let _ = write!(errors, "{}", failed.stderr);
                        return failed.code;
                    }
                }
            }
        }
    }
    0
}

/// PRD #2662 MD1: the setting that says how Claude Code signs in, and the one
/// naming the token it signs in with on a subscription.
const SIGN_IN_KEY: &str = "claude_sign_in";
const TOKEN_KEY: &str = "claude_token_secret";

/// Whether `view` has Claude Code signing in with a subscription.
fn signs_in_with_subscription(view: &SubstrateSettingsView) -> bool {
    view.entry(SIGN_IN_KEY)
        .and_then(|e| e.value.as_deref())
        .and_then(|v| super::settings::parse_claude_sign_in(v).ok())
        == Some(super::settings::ClaudeSignIn::Subscription)
}

/// One line of `input`, without its line break; `None` at end of input or on
/// a read error.
fn read_line(input: &mut dyn std::io::BufRead) -> Option<String> {
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim_end_matches(['\r', '\n']).to_string()),
    }
}

fn stopped(output: &mut dyn std::io::Write) -> u8 {
    let _ = writeln!(
        output,
        "\nStopped. What was saved stays; run `dot-agent-deck substrate setup` again to go on."
    );
    0
}

/// What the daemon proposes for a step's `keys`, printed as it is read: the
/// kubeconfig's contexts for the Cluster step, the cluster's addresses for
/// the Addresses step. Nothing from a daemon without
/// [`crate::daemon_protocol::CAP_SUBSTRATE_SETUP`]: the prompts are typed.
async fn setup_proposals(
    client: &DaemonClient,
    keys: &[String],
    output: &mut dyn std::io::Write,
) -> Vec<(String, String)> {
    let has = |key: &str| keys.iter().any(|k| k == key);
    let mut proposals = Vec::new();
    if has("context") {
        // The daemon reads the kubeconfig it resolves from its settings, the
        // one the connection uses (fix round 5, R5-3, A5-2); a saved value it
        // does not use is not sent back to it as a path to read.
        match within(super::SETTINGS_TIMEOUT, client.list_kube_contexts(None)).await {
            Ok(GatedQuery::Answered(found)) => {
                // Every line and the proposal from the offer (fix round 4,
                // R4-4, A4-1): a context it does not offer is named only in
                // its own sentence, and the current one is proposed only
                // when it is offered, as the kubeconfig wrote it.
                let offer = found.offer();
                if !offer.contexts.is_empty() {
                    let _ = writeln!(
                        output,
                        "  Contexts in {}: {}{}",
                        offer.files.join(", "),
                        offer.contexts.join(", "),
                        offer
                            .current
                            .as_deref()
                            .map(|c| format!(" (current: {c})"))
                            .unwrap_or_default()
                    );
                }
                for line in offer.problems.iter().chain(&offer.not_offered) {
                    let _ = writeln!(output, "  {line}");
                }
                if let Some(current) = offer.current {
                    proposals.push(("context".to_string(), current));
                }
            }
            // A daemon without the listing: the prompt is typed.
            Ok(GatedQuery::Unsupported) => {}
            Err(e) => {
                let _ = writeln!(
                    output,
                    "  The deck could not list the kubeconfig's contexts: {}. Type the context.",
                    escape_control_and_bidi(&e.to_string())
                );
            }
        }
    }
    if has("control_api") || has("router") {
        let _ = writeln!(
            output,
            "  Looking for Substrate's addresses in the cluster…"
        );
        let _ = output.flush();
        match within(DISCOVERY_WAIT, client.discover_substrate()).await {
            Ok(GatedQuery::Answered(found)) => {
                let offer = found.offer();
                for line in offer.notes.iter().chain(&offer.not_offered) {
                    let _ = writeln!(output, "  {line}");
                }
                for (key, address) in [("control_api", offer.control_api), ("router", offer.router)]
                {
                    if let Some(address) = address {
                        proposals.push((key.to_string(), address));
                    }
                }
            }
            Ok(GatedQuery::Unsupported) => {}
            Err(e) => {
                let _ = writeln!(
                    output,
                    "  The deck could not look Substrate's addresses up: {}. Type them.",
                    escape_control_and_bidi(&e.to_string())
                );
            }
        }
    }
    proposals
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use spec::spec;

    /// PRD #2662 M5c fix round 2 (A2): `substrate test`'s rendering (which
    /// the setup guide prints after its last step) escapes what a kubeconfig
    /// put in the report, and `--json` keeps the report as it was sent.
    #[test]
    fn the_rendered_report_escapes_a_hostile_context() {
        use super::super::check::{CheckPiece, PieceId, PieceState};
        let report = SubstrateTestReport::from_pieces(
            "ns".into(),
            vec![CheckPiece {
                id: PieceId::Kubeconfig,
                state: PieceState::Pass,
                message: "Using /k, context evil\u{1b}]52;c;REVB\u{7}ctx, with a token.".into(),
                remedy: Some("look \u{202e}here".into()),
                missing: vec![],
            }],
        );
        let text = render_report(&report);
        assert!(
            !text
                .chars()
                .any(|c| (c.is_control() && c != '\n')
                    || crate::untrusted_text::is_bidi_format_char(c)),
            "{text:?}"
        );
        assert!(
            text.contains("context evil\\u{1b}]52;c;REVB\\u{7}ctx"),
            "{text}"
        );
        assert!(text.contains("look \\u{202e}here"), "{text}");
        let sent: SubstrateTestReport = serde_json::from_str(&json(&report)).unwrap();
        assert_eq!(sent, report, "--json keeps the daemon's report");
    }

    /// PRD #2662 M5c fix round 5 (R5-4): a change that was not sent, and
    /// `pane work`, print the daemon's words escaped, as `substrate show`
    /// and the guide print theirs.
    #[test]
    fn a_change_not_sent_and_pane_work_escape_the_daemon_s_words() {
        let hostile = "bad\u{1b}[2J\u{202e}";
        let failed = not_sent(ClientError::Server(hostile.into()));
        assert!(!failed.stderr.contains('\u{1b}'), "{:?}", failed.stderr);
        assert!(!failed.stderr.contains('\u{202e}'), "{:?}", failed.stderr);
        let work = crate::daemon_protocol::AgentWork {
            repo: format!("/src/{hostile}"),
            prefix: None,
            refs: vec![crate::daemon_protocol::AgentWorkRef {
                name: format!("refs/{hostile}"),
                commit: format!("ab{hostile}"),
            }],
            saved_at: Some(1_000),
            error: Some(format!("git failed: {hostile}")),
            lost: None,
        };
        let shown = render_work(&work, 1_120);
        assert!(!shown.contains('\u{1b}'), "{shown:?}");
        assert!(!shown.contains('\u{202e}'), "{shown:?}");
        assert_eq!(shown.matches("\\u{202e}").count(), 4, "{shown:?}");
    }

    /// PRD #2662 M5c fix round 4 (R4-3, A4-4): `substrate set` escapes the
    /// daemon's refusal and the value it echoes, as the guide does.
    #[test]
    fn substrate_set_escapes_the_refusal_and_the_saved_value() {
        let refused = set_output(
            "image",
            "repo/img\u{202e}gnp",
            false,
            Err(super::super::SaveFailure::Refused(
                "\"repo/img\u{202e}gnp\" is not pinned by digest".into(),
            )),
        );
        assert_eq!(refused.code, 1);
        assert!(!refused.stderr.contains('\u{202e}'), "{refused:?}");
        assert!(
            refused.stderr.contains("repo/img\\u{202e}gnp"),
            "{refused:?}"
        );
        // MD1 fix round 3: this deck withholds every value that is not
        // valid, so only another daemon could send one with a control
        // character; it is escaped all the same.
        let legacy = super::super::settings::parse("context = \"k/x\"\n").unwrap();
        let mut view =
            super::super::settings::view(&legacy, std::path::Path::new("/x"), "unit", vec![]);
        if let Some(entry) = view.entries.iter_mut().find(|e| e.key == "context") {
            entry.value = Some("k/x\u{1b}[2J".into());
        }
        let saved = set_output("context", "k/x", false, Ok(GatedQuery::Answered(view)));
        assert!(!saved.stdout.contains('\u{1b}'), "{saved:?}");
        assert!(saved.stdout.contains("k/x\\u{1b}[2J"), "{saved:?}");
    }

    /// Scenario: `dot-agent-deck pane work <pane>` for an agent whose work was saved two minutes ago and whose last save failed, and for one with nothing saved yet. The first prints when and where it was saved, each ref with its commit, and why the last save failed; the second says nothing is saved yet.
    #[spec("substrate/work/002")]
    #[test]
    fn work_002_pane_work_prints_where_the_work_is() {
        use crate::daemon_protocol::{AgentWork, AgentWorkRef};
        let prefix = "refs/dot-agent-deck/substrate/p1/";
        let kept = |name: &str, digit: &str| AgentWorkRef {
            name: format!("{prefix}{name}"),
            commit: digit.repeat(40),
        };
        let mut work = AgentWork {
            repo: "/src/widgets".into(),
            prefix: Some(prefix.into()),
            refs: vec![kept("main", "a"), kept("wip", "b")],
            saved_at: Some(1_000),
            error: Some("the link to its host is down".into()),
            lost: None,
        };
        assert_eq!(
            render_work(&work, 1_120),
            "Saved 2m ago in /src/widgets\n  \
             refs/dot-agent-deck/substrate/p1/main  aaaaaaaaaaaa\n  \
             refs/dot-agent-deck/substrate/p1/wip   bbbbbbbbbbbb\n\
             not saved: the link to its host is down\n"
        );
        work.refs.clear();
        (work.saved_at, work.error) = (None, None);
        assert_eq!(
            render_work(&work, 1_120),
            "Nothing saved yet in /src/widgets\n"
        );
    }

    /// PRD #2662 M5c fix round 1 (R1-9): a context listing or an address
    /// lookup that does not answer is reported, not silently dropped, so the
    /// person knows why the guide proposes nothing.
    #[tokio::test(start_paused = true)]
    async fn the_guide_says_why_a_lookup_found_nothing() {
        let dir = crate::test_temp::tempdir().unwrap();
        let socket = dir.path().join("attach.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((conn, _)) = listener.accept().await {
                held.push(conn);
            }
        });
        let client = DaemonClient::new(socket);
        let keys = ["context", "control_api", "router"].map(String::from);
        let mut out = Vec::new();
        let proposals = setup_proposals(&client, &keys, &mut out).await;
        let out = String::from_utf8(out).unwrap();
        assert!(proposals.is_empty(), "{proposals:?}");
        assert!(
            out.contains("could not list the kubeconfig's contexts"),
            "{out}"
        );
        assert!(
            out.contains("could not look Substrate's addresses up"),
            "{out}"
        );
    }

    /// A daemon that accepts the connection and never answers: every
    /// subcommand ends with a finite error, in the text and the JSON form,
    /// and a `set` says its change was not confirmed.
    #[tokio::test]
    async fn a_daemon_that_never_answers_ends_each_subcommand_with_an_error() {
        let dir = crate::test_temp::tempdir().unwrap();
        let socket = dir.path().join("attach.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((conn, _)) = listener.accept().await {
                held.push(conn);
            }
        });
        let client = DaemonClient::new(socket);
        let wait = Duration::from_millis(300);
        for as_json in [false, true] {
            for output in [
                run_show_within(&client, as_json, wait).await,
                run_set_within(&client, "image", "img:1", as_json, wait).await,
                run_test_within(&client, as_json, wait).await,
            ] {
                assert_eq!(output.code, 1, "{output:?}");
                assert!(output.stdout.is_empty(), "{output:?}");
                assert!(
                    output
                        .stderr
                        .contains("did not answer: no answer from the daemon within 300ms"),
                    "{output:?}"
                );
            }
            // It never answered the capability exchange: the change was
            // never sent (PR #2732 review).
            let set = run_set_within(&client, "image", "img:1", as_json, wait).await;
            assert!(
                set.stderr
                    .contains("The change was not sent, so it was not saved"),
                "{set:?}"
            );
            assert!(!set.stderr.contains("was not confirmed"), "{set:?}");
        }
    }

    /// A daemon that answers the capability exchange, reads the change and
    /// never answers it: the change may have been written, so `set` says it
    /// was not confirmed. A value too big to send is not sent at all, and no
    /// daemon is asked (PR #2732 review).
    #[tokio::test]
    async fn a_change_sent_and_unanswered_is_unconfirmed_and_one_too_big_is_not_sent() {
        use crate::daemon_protocol::{
            AttachResponse, CAP_HELLO_FOLLOW_ON, CAP_SUBSTRATE_SETTINGS, PROTOCOL_VERSION,
            read_frame, write_resp,
        };
        let dir = crate::test_temp::tempdir().unwrap();
        let socket = dir.path().join("attach.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((mut conn, _)) = listener.accept().await {
                let seen_tx = seen_tx.clone();
                let (_, hello) = read_frame(&mut conn).await.unwrap().unwrap();
                let hello: serde_json::Value = serde_json::from_slice(&hello).unwrap();
                assert_eq!(hello["op"], "hello");
                write_resp(
                    &mut conn,
                    &AttachResponse {
                        capabilities: Some(vec![
                            CAP_SUBSTRATE_SETTINGS.to_string(),
                            CAP_HELLO_FOLLOW_ON.to_string(),
                        ]),
                        ..AttachResponse::hello(PROTOCOL_VERSION)
                    },
                )
                .await
                .unwrap();
                let (_, request) = read_frame(&mut conn).await.unwrap().unwrap();
                let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                seen_tx
                    .send(request["op"].as_str().unwrap().to_string())
                    .unwrap();
                held.push(conn);
            }
        });
        let client = DaemonClient::new(socket);
        let set =
            run_set_within(&client, "image", "img:1", false, Duration::from_millis(500)).await;
        assert_eq!(set.code, 1, "{set:?}");
        assert!(set.stderr.contains("was not confirmed"), "{set:?}");
        assert_eq!(
            seen_rx.recv().await.as_deref(),
            Some("set-substrate-setting")
        );

        let huge = "x".repeat(crate::daemon_protocol::MAX_FRAME_LEN + 1);
        let too_big = run_set_within(&client, "image", &huge, false, Duration::from_secs(5)).await;
        assert_eq!(too_big.code, 1, "{too_big:?}");
        assert!(
            too_big
                .stderr
                .contains("The change was not sent to the deck's daemon")
                && too_big.stderr.contains("over the"),
            "{too_big:?}"
        );
        assert!(seen_rx.try_recv().is_err(), "nothing reached the daemon");
    }

    /// PRD #2662 M5c: each typed answer to a guide prompt, read and turned
    /// into what it saves. Enter keeps what is in effect, saving a proposal
    /// only for an unset key and never pinning a default; `-` clears only a
    /// stored value; end of input stops.
    #[test]
    fn a_guide_answer_saves_only_what_the_person_chose() {
        use crate::substrate::settings::SettingEntry;
        let entry = |source| SettingEntry {
            key: "router".into(),
            value: (source != SettingSource::Unset).then(|| "r:1".to_string()),
            source,
            required: true,
            description: String::new(),
            step: None,
        };
        assert_eq!(setup_answer(None), SetupAnswer::Stop);
        assert_eq!(setup_answer(Some("  ")), SetupAnswer::Keep);
        assert_eq!(setup_answer(Some(" - ")), SetupAnswer::Clear);
        // Sent as typed: the daemon judges it (fix round 5, A5-3).
        assert_eq!(
            setup_answer(Some(" r:2 ")),
            SetupAnswer::Value(" r:2 ".into())
        );
        let unset = entry(SettingSource::Unset);
        let set = entry(SettingSource::Set);
        let default = entry(SettingSource::Default);
        assert_eq!(
            setup_save(&SetupAnswer::Keep, &unset, Some("found:1")).as_deref(),
            Some("found:1")
        );
        assert_eq!(setup_save(&SetupAnswer::Keep, &unset, None), None);
        assert_eq!(setup_save(&SetupAnswer::Keep, &set, Some("found:1")), None);
        assert_eq!(
            setup_save(&SetupAnswer::Keep, &default, Some("found:1")),
            None
        );
        assert_eq!(
            setup_save(&SetupAnswer::Clear, &set, None).as_deref(),
            Some("")
        );
        assert_eq!(setup_save(&SetupAnswer::Clear, &default, None), None);
        assert_eq!(
            setup_save(&SetupAnswer::Value("x:1".into()), &default, None).as_deref(),
            Some("x:1")
        );
        assert_eq!(setup_save(&SetupAnswer::Stop, &unset, Some("p")), None);
        // MD1 fix round 4 (R4-L3): a withheld value is kept as unset is, so
        // Enter takes the proposal; with none it saves nothing.
        let withheld = SettingEntry {
            value: Some(crate::substrate::settings::WITHHELD_VALUE.into()),
            ..set.clone()
        };
        assert_eq!(
            setup_save(&SetupAnswer::Keep, &withheld, Some("found:1")).as_deref(),
            Some("found:1")
        );
        assert_eq!(setup_save(&SetupAnswer::Keep, &withheld, None), None);
        assert_eq!(
            setup_save(&SetupAnswer::Clear, &withheld, None).as_deref(),
            Some("")
        );
    }

    /// Scenario: a client asks a daemon for the kubeconfig's contexts and the cluster's addresses. A daemon that does not advertise `substrate-setup` is sent neither request, and the client reports it unsupported; one that advertises it is sent each.
    #[spec("substrate/setup/015")]
    #[tokio::test]
    async fn setup_015_discovery_is_withheld_from_a_daemon_without_substrate_setup() {
        use crate::daemon_protocol::{
            AttachResponse, CAP_HELLO_FOLLOW_ON, CAP_SUBSTRATE_SETTINGS, CAP_SUBSTRATE_SETUP,
            PROTOCOL_VERSION, read_frame, write_resp,
        };
        for advertised in [false, true] {
            let dir = crate::test_temp::tempdir().unwrap();
            let socket = dir.path().join("attach.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((mut conn, _)) = listener.accept().await {
                    let Ok(Some(_hello)) = read_frame(&mut conn).await else {
                        continue;
                    };
                    let mut capabilities = vec![
                        CAP_SUBSTRATE_SETTINGS.to_string(),
                        CAP_HELLO_FOLLOW_ON.to_string(),
                    ];
                    if advertised {
                        capabilities.push(CAP_SUBSTRATE_SETUP.to_string());
                    }
                    let hello = AttachResponse {
                        capabilities: Some(capabilities),
                        ..AttachResponse::hello(PROTOCOL_VERSION)
                    };
                    if write_resp(&mut conn, &hello).await.is_err() {
                        continue;
                    }
                    // A request that follows the hello is recorded and never
                    // answered; a capability exchange alone ends here.
                    if let Ok(Some((_, request))) = read_frame(&mut conn).await {
                        let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                        let _ = seen_tx.send(request["op"].as_str().unwrap_or("").to_string());
                    }
                    held.push(conn);
                }
            });
            let client = DaemonClient::new(socket);
            let wait = Duration::from_millis(500);
            let contexts = tokio::time::timeout(wait, client.list_kube_contexts(None)).await;
            let discovered = tokio::time::timeout(wait, client.discover_substrate()).await;
            if advertised {
                assert!(contexts.is_err(), "sent and left unanswered: {contexts:?}");
                assert!(discovered.is_err(), "{discovered:?}");
                assert_eq!(seen_rx.recv().await.as_deref(), Some("list-kube-contexts"));
                assert_eq!(seen_rx.recv().await.as_deref(), Some("discover-substrate"));
            } else {
                assert!(
                    matches!(contexts, Ok(Ok(GatedQuery::Unsupported))),
                    "{contexts:?}"
                );
                assert!(
                    matches!(discovered, Ok(Ok(GatedQuery::Unsupported))),
                    "{discovered:?}"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
                assert!(seen_rx.try_recv().is_err(), "nothing reached the daemon");
            }
        }
    }
    /// Scenario: a guide saves a kubeconfig and its context as one choice. A daemon that advertises `substrate-setup` is sent the pair as one request; one that advertises only the settings is never sent it, and is sent the kubeconfig as a single setting instead, which the client then waits on.
    #[spec("substrate/setup/025")]
    #[tokio::test]
    async fn setup_025_the_pair_is_withheld_from_a_daemon_without_substrate_setup() {
        use crate::daemon_protocol::{
            AttachResponse, CAP_HELLO_FOLLOW_ON, CAP_SUBSTRATE_SETTINGS, CAP_SUBSTRATE_SETUP,
            PROTOCOL_VERSION, read_frame, write_resp,
        };
        for advertised in [false, true] {
            let dir = crate::test_temp::tempdir().unwrap();
            let socket = dir.path().join("attach.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel();
            tokio::spawn(async move {
                let mut held = Vec::new();
                while let Ok((mut conn, _)) = listener.accept().await {
                    let Ok(Some(_hello)) = read_frame(&mut conn).await else {
                        continue;
                    };
                    let mut capabilities = vec![
                        CAP_SUBSTRATE_SETTINGS.to_string(),
                        CAP_HELLO_FOLLOW_ON.to_string(),
                    ];
                    if advertised {
                        capabilities.push(CAP_SUBSTRATE_SETUP.to_string());
                    }
                    let hello = AttachResponse {
                        capabilities: Some(capabilities),
                        ..AttachResponse::hello(PROTOCOL_VERSION)
                    };
                    if write_resp(&mut conn, &hello).await.is_err() {
                        continue;
                    }
                    // A request that follows the hello is recorded and never
                    // answered, so the client stops after the first one.
                    if let Ok(Some((_, request))) = read_frame(&mut conn).await {
                        let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
                        let _ = seen_tx.send(request);
                    }
                    held.push(conn);
                }
            });
            let client = DaemonClient::new(socket);
            let saved = crate::substrate::save_cluster(
                &client,
                Some("/k/A"),
                "a1",
                Duration::from_millis(500),
            )
            .await;
            assert!(
                matches!(saved, Err(crate::substrate::SaveFailure::Unconfirmed(_))),
                "sent and left unanswered: {saved:?}"
            );
            let sent = seen_rx
                .recv()
                .await
                .expect("one request reached the daemon");
            if advertised {
                assert_eq!(sent["op"], "set-substrate-cluster", "{sent}");
                assert_eq!(sent["kubeconfig"], "/k/A", "{sent}");
                assert_eq!(sent["context"], "a1", "{sent}");
            } else {
                assert_eq!(sent["op"], "set-substrate-setting", "{sent}");
                assert_eq!(sent["key"], "kubeconfig", "{sent}");
                assert_eq!(sent["value"], "/k/A", "{sent}");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(seen_rx.try_recv().is_err(), "one request only");
        }
    }
}
