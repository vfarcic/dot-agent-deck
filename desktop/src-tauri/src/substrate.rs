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
use dot_agent_deck::substrate::SaveFailure;
use dot_agent_deck::substrate::check::{PieceState, SubstrateTestReport};
use dot_agent_deck::substrate::settings::SubstrateSettingsView;
use serde::Serialize;

use crate::dto::{safe_display_text, safe_message};

/// The bound on reading or writing the settings: the CLI's and the TUI's.
pub(crate) const SETTINGS_TIMEOUT: Duration = dot_agent_deck::substrate::SETTINGS_TIMEOUT;
/// The bound on the connection check, longer than the daemon's own budget
/// for it: the CLI's and the TUI's.
pub(crate) const TEST_TIMEOUT: Duration = dot_agent_deck::substrate::TEST_TIMEOUT;

/// A deck's answer, or that its daemon predates the settings. A change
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
        // PRD #2662 M5c fix round 2 (A2): the same escaping the CLI and the
        // TUI show the report with, then the message bound.
        let report = &report.for_display();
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

/// Text a kubeconfig or a cluster may have written, for the guide's
/// diagnostics: escaped as the CLI and the TUI escape it, direction
/// characters included, then bounded (PRD #2662 M5c fix round 3, A3-2).
fn escaped_message(text: impl AsRef<str>) -> String {
    safe_message(dot_agent_deck::untrusted_text::escape_control_and_bidi(
        text.as_ref(),
    ))
}

/// The daemon's refusal in its own words, or why it could not be asked,
/// escaped: either can quote a kubeconfig or a cluster (fix round 3, R3-3).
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

/// `view` with the text a daemon sent scrubbed before the webview shows it:
/// a value, the settings file's path and a description are one line, with
/// control and bidi characters removed ([`safe_display_text`]); a problem
/// keeps its line breaks and loses other control characters
/// ([`safe_message`]). A hand-edited `substrate.toml` on a remote deck is the
/// source this guards against.
fn scrubbed(mut view: SubstrateSettingsView) -> SubstrateSettingsView {
    view.file = safe_display_text(&view.file);
    for entry in &mut view.entries {
        entry.key = safe_display_text(&entry.key);
        entry.value = entry.value.as_deref().map(safe_display_text);
        entry.description = safe_display_text(&entry.description);
        if let Some(step) = entry.step.as_mut() {
            step.title = safe_display_text(&step.title);
        }
    }
    // PRD #2662 M5c: the guide's step words, shown as they are.
    for step in &mut view.steps {
        step.title = safe_display_text(&step.title);
        step.intro = safe_display_text(&step.intro);
    }
    view.problems = view.problems.iter().map(safe_message).collect();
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
        Ok(GatedQuery::Unsupported) => Ok(SubstrateReply::Unsupported {
            message: dot_agent_deck::substrate::OLDER_DAEMON.to_string(),
        }),
        Err(SaveFailure::Refused(reason)) => Err(safe_message(reason)),
        Err(SaveFailure::NotSent(error)) => Err(safe_message(save_not_sent_reason(
            &save_failure_why(&error),
        ))),
        Err(SaveFailure::Unconfirmed(error)) => Ok(SubstrateReply::Unconfirmed {
            message: safe_message(save_unconfirmed_sentence(
                &safe_display_text(key),
                &save_failure_why(&error),
            )),
        }),
    }
}

/// PRD #2662 M5a: how long an allow may take: the daemon rewrites the
/// agents' network policies in the cluster.
const ALLOW_TIMEOUT: Duration = Duration::from_secs(60);

/// PRD #2662 M5a: allow `host` through agent `agent`'s network, or every
/// agent's on the deck when `agent` is `None`. `Unsupported` when the
/// daemon does not advertise `substrate-network`.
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
        Ok(Ok(GatedQuery::Unsupported)) => Ok(SubstrateReply::Unsupported {
            message: ALLOW_OLDER_DAEMON.to_string(),
        }),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err(format!(
            "the deck did not answer the allow within {}s",
            ALLOW_TIMEOUT.as_secs()
        )),
    }
}

