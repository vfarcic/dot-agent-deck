//! PRD #2662: the desktop's Substrate connection — one deck's Substrate
//! settings, a change to one of them, and the connection check, each asked of
//! that deck's own daemon. The Tauri commands in `lib.rs` resolve the deck,
//! require a compatible link and call these with its client.
//!
//! The settings live in the daemon's `substrate.toml`, on the deck itself;
//! nothing here writes `desktop.toml`, and no value of the settings is
//! kept by the app. The shared client withholds every verb from a daemon that
//! does not advertise `cluster-deck`; those answer
//! [`SubstrateReply::Unsupported`] with [`ONLY_IN_A_CLUSTER`], the sentence the
//! TUI shows too.
//!
//! The check's piece labels, marks and verdicts are the CLI's
//! ([`dot_agent_deck::substrate::check::PieceId::label`],
//! [`dot_agent_deck::substrate::piece_mark`] and the two verdict sentences), put
//! on the reply here so the webview has no copy of its own to drift.

use std::future::Future;
use std::time::Duration;

use dot_agent_deck::cluster_link::registry::ClusterDeckEntry;
use dot_agent_deck::cluster_setup::manage::target_of;
use dot_agent_deck::daemon_client::{ClientError, DaemonClient, GatedQuery};
use dot_agent_deck::substrate::SaveFailure;
use dot_agent_deck::substrate::check::{PieceState, SubstrateTestReport};
use dot_agent_deck::substrate::cluster_deck::ONLY_IN_A_CLUSTER;
use dot_agent_deck::substrate::settings::SubstrateSettingsView;
use serde::Serialize;

use crate::dto::safe_message;

/// The bound on reading or writing the settings: the CLI's and the TUI's.
pub(crate) const SETTINGS_TIMEOUT: Duration = dot_agent_deck::substrate::SETTINGS_TIMEOUT;
/// The bound on the connection check, longer than the daemon's own budget
/// for it: the CLI's and the TUI's.
pub(crate) const TEST_TIMEOUT: Duration = dot_agent_deck::substrate::TEST_TIMEOUT;

/// A deck's answer, or that it is not a deck in a cluster. A change
/// ([`set`]) can also be `Unconfirmed`: the request went out, or may have,
/// and no readable answer came back, so it may or may not have been saved;
/// `message` is the sentence the TUI shows for the same outcome.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum SubstrateReply<T> {
    Answered { answer: T },
    Unsupported { message: String },
    Unconfirmed { message: String },
}

/// The reply for a deck that is not in a cluster.
fn not_in_a_cluster<T>() -> SubstrateReply<T> {
    SubstrateReply::Unsupported {
        message: format!("{ONLY_IN_A_CLUSTER}."),
    }
}

