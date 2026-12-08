//! PRD #2662: the desktop's Substrate connection — one deck's Substrate
//! settings, a change to one of them, and the connection check, each asked of
//! that deck's own daemon. The Tauri commands in `lib.rs` resolve the deck,
//! require a compatible link and call these with its client.
//!
//! The settings live in the daemon's `substrate.toml`, on the deck's own
//! machine; nothing here writes `desktop.toml`, and no value of the settings is
//! kept by the app. The shared client withholds every verb from a daemon that
//! does not advertise `substrate-settings`; those answer
//! [`SubstrateReply::Unsupported`] with [`dot_agent_deck::substrate::OLDER_DAEMON`],
//! the sentence the TUI shows too.
//!
//! The check's piece labels, marks and verdicts are the CLI's
//! ([`dot_agent_deck::substrate::check::PieceId::label`],
//! [`dot_agent_deck::substrate::piece_mark`] and the two verdict sentences), put
//! on the reply here so the webview has no copy of its own to drift.

use std::future::Future;
use std::time::Duration;

use dot_agent_deck::daemon_client::{ClientError, DaemonClient, GatedQuery};
use dot_agent_deck::substrate::check::{PieceState, SubstrateTestReport};
use dot_agent_deck::substrate::settings::SubstrateSettingsView;
use serde::Serialize;

use crate::dto::safe_message;

/// The bound on reading or writing the settings.
pub(crate) const SETTINGS_TIMEOUT: Duration = Duration::from_secs(15);
/// The bound on the connection check, which waits up to the router
/// identity's own 30 seconds on top of the cluster calls; the TUI waits the
/// same.
pub(crate) const TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// A deck's answer, or that its daemon predates the settings.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum SubstrateReply<T> {
    Answered { answer: T },
    Unsupported { message: String },
}

/// One piece of the check as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubstratePieceDto {
    /// `settings`, `kubeconfig`, … as the CLI's `--json` names it.
    pub id: String,
    /// The CLI's label (`Control API`, `Router identity's reach`).
    pub label: String,
    /// The CLI's mark: `ok  `, `FAIL`, `skip` or `note`.
    pub mark: String,
    /// `pass`, `fail`, `skipped` or `info`.
    pub state: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

/// The check as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubstrateReportDto {
    pub ok: bool,
    pub atespace: String,
    pub pieces: Vec<SubstratePieceDto>,
    /// The last sentence: the deck can reach Substrate, or it cannot yet.
    pub verdict: String,
}

impl From<&SubstrateTestReport> for SubstrateReportDto {
    fn from(report: &SubstrateTestReport) -> Self {
        let pieces = report
            .pieces
            .iter()
            .map(|piece| SubstratePieceDto {
                id: piece.id.as_str().to_string(),
                label: piece.id.label().to_string(),
                mark: dot_agent_deck::substrate::piece_mark(piece.state).to_string(),
                state: match piece.state {
                    PieceState::Pass => "pass",
                    PieceState::Fail => "fail",
                    PieceState::Skipped => "skipped",
                    PieceState::Info => "info",
                }
                .to_string(),
                message: safe_message(&piece.message),
                remedy: piece.remedy.as_deref().map(safe_message),
            })
            .collect();
        Self {
            ok: report.ok,
            atespace: safe_message(&report.atespace),
            pieces,
            verdict: if report.ok {
                dot_agent_deck::substrate::VERDICT_OK
            } else {
                dot_agent_deck::substrate::VERDICT_NOT_YET
            }
            .to_string(),
        }
    }
}

/// The daemon's refusal in its own words, or why it could not be asked.
fn reason(error: ClientError) -> String {
    match error {
        ClientError::Server(reason) => safe_message(reason),
        other => safe_message(other.to_string()),
    }
}

/// `request`'s answer within `timeout`.
async fn reply<T, U>(
    what: &str,
    timeout: Duration,
    request: impl Future<Output = Result<GatedQuery<T>, ClientError>>,
    shape: impl FnOnce(T) -> U,
) -> Result<SubstrateReply<U>, String> {
    match tokio::time::timeout(timeout, request).await {
        Ok(Ok(GatedQuery::Answered(answer))) => Ok(SubstrateReply::Answered {
            answer: shape(answer),
        }),
        Ok(Ok(GatedQuery::Unsupported)) => Ok(SubstrateReply::Unsupported {
            message: dot_agent_deck::substrate::OLDER_DAEMON.to_string(),
        }),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err(format!(
            "the deck did not answer {what} within {}s",
            timeout.as_secs()
        )),
    }
}