/// PRD #2662 M5a: what an allow says to a daemon too old to take one.
pub(crate) const ALLOW_OLDER_DAEMON: &str = "This deck's daemon cannot allow hosts: it is older than this app. Restart it on this version (dot-agent-deck daemon restart), then try again.";

/// PRD #2662 M5b: longer than the deck's own 30 seconds for an agent's work,
/// so its answer arrives.
const WORK_TIMEOUT: Duration = Duration::from_secs(40);

/// PRD #2662 M5b: what fetching work says to a daemon too old for it.
pub(crate) const WORK_OLDER_DAEMON: &str = "This deck's daemon does not keep agents' work: it is older than this app. Restart it on this version (dot-agent-deck daemon restart), then try again.";

/// PRD #2662 M5b: bring agent `agent`'s work into the deck's repository now.
/// An error says why it is not all there.
pub(crate) async fn fetch_work(
    client: &DaemonClient,
    agent: &str,
) -> Result<SubstrateReply<bool>, String> {
    match tokio::time::timeout(WORK_TIMEOUT, client.fetch_agent_work(agent, true)).await {
        Ok(Ok(GatedQuery::Answered(work))) => match work.error {
            None => Ok(SubstrateReply::Answered { answer: true }),
            Some(why) => Err(safe_message(format!("the work was not saved: {why}"))),
        },
        Ok(Ok(GatedQuery::Unsupported)) => Ok(SubstrateReply::Unsupported {
            message: WORK_OLDER_DAEMON.to_string(),
        }),
        Ok(Err(error)) => Err(reason(error)),
        Err(_) => Err(format!(
            "the deck did not answer within {}s",
            WORK_TIMEOUT.as_secs()
        )),
    }
}

/// PRD #2662 M5b: how long the New agent form waits for its note.
const NOTE_TIMEOUT: Duration = Duration::from_secs(15);

/// PRD #2662 M5b: what an agent in Substrate does not get of directory
/// `path`. The form works without it, so a deck that cannot say is `None`.
pub(crate) async fn project_note(client: &DaemonClient, path: &str) -> Option<String> {
    match tokio::time::timeout(NOTE_TIMEOUT, client.project_preview(path)).await {
        Ok(Ok(GatedQuery::Answered(Some(preview)))) => preview.note(),
        _ => None,
    }
}

/// PRD #2662 M5c: what the guide's proposals say to a daemon that can be set
/// up but cannot propose values (it predates `substrate-setup`): the guide
/// asks for them as typed fields.
pub(crate) const SETUP_OLDER_DAEMON: &str = "This deck's daemon cannot look up values for the guide: it is older than this app. Type them, or restart it on this version (dot-agent-deck daemon restart).";

/// PRD #2662 M5c: how long the guide waits for the cluster's addresses,
/// longer than the daemon's own bound on discovery so its answer arrives.
const DISCOVERY_WAIT: Duration =
    Duration::from_secs(dot_agent_deck::substrate::discovery::DISCOVERY_TIMEOUT.as_secs() + 10);

/// A gated answer within `timeout`, `Unsupported` worded with
/// [`SETUP_OLDER_DAEMON`].
async fn setup_reply<T, U>(
    what: &str,
    timeout: Duration,
    request: impl Future<Output = Result<GatedQuery<T>, ClientError>>,
    shape: impl FnOnce(T) -> U,
) -> Result<SubstrateReply<U>, String> {
    match reply(what, timeout, request, shape).await? {
        SubstrateReply::Unsupported { .. } => Ok(SubstrateReply::Unsupported {
            message: SETUP_OLDER_DAEMON.to_string(),
        }),
        other => Ok(other),
    }
}

/// `contexts` as the webview gets them. A context name is a value the guide
/// saves, so it is never rewritten: one holding a control or direction
/// character is not offered at all, and a problem line says why, as the CLI
/// and the TUI say it (PRD #2662 M5c fix round 3, A3-1). The webview shows
/// `files` and the problems as text, escaped (A3-2).
fn scrubbed_contexts(
    mut contexts: dot_agent_deck::substrate::discovery::KubeContexts,
) -> dot_agent_deck::substrate::discovery::KubeContexts {
    use dot_agent_deck::substrate::discovery::{context_not_offered, offerable};
    let not_offered: Vec<String> = contexts
        .not_offered()
        .map(|name| safe_message(context_not_offered(name)))
        .collect();
    contexts.files = contexts.files.iter().map(escaped_message).collect();
    contexts.contexts.retain(|name| offerable(name));
    contexts.current = contexts.current.filter(|name| offerable(name));
    contexts.problems = contexts.problems.iter().map(escaped_message).collect();
    contexts.problems.extend(not_offered);
    contexts
}