/// One piece of the check as the webview shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SubstratePieceDto {
    /// `settings`, `control_api`, … as the CLI's `--json` names it.
    pub id: String,
    /// The CLI's label (`Control API`, `Router identity's reach`).
    pub label: String,
    /// The CLI's mark: `ok  `, `FAIL`, `skip`, `note` or `warn`.
    pub mark: String,
    /// `pass`, `fail`, `skipped`, `info` or `warn`; a state this build does
    /// not know is sent as `info`.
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
        // PRD #2662 M5c fix round 2 (A2): the same escaping the CLI and the
        // TUI show the report with, then the message bound.
        let report = &report.for_person();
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
                    PieceState::Info | PieceState::Unknown => "info",
                    PieceState::Warn => "warn",
                }
                .to_string(),
                message: escaped_message(&piece.message),
                remedy: piece.remedy.as_deref().map(escaped_message),
            })
            .collect();
        Self {
            ok: report.ok,
            atespace: escaped_message(&report.atespace),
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

/// Text a cluster, the settings file or the daemon may have written: escaped as the CLI and the TUI escape it, direction characters
/// included, then bounded (PRD #2662 M5c fix rounds 3 and 4, A3-2, R4-3,
/// A4-4). The text this module passes on from a cluster, the settings file or
/// the daemon goes through it; its own sentences are not. A person reads it, so
/// Substrate's words lose the frame they carry for agents.
fn escaped_message(text: impl AsRef<str>) -> String {
    use dot_agent_deck::untrusted_text::{escape_control_and_bidi, without_substrate_frame};
    safe_message(escape_control_and_bidi(&without_substrate_frame(
        text.as_ref(),
    )))
}

/// The daemon's refusal in its own words, or why it could not be asked,
/// escaped: either can quote a cluster (fix round 3, R3-3).
fn reason(error: ClientError) -> String {
    match error {
        ClientError::Server(reason) => escaped_message(reason),
        other => escaped_message(other.to_string()),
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
        Ok(Ok(GatedQuery::Unsupported)) => Ok(not_in_a_cluster()),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err(format!(
            "the deck did not answer {what} within {}s",
            timeout.as_secs()
        )),
    }
}

/// `view` with the text a daemon sent escaped before the webview shows it
/// ([`escaped_message`]). A hand-edited `substrate.toml` on a remote deck is
/// the source this guards against. Escaped, never stripped (PRD #2662 M5c
/// fix round 4, A4-2): a value stripped of a hidden character reads as
/// another.
fn scrubbed(mut view: SubstrateSettingsView) -> SubstrateSettingsView {
    view.file = escaped_message(&view.file);
    for entry in &mut view.entries {
        entry.key = escaped_message(&entry.key);
        entry.value = entry.value.as_deref().map(escaped_message);
        entry.description = escaped_message(&entry.description);
    }
    view.problems = view.problems.iter().map(escaped_message).collect();
    view
}

/// The deck's Substrate settings.
pub(crate) async fn settings(
    client: &DaemonClient,
) -> Result<SubstrateReply<SubstrateSettingsView>, String> {
    reply(
        "GetSubstrateSettings",
        SETTINGS_TIMEOUT,
        client.substrate_settings(),
        scrubbed,
    )
    .await
}

/// Set `key` to `value` in the deck's settings (empty clears it), answering
/// the settings afterwards. A refusal is the daemon's reason; nothing was
/// written. A change that never left the app (the deck could not be reached,
/// the capability exchange failed or ran out of time, or the request was too
/// big to send) is refused too, with
/// [`dot_agent_deck::substrate::save_not_sent_reason`]: nothing was written,
/// and the panel keeps the edit open. A request that went out and got no
/// readable answer in time is [`SubstrateReply::Unconfirmed`], not a refusal:
/// the daemon may have written it. No pane claim: the desktop is the person's
/// client.
pub(crate) async fn set(
    client: &DaemonClient,
    key: &str,
    value: &str,
) -> Result<SubstrateReply<SubstrateSettingsView>, String> {
    set_outcome(
        key,
        dot_agent_deck::substrate::save_within(client, key, value, SETTINGS_TIMEOUT).await,
    )
}

/// [`set`]'s reply to how the save of `key` ended.
fn set_outcome(
    key: &str,
    outcome: Result<GatedQuery<SubstrateSettingsView>, SaveFailure>,
) -> Result<SubstrateReply<SubstrateSettingsView>, String> {
    use dot_agent_deck::substrate::{
        save_failure_why, save_not_sent_reason, save_unconfirmed_sentence,
    };
    match outcome {
        Ok(GatedQuery::Answered(view)) => Ok(SubstrateReply::Answered {
            answer: scrubbed(view),
        }),
        Ok(GatedQuery::Unsupported) => Ok(not_in_a_cluster()),
        Err(SaveFailure::Refused(reason)) => Err(escaped_message(reason)),
        Err(SaveFailure::NotSent(error)) => Err(escaped_message(save_not_sent_reason(
            &save_failure_why(&error),
        ))),
        Err(SaveFailure::Unconfirmed(error)) => Ok(SubstrateReply::Unconfirmed {
            message: escaped_message(save_unconfirmed_sentence(key, &save_failure_why(&error))),
        }),
    }
}

/// PRD #2662 M5a: how long an allow may take: the daemon rewrites the
/// agents' network policies in the cluster.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(60);

/// PRD #2662 M5a: allow `host` through agent `agent`'s network, or every
/// agent's on the deck when `agent` is `None`. `Unsupported` for a
/// deck that is not in a cluster.
pub(crate) async fn allow(
    client: &DaemonClient,
    host: &str,
    agent: Option<&str>,
) -> Result<SubstrateReply<bool>, String> {
    use dot_agent_deck::daemon_protocol::AllowScope;
    let scope = if agent.is_some() {
        AllowScope::Agent
    } else {
        AllowScope::Deck
    };
    match tokio::time::timeout(
        ALLOW_TIMEOUT,
        client.allow_substrate_host(agent, host, scope),
    )
    .await
    {
        Ok(Ok(GatedQuery::Answered(_))) => Ok(SubstrateReply::Answered { answer: true }),
        Ok(Ok(GatedQuery::Unsupported)) => Ok(not_in_a_cluster()),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err(format!(
            "the deck did not answer the allow within {}s",
            ALLOW_TIMEOUT.as_secs()
        )),
    }
}

/// Run the connection check on the deck's daemon. `deck` is its registry
/// row when it is one in a cluster, whose cluster the commands in the report
/// are pointed at.
pub(crate) async fn test(
    client: &DaemonClient,
    deck: Option<&ClusterDeckEntry>,
) -> Result<SubstrateReply<SubstrateReportDto>, String> {
    reply(
        "TestSubstrateConnection",
        TEST_TIMEOUT,
        client.test_substrate_connection(),
        |report| report_dto(&report, deck),
    )
    .await
}

/// `report` of `deck` as the webview shows it.
fn report_dto(report: &SubstrateTestReport, deck: Option<&ClusterDeckEntry>) -> SubstrateReportDto {
    match deck {
        Some(deck) => SubstrateReportDto::from(&report.for_cluster(&target_of(deck))),
        None => SubstrateReportDto::from(report),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The report of a deck in a cluster reaches the webview with the deck's
    /// saved kubeconfig and context in its command; a deck with no registry
    /// row keeps it as it was sent.
    #[test]
    fn a_report_s_command_names_the_deck_s_cluster() {
        use dot_agent_deck::substrate::check::{AtespaceFinding, atespace_piece};
        use dot_agent_deck::substrate::control::ControlError;
        let missing = AtespaceFinding::Failed(ControlError::NotFound("no".into()));
        let report = SubstrateTestReport::from_pieces(
            "ns-a".into(),
            vec![atespace_piece("ns-a", "deck", &missing)],
        );
        let deck = ClusterDeckEntry {
            kubeconfig: Some("/home/dev/prod-config".into()),
            context: "prod-east".into(),
            ..crate::cluster_decks::tests::deck("team-deck", "k7m2q4xa")
        };
        let remedy = |deck| report_dto(&report, deck).pieces[0].remedy.clone().unwrap();
        assert!(
            remedy(Some(&deck)).contains("kubectl ate --kubeconfig /home/dev/prod-config --context prod-east create atespace ns-a"),
            "{}",
            remedy(Some(&deck))
        );
        assert!(remedy(None).contains("`kubectl ate create atespace ns-a`"));
    }

    /// PRD #2662 M5c fix round 4 (R4-3, A4-4): a refused, unsent or
    /// unconfirmed save is escaped as every other diagnostic is.
    #[test]
    fn a_save_s_failure_is_escaped() {
        let refused = set_outcome(
            "image",
            Err(SaveFailure::Refused(
                "\"repo/img\u{202e}gnp\u{1b}[2J\" is not pinned".into(),
            )),
        )
        .unwrap_err();
        assert_eq!(refused, "\"repo/img\\u{202e}gnp\\u{1b}[2J\" is not pinned");
    }

    /// Fix round 3 (A3-2, R3-3): the daemon's refusal is escaped as the CLI
    /// and the TUI escape it, direction characters included.
    #[test]
    fn a_refusal_quoting_a_cluster_is_escaped() {
        assert_eq!(
            reason(ClientError::Server(
                "no role on pr\u{202e}od\u{1b}[2J".into()
            )),
            "no role on pr\\u{202e}od\\u{1b}[2J"
        );
    }

    use dot_agent_deck::substrate::check::{CheckPiece, PieceId};

    fn piece(id: PieceId, state: PieceState, remedy: Option<&str>) -> CheckPiece {
        CheckPiece {
            id,
            state,
            message: format!("{} said\u{7} so", id.as_str()),
            remedy: remedy.map(str::to_owned),
        }
    }

    #[test]
    fn the_report_carries_the_cli_s_labels_marks_and_verdict() {
        let report = SubstrateTestReport::from_pieces(
            "deck-x".into(),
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
        // The bell a daemon's message carried is shown escaped, as the CLI
        // and the TUI show it (PRD #2662 M5c fix round 2, A2).
        assert_eq!(dto.pieces[0].message, "settings said\\u{7} so");
    }

    /// Scenario: Substrate refuses the connection check and an allow, its reason framed for agents. The report row and the allow's error read as plain sentences in the app.
    #[test]
    fn substrate_s_reason_reads_without_its_frame() {
        let why = dot_agent_deck::untrusted_text::mark_substrate_text("the quota is 10 actors");
        let mut failed = piece(PieceId::ControlApi, PieceState::Fail, None);
        failed.message = format!("It answered with an error: {why}");
        let report = SubstrateTestReport::from_pieces("deck-x".into(), vec![failed]);
        assert_eq!(
            SubstrateReportDto::from(&report).pieces[0].message,
            "It answered with an error: the quota is 10 actors"
        );
        assert_eq!(
            reason(ClientError::Server(format!("not allowed: {why}"))),
            "not allowed: the quota is 10 actors"
        );
    }

    /// PRD #2662 M5c fix round 2 (A2): the report's sentences quote a
    /// server, so the webview gets them with their control and bidi
    /// characters escaped, by the same function the CLI and the TUI use.
    #[test]
    fn the_report_quoting_a_hostile_server_is_escaped() {
        let hostile = "The control API said x\u{1b}]52;c;aGk=\u{7}\u{202e}y.";
        let report = SubstrateTestReport::from_pieces(
            "ns\u{1b}[2J".into(),
            vec![CheckPiece {
                id: PieceId::ControlApi,
                state: PieceState::Pass,
                message: hostile.into(),
                remedy: Some("fix\u{1b}[31m it".into()),
            }],
        );
        let dto = SubstrateReportDto::from(&report);
        for text in [
            dto.atespace.as_str(),
            dto.pieces[0].message.as_str(),
            dto.pieces[0].remedy.as_deref().unwrap_or_default(),
        ] {
            assert!(
                !text
                    .chars()
                    .any(|c| c.is_control()
                        || dot_agent_deck::untrusted_text::is_bidi_format_char(c)),
                "{text:?}"
            );
        }
        assert!(
            dto.pieces[0]
                .message
                .contains("x\\u{1b}]52;c;aGk=\\u{7}\\u{202e}y")
        );
    }

    #[test]
    fn the_settings_a_daemon_sends_are_scrubbed_before_the_webview() {
        use dot_agent_deck::substrate::settings::{SettingEntry, SettingSource};
        let view = SubstrateSettingsView {
            file: "/cfg/sub\u{202e}strate.toml".into(),
            entries: vec![SettingEntry {
                key: "image".into(),
                value: Some("img\u{1b}[31m:1\u{202e}".into()),
                source: SettingSource::Set,
                description: "The\u{7} image.".into(),
            }],
            problems: vec!["size.cpu: \u{1b}bad\nsecond line".into()],
            being_removed: false,
        };
        let shown = scrubbed(view);
        // PRD #2662 M5c fix round 4 (A4-2, A4-4): escaped, never stripped. A
        // stripped value can read, and be compared, as another one.
        assert_eq!(shown.file, "/cfg/sub\\u{202e}strate.toml");
        assert_eq!(
            shown.entries[0].value.as_deref(),
            Some("img\\u{1b}[31m:1\\u{202e}")
        );
        assert_eq!(shown.entries[0].description, "The\\u{7} image.");
        assert_eq!(shown.problems, ["size.cpu: \\u{1b}bad\\nsecond line"]);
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
    async fn an_unsupported_answer_says_the_deck_is_not_in_a_cluster() {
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
                message: "Agents run in Substrate only on a deck installed in the cluster.".into()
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
        // Escaped, as the CLI and the TUI show it (fix round 3, A3-2, R3-3).
        assert_eq!(refused, "no\\u{1b} way");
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

    /// A change the daemon committed but whose answer missed the deadline
    /// is unconfirmed, in the TUI's words, not a refusal; a refusal stays
    /// the daemon's reason, and a lost connection after sending is
    /// unconfirmed too.
    #[tokio::test]
    async fn a_change_whose_answer_misses_the_deadline_is_unconfirmed() {
        use dot_agent_deck::substrate::save_staged;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let committed = Arc::new(AtomicBool::new(false));
        let late = set_outcome(
            "image",
            save_staged(Duration::from_millis(20), async { Ok(Some(())) }, |()| {
                let committed = committed.clone();
                async move {
                    committed.store(true, Ordering::SeqCst);
                    std::future::pending::<Result<SubstrateSettingsView, ClientError>>().await
                }
            })
            .await,
        )
        .unwrap();
        assert!(
            committed.load(Ordering::SeqCst),
            "the stand-in daemon wrote it"
        );
        assert_eq!(
            late,
            SubstrateReply::Unconfirmed {
                message: dot_agent_deck::substrate::save_unconfirmed_sentence(
                    "image",
                    "the deck did not answer within 0s"
                ),
            }
        );
        let SubstrateReply::Unconfirmed { message } = late else {
            unreachable!()
        };
        assert!(
            message.starts_with("image was not confirmed:")
                && message.contains("may or may not have been saved"),
            "{message}"
        );

        let cut = set_outcome(
            "image",
            Err(SaveFailure::Unconfirmed(ClientError::Unanswered(
                "the connection broke".into(),
            ))),
        )
        .unwrap();
        assert!(matches!(cut, SubstrateReply::Unconfirmed { .. }), "{cut:?}");

        let refused = set_outcome(
            "image",
            Err(SaveFailure::Refused("a tag alone is not a digest".into())),
        )
        .unwrap_err();
        assert_eq!(refused, "a tag alone is not a digest");
    }

    /// A change that never left the app — its capability exchange stalled
    /// past the deadline — is a refusal saying it was not sent, so the panel
    /// keeps the edit open; it is not unconfirmed (PR #2732 review).
    #[tokio::test]
    async fn a_change_that_was_not_sent_is_refused_as_not_sent() {
        let stalled = set_outcome(
            "image",
            dot_agent_deck::substrate::save_staged(
                Duration::from_millis(20),
                std::future::pending::<Result<Option<()>, ClientError>>(),
                |()| async {
                    Err::<SubstrateSettingsView, _>(ClientError::Server("never sent".into()))
                },
            )
            .await,
        )
        .unwrap_err();
        assert_eq!(
            stalled,
            "it was not sent to the deck (the deck did not answer within 0s). The edit is still open: save it again."
        );
    }
}