/// The deck's Substrate settings.
pub(crate) async fn settings(
    client: &DaemonClient,
) -> Result<SubstrateReply<SubstrateSettingsView>, String> {
    reply(
        "GetSubstrateSettings",
        SETTINGS_TIMEOUT,
        client.substrate_settings(),
        |view| view,
    )
    .await
}

/// Set `key` to `value` in the deck's settings (empty clears it), answering
/// the settings afterwards. A refusal is the daemon's reason; nothing was
/// written. No pane claim: the desktop is the person's client.
pub(crate) async fn set(
    client: &DaemonClient,
    key: &str,
    value: &str,
) -> Result<SubstrateReply<SubstrateSettingsView>, String> {
    reply(
        "SetSubstrateSetting",
        SETTINGS_TIMEOUT,
        client.set_substrate_setting(key, value),
        |view| view,
    )
    .await
}

/// Run the connection check on the deck's daemon.
pub(crate) async fn test(
    client: &DaemonClient,
) -> Result<SubstrateReply<SubstrateReportDto>, String> {
    reply(
        "TestSubstrateConnection",
        TEST_TIMEOUT,
        client.test_substrate_connection(),
        |report| SubstrateReportDto::from(&report),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use dot_agent_deck::substrate::check::{CheckPiece, PieceId};

    fn piece(id: PieceId, state: PieceState, remedy: Option<&str>) -> CheckPiece {
        CheckPiece {
            id,
            state,
            message: format!("{} said\u{7} so", id.as_str()),
            remedy: remedy.map(str::to_owned),
            missing: vec![],
        }
    }

    #[test]
    fn the_report_carries_the_cli_s_labels_marks_and_verdict() {
        let report = SubstrateTestReport::from_pieces(
            "dot-agent-deck-x".into(),
            vec![
                piece(PieceId::RouterScope, PieceState::Info, None),
                piece(PieceId::Settings, PieceState::Fail, Some("Set it.")),
                piece(PieceId::ControlApi, PieceState::Skipped, None),
            ],
        );
        let dto = SubstrateReportDto::from(&report);
        assert!(!dto.ok);
        assert_eq!(dto.verdict, dot_agent_deck::substrate::VERDICT_NOT_YET);
        let rows: Vec<(&str, &str, &str, &str)> = dto
            .pieces
            .iter()
            .map(|p| {
                (
                    p.id.as_str(),
                    p.label.as_str(),
                    p.mark.as_str(),
                    p.state.as_str(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("settings", "Settings", "FAIL", "fail"),
                ("control_api", "Control API", "skip", "skipped"),
                ("router_scope", "Router identity's reach", "note", "info"),
            ]
        );
        assert_eq!(dto.pieces[0].remedy.as_deref(), Some("Set it."));
        // A control character from the daemon never reaches the webview.
        assert_eq!(dto.pieces[0].message, "settings said so");
    }

    #[test]
    fn a_passing_report_says_the_deck_can_reach_substrate() {
        let report = SubstrateTestReport::from_pieces(
            "a".into(),
            vec![piece(PieceId::Settings, PieceState::Pass, None)],
        );
        assert_eq!(
            SubstrateReportDto::from(&report).verdict,
            dot_agent_deck::substrate::VERDICT_OK
        );
    }

    #[tokio::test]
    async fn an_unsupported_answer_carries_the_older_daemon_sentence() {
        let answer = reply(
            "X",
            Duration::from_secs(1),
            async { Ok::<_, ClientError>(GatedQuery::<u8>::Unsupported) },
            |n| n,
        )
        .await
        .unwrap();
        assert_eq!(
            answer,
            SubstrateReply::Unsupported {
                message: dot_agent_deck::substrate::OLDER_DAEMON.to_string()
            }
        );
    }

    #[tokio::test]
    async fn a_refusal_is_the_daemon_s_reason_and_a_silent_deck_is_bounded() {
        let refused = reply(
            "X",
            Duration::from_secs(1),
            async { Err::<GatedQuery<u8>, _>(ClientError::Server("no\u{1b} way".into())) },
            |n| n,
        )
        .await
        .unwrap_err();
        assert_eq!(refused, "no way");
        let silent = reply(
            "SetSubstrateSetting",
            Duration::from_millis(10),
            std::future::pending::<Result<GatedQuery<u8>, ClientError>>(),
            |n| n,
        )
        .await
        .unwrap_err();
        assert_eq!(
            silent,
            "the deck did not answer SetSubstrateSetting within 0s"
        );
    }
}