/// `found` as the webview gets it, as [`scrubbed_contexts`]: an address the
/// guide does not offer is dropped with a note saying why.
fn scrubbed_discovery(
    mut found: dot_agent_deck::substrate::discovery::SubstrateDiscovery,
) -> dot_agent_deck::substrate::discovery::SubstrateDiscovery {
    use dot_agent_deck::substrate::discovery::{address_not_offered, offerable};
    found.notes = found.notes.iter().map(escaped_message).collect();
    for (key, address) in [
        ("control_api", &mut found.control_api),
        ("router", &mut found.router),
    ] {
        if let Some(refused) = address.take_if(|a| !offerable(a)) {
            found
                .notes
                .push(safe_message(address_not_offered(key, &refused)));
        }
    }
    found
}

/// PRD #2662 M5c: the contexts of the kubeconfig at `kubeconfig` on the
/// deck's machine (`None`: the saved setting, else the daemon's own lookup),
/// for the guide's Cluster step.
pub(crate) async fn kube_contexts(
    client: &DaemonClient,
    kubeconfig: Option<&str>,
) -> Result<SubstrateReply<dot_agent_deck::substrate::discovery::KubeContexts>, String> {
    setup_reply(
        "ListKubeContexts",
        SETTINGS_TIMEOUT,
        client.list_kube_contexts(kubeconfig),
        scrubbed_contexts,
    )
    .await
}

