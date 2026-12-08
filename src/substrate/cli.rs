//! PRD #2662: `dot-agent-deck substrate show | set <key> <value> | test`.
//!
//! Every subcommand talks to the running daemon over its attach socket and
//! never edits `substrate.toml` itself: the settings are the daemon's, and a
//! client for another machine's deck reaches them the same way. Connect-only:
//! a daemon this command started would have nothing to configure yet.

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

const UNSUPPORTED: &str = "The running daemon does not support Substrate settings: it is older than this command. Restart it on this version (`dot-agent-deck daemon restart`), then try again.";

/// A failed request as the CLI reports it. Exit 3, "start DOT Deck", only
/// when no daemon could be reached; a daemon that answered badly or stopped
/// answering after the request went out is exit 1, since a `set` may have
/// been written by then.
fn client_error(error: ClientError, was_set: bool) -> CliOutput {
    match error {
        ClientError::Server(reason) => err(reason, 1),
        ClientError::SocketMissing(_) | ClientError::Io(_) => err(
            format!(
                "Could not reach the deck's daemon: {error}. Start DOT Deck (`dot-agent-deck`), then try again."
            ),
            3,
        ),
        ClientError::Unanswered(_) => err(
            format!(
                "The deck's daemon did not answer: {error}.{}",
                if was_set {
                    " Run `dot-agent-deck substrate show` to see whether the change was saved."
                } else {
                    ""
                }
            ),
            1,
        ),
        other => err(format!("The deck's daemon answered badly: {other}"), 1),
    }
}

/// The settings as `substrate show` prints them.
pub fn render_settings(view: &SubstrateSettingsView) -> String {
    let width = view.entries.iter().map(|e| e.key.len()).max().unwrap_or(0);
    let mut text = format!("Substrate settings ({})\n", view.file);
    for entry in &view.entries {
        let value = entry.value.as_deref().unwrap_or("");
        let note = match (entry.source, entry.value.is_some(), entry.required) {
            (SettingSource::Set, _, _) => String::new(),
            (SettingSource::Default, true, _) => "  (default)".into(),
            (SettingSource::Default, false, _) => "  (default, decided when connecting)".into(),
            (SettingSource::Unset, _, true) => "  (not set; required)".into(),
            (SettingSource::Unset, _, false) => "  (not set)".into(),
        };
        text.push_str(&format!("  {:width$}  {value}{note}\n", entry.key));
    }
    for problem in &view.problems {
        text.push_str(&format!("problem: {problem}\n"));
    }
    text
}

/// The report as `substrate test` prints it.
pub fn render_report(report: &SubstrateTestReport) -> String {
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
    match client.substrate_settings().await {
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
    match client.set_substrate_setting(key, value).await {
        Ok(GatedQuery::Answered(view)) => out(
            if as_json {
                json(&view)
            } else {
                let shown = view
                    .entry(key)
                    .and_then(|e| e.value.clone())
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
        Err(e) => client_error(e, true),
    }
}

/// `substrate test`: exit 0 when every piece passes, 1 when one does not.
pub async fn run_test(client: &DaemonClient, as_json: bool) -> CliOutput {
    match client.test_substrate_connection().await {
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