/// PRD #2662 M5c: the control API and router addresses the cluster of the
/// saved kubeconfig and context exposes, for the guide's Addresses step.
pub(crate) async fn discover(
    client: &DaemonClient,
) -> Result<SubstrateReply<dot_agent_deck::substrate::discovery::SubstrateDiscovery>, String> {
    setup_reply(
        "DiscoverSubstrate",
        DISCOVERY_WAIT,
        client.discover_substrate(),
        scrubbed_discovery,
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

    /// PRD #2662 M5c: a remote deck's kubeconfig and cluster are the source
    /// of the guide's proposals, so their words are scrubbed before the
    /// webview shows them, as the settings are.
    #[test]
    fn the_guide_s_proposals_are_scrubbed() {
        let contexts = scrubbed_contexts(dot_agent_deck::substrate::discovery::KubeContexts {
            files: vec!["/home/dev/.kube/con\u{202e}fig".into()],
            contexts: vec!["kind-dev".into(), "kind-\u{1b}[31mdev".into()],
            current: Some("kind-dev".into()),
            problems: vec!["bad\u{1b} file\nsecond line".into()],
        });
        assert_eq!(contexts.files, ["/home/dev/.kube/con\\u{202e}fig"]);
        assert_eq!(contexts.contexts, ["kind-dev"]);
        assert_eq!(contexts.current.as_deref(), Some("kind-dev"));
        assert_eq!(
            contexts.problems,
            [
                "bad\\u{1b} file\\nsecond line",
                "The context kind-\\u{1b}[31mdev is not offered: its name holds control or direction characters. Rename it in the kubeconfig to use it.",
            ]
        );
        let found = scrubbed_discovery(dot_agent_deck::substrate::discovery::SubstrateDiscovery {
            control_api: Some("api.test:443".into()),
            router: Some("router.test:\u{7}443".into()),
            notes: vec!["picked\u{1b} the NodePort".into()],
        });
        assert_eq!(found.control_api.as_deref(), Some("api.test:443"));
        assert_eq!(found.router, None);
        assert_eq!(found.notes[0], "picked\\u{1b} the NodePort");
        assert!(found.notes[1].starts_with(
            "The router address the cluster gave, router.test:\\u{7}443, is not offered"
        ));
    }
    /// PRD #2662 M5c fix round 3 (A3-1): two contexts whose names differ by
    /// a control character, the odd one current. Stripping it would make it
    /// read, and be saved, as the other; the guide offers only the plain one
    /// and says why the other is not offered.
    #[test]
    fn a_context_that_differs_by_a_control_character_is_not_offered_as_another() {
        let contexts = scrubbed_contexts(dot_agent_deck::substrate::discovery::KubeContexts {
            files: vec![],
            contexts: vec!["prod".into(), "pr\u{7}od".into(), "dev\u{202e}".into()],
            current: Some("pr\u{7}od".into()),
            problems: vec![],
        });
        assert_eq!(contexts.contexts, ["prod"]);
        assert_eq!(
            contexts.current, None,
            "the current context is not proposed"
        );
        assert_eq!(
            contexts.problems,
            [
                "The context pr\\u{7}od is not offered: its name holds control or direction characters. Rename it in the kubeconfig to use it.",
                "The context dev\\u{202e} is not offered: its name holds control or direction characters. Rename it in the kubeconfig to use it.",
            ]
        );
        let found = scrubbed_discovery(dot_agent_deck::substrate::discovery::SubstrateDiscovery {
            control_api: Some("api.\u{202e}test:443".into()),
            router: Some("router.test:443".into()),
            notes: vec!["picked\u{202e} the NodePort".into()],
        });
        assert_eq!(found.control_api, None);
        assert_eq!(found.router.as_deref(), Some("router.test:443"));
        assert_eq!(
            found.notes,
            [
                "picked\\u{202e} the NodePort",
                "The control_api address the cluster gave, api.\\u{202e}test:443, is not offered: it holds control or direction characters. Type the address.",
            ]
        );
    }

    /// Fix round 3 (A3-2, R3-3): the daemon's refusal is escaped as the CLI
    /// and the TUI escape it, direction characters included.
    #[test]
    fn a_refusal_quoting_a_kubeconfig_is_escaped() {
        assert_eq!(
            reason(ClientError::Server(
                "no context pr\u{202e}od\u{1b}[2J".into()
            )),
            "no context pr\\u{202e}od\\u{1b}[2J"
        );
    }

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
        // The bell a daemon's message carried is shown escaped, as the CLI
        // and the TUI show it (PRD #2662 M5c fix round 2, A2).
        assert_eq!(dto.pieces[0].message, "settings said\\u{7} so");
    }

    /// PRD #2662 M5c fix round 2 (A2): the report's sentences quote a
    /// kubeconfig, so the webview gets them with their control and bidi
    /// characters escaped, by the same function the CLI and the TUI use.
    #[test]
    fn the_report_quoting_a_hostile_kubeconfig_is_escaped() {
        let hostile = "Using /k/config, context x\u{1b}]52;c;aGk=\u{7}\u{202e}y, with a token.";
        let report = SubstrateTestReport::from_pieces(
            "ns\u{1b}[2J".into(),
            vec![CheckPiece {
                id: PieceId::Kubeconfig,
                state: PieceState::Pass,
                message: hostile.into(),
                remedy: Some("fix\u{1b}[31m it".into()),
                missing: vec![],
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
                required: true,
                description: "The\u{7} image.".into(),
                step: Some(dot_agent_deck::substrate::settings::SetupStep {
                    order: 4,
                    title: "Im\u{202e}age".into(),
                }),
            }],
            problems: vec!["size.cpu: \u{1b}bad\nsecond line".into()],
            steps: vec![dot_agent_deck::substrate::settings::SetupStepInfo {
                order: 4,
                title: "Im\u{1b}age".into(),
                intro: "Pick\u{7} one.".into(),
            }],
        };
        let shown = scrubbed(view);
        assert_eq!(shown.file, "/cfg/substrate.toml");
        assert_eq!(shown.entries[0].value.as_deref(), Some("img[31m:1"));
        assert_eq!(shown.entries[0].description, "The image.");
        assert_eq!(shown.problems, ["size.cpu: bad\nsecond line"]);
        // PRD #2662 M5c: the guide's step words are scrubbed too.
        assert_eq!(shown.entries[0].step.as_ref().unwrap().title, "Image");
        assert_eq!(shown.steps[0].title, "Image");
        assert_eq!(shown.steps[0].intro, "Pick one.");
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
