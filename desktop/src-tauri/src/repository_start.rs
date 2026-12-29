//! PRD #2662 M9f: starting from a git repository on a deck in a cluster: the
//! deck reads it, a person reviews what would run, and **Start** approves
//! that. The TUI's half is `src/ui_repository_form.rs`, and what both show is
//! worded in one place, `dot_agent_deck::substrate::repository_review`
//! (CLAUDE.md rule 22).
//!
//! The deck reads the repository and holds the approvals. The webview hands
//! back what it was given ([`RepositoryStart`]) and composes none of it, and
//! the deck refuses a digest that is not what it works out itself.

use std::time::Duration;

use dot_agent_deck::daemon_client::{ClientError, DaemonClient, GatedQuery};
use dot_agent_deck::event::{PreparedOrchestration, ProjectRole};
use dot_agent_deck::substrate::repository::{
    PreparedRepositoryStart, READING_CLIENT_LIMIT, RepositoryAnswer, RepositorySource,
    RepositoryStart, ResolvedRepository, StartAgain,
};
use dot_agent_deck::substrate::repository_review::{self as words, Review};
use dot_agent_deck::substrate::{settings::SizeSettings, sizes};
use serde::Serialize;
use tauri::{State, Webview};

use crate::dto::safe_message;
use crate::terminal::DesktopState;

/// One thing the repository can start: what is shown of it, and the deck's own
/// answer, which the webview hands back unread.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ReviewedStart {
    review: Review,
    start: RepositoryStart,
}

/// What a repository can start.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ReviewedRepository {
    url: String,
    branch: Option<String>,
    commit: String,
    starts: Vec<ReviewedStart>,
}

impl From<ResolvedRepository> for ReviewedRepository {
    fn from(found: ResolvedRepository) -> Self {
        let starts = found.starts.iter().map(|start| ReviewedStart {
            review: words::review(&found, start),
            start: start.clone(),
        });
        Self {
            starts: starts.collect(),
            url: found.url,
            branch: found.branch,
            commit: found.commit,
        }
    }
}

/// What became of a person's start.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StartAnswer {
    Prepared(PreparedRepositoryStart),
    /// The deck does not trust it as it was shown: to be reviewed again.
    Review(ReviewedRepository),
}

async fn deck(state: &DesktopState, deck_id: &str) -> Result<DaemonClient, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    Ok((*daemon.client).clone())
}

/// One command to a deck, its refusal in the deck's own words.
async fn asked<T>(
    client: DaemonClient,
    within: Duration,
    question: impl AsyncFnOnce(DaemonClient) -> Result<GatedQuery<T>, ClientError>,
) -> Result<T, String> {
    match tokio::time::timeout(within, question(client)).await {
        Ok(Ok(GatedQuery::Answered(answer))) => Ok(answer),
        Ok(Ok(GatedQuery::Unsupported)) => Err(words::TOO_OLD.to_string()),
        Ok(Err(ClientError::Server(why))) => Err(plain(&why)),
        Ok(Err(other)) => Err(plain(&other.to_string())),
        Err(_) => Err("the deck did not answer in time".to_string()),
    }
}

fn plain(why: &str) -> String {
    use dot_agent_deck::untrusted_text::{visible, without_substrate_frame};
    let why = dot_agent_deck::daemon_client::without_refusal_labels(why);
    safe_message(visible(&without_substrate_frame(why)))
}

/// Have the deck `deck_id` names read `repository`, for one agent when
/// `command` is given and for its teams otherwise, each of whose agents gets
/// the sandbox `size` names.
#[tauri::command]
pub(crate) async fn desktop_resolve_repository(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    repository: RepositorySource,
    command: Option<String>,
    size: Option<SizeSettings>,
) -> Result<ReviewedRepository, String> {
    crate::ensure_main_webview(&webview)?;
    let size = size.unwrap_or_default();
    resolve_on(deck(&state, &deck_id).await?, repository, command, &size).await
}

async fn resolve_on(
    client: DaemonClient,
    repository: RepositorySource,
    command: Option<String>,
    size: &SizeSettings,
) -> Result<ReviewedRepository, String> {
    // Before the reading, which can take minutes.
    sizes::checked(size)?;
    let found = asked(client, READING_CLIENT_LIMIT, async move |client| {
        client.resolve_repository(repository, command, None).await
    });
    Ok(words::all_with_size(found.await?, size)?.into())
}

/// `start`, one of those the repository at `url` was read to have, with its
/// team's branches named by `base` and `role`, or why they cannot be.
#[tauri::command]
pub(crate) fn desktop_name_repository_branches(
    webview: Webview,
    url: String,
    branch: Option<String>,
    commit: String,
    start: RepositoryStart,
    base: String,
    role: String,
) -> Result<ReviewedStart, String> {
    crate::ensure_main_webview(&webview)?;
    let start = words::with_branches(&start, &base, &role)?;
    let of = ResolvedRepository {
        url,
        branch,
        commit,
        starts: Vec::new(),
    };
    Ok(ReviewedStart {
        review: words::review(&of, &start),
        start,
    })
}

/// Have the deck prepare `start`, which a person approves as the review
/// showed it when it `approves`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn desktop_start_from_repository(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    repository: RepositorySource,
    commit: String,
    start: RepositoryStart,
    approves: bool,
    command: Option<String>,
    task: Option<String>,
    name: Option<String>,
    replaces: Option<String>,
) -> Result<StartAnswer, String> {
    crate::ensure_main_webview(&webview)?;
    // With what did not start closed too.
    let closes = u32::from(replaces.is_some());
    let within = crate::daemon_bridge::DECK_REPLY_TIMEOUT * (1 + closes);
    let answer = asked(deck(&state, &deck_id).await?, within, async move |client| {
        let agent = command.map(|command| (command, None));
        client
            .prepare_repository_start(
                repository,
                commit,
                &start,
                agent,
                task,
                approves,
                name,
                replaces.as_deref(),
            )
            .await
    });
    Ok(match answer.await? {
        RepositoryAnswer::Prepared(prepared) => StartAnswer::Prepared(prepared),
        RepositoryAnswer::Asks(now) => StartAnswer::Review(now.into()),
    })
}

/// PRD #2662 M9h: what the failed start of `agent_id` was given, for the New
/// agent form.
#[tauri::command]
pub(crate) async fn desktop_read_failed_start(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    agent_id: String,
) -> Result<StartAgain, String> {
    crate::ensure_main_webview(&webview)?;
    let within = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    asked(deck(&state, &deck_id).await?, within, async move |client| {
        client.read_start(agent_id).await
    })
    .await
}

/// The start an agent asked for that waits as request `id` with `digest`;
/// with `approve`, approved as it was shown at that revision.
#[tauri::command]
pub(crate) async fn desktop_review_waiting_start(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    id: u64,
    digest: String,
    approve: Option<u64>,
) -> Result<ReviewedRepository, String> {
    crate::ensure_main_webview(&webview)?;
    let within = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    let found = asked(deck(&state, &deck_id).await?, within, async move |client| {
        client.review_waiting_start(id, digest, approve).await
    });
    Ok(found.await?.into())
}

/// Take back the trust in the repository at `url`.
#[tauri::command]
pub(crate) async fn desktop_revoke_repository_trust(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    url: String,
) -> Result<bool, String> {
    crate::ensure_main_webview(&webview)?;
    let within = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    asked(deck(&state, &deck_id).await?, within, async move |client| {
        client.revoke_repository_trust(url).await
    })
    .await
}

/// The team `start` as an orchestration launch takes it. The deck has the
/// commands and the orchestrator's first message.
pub(crate) fn as_prepared(start: &RepositoryStart, project_dir: String) -> PreparedOrchestration {
    PreparedOrchestration {
        context_path: String::new(),
        path: project_dir,
        token: String::new(),
        roles: start
            .roles
            .iter()
            .map(|role| ProjectRole {
                name: role.name.clone(),
                start: role.start,
            })
            .collect(),
        prompt: String::new(),
        on_demand: start.on_demand,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use dot_agent_deck::daemon_protocol::AttachResponse;

    /// A refusal is the deck's sentence, without its internal code in front.
    #[test]
    fn a_refusal_shows_no_code() {
        assert_eq!(
            plain("stale-revision: it changed since"),
            "it changed since"
        );
        assert_eq!(plain("no branch named next"), "no branch named next");
    }

    /// The webview's own copy of the words is the TUI's (CLAUDE.md rule 22).
    #[test]
    fn the_review_uses_the_tuis_words() {
        let copy = include_str!("../../src/lib/repositoryStart.ts");
        let of = "https://github.com/acme/widgets";
        for text in [
            words::READING_NOTE.to_string(),
            words::APPROVES.to_string(),
            words::APPROVED.to_string(),
            words::APPROVE_ONLY.to_string(),
            words::REVOKE.to_string(),
            words::replaces(true, false).to_string(),
            words::replaces(false, false).to_string(),
            words::replaces(false, true).to_string(),
            words::STOPPED_NOTE.to_string(),
            words::revoked(of).replace(of, "${url}"),
            words::denied("team build").replace("team build", "${name}"),
            words::settled("team build").replace("team build", "${name}"),
            words::OPENING.to_string(),
            words::LOOK_AGAIN.to_string(),
            words::REVIEW_TITLE.to_string(),
            words::WAITING_TITLE.to_string(),
            words::ADVANCED.to_string(),
            words::BASE_BRANCH.to_string(),
            words::WORKER_BRANCHES.to_string(),
            words::BRANCHES_NOTE.to_string(),
        ] {
            assert!(
                copy.contains(&text),
                "missing in repositoryStart.ts: {text}"
            );
        }
    }

    /// A deck at `socket` that answers a question about a repository only after
    /// `answers_after`.
    #[cfg(unix)]
    fn slow_deck(socket: &std::path::Path, answers_after: Duration, answer: AttachResponse) {
        use dot_agent_deck::daemon_protocol::{
            CAP_HELLO_FOLLOW_ON, CAP_REPOSITORY_ORCHESTRATION, KIND_RESP, PROTOCOL_VERSION,
            read_frame, write_frame,
        };
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tokio::spawn(async move {
            loop {
                let (mut reader, mut writer) = listener.accept().await.unwrap().0.into_split();
                let answer = answer.clone();
                tokio::spawn(async move {
                    while let Ok(Some((_, asked))) = read_frame(&mut reader).await {
                        let asked: serde_json::Value = serde_json::from_slice(&asked).unwrap();
                        let mut answer = answer.clone();
                        if asked["op"] == "hello" {
                            answer = AttachResponse::hello(PROTOCOL_VERSION);
                            let can = [CAP_HELLO_FOLLOW_ON, CAP_REPOSITORY_ORCHESTRATION];
                            answer.capabilities = Some(can.map(String::from).to_vec());
                        } else {
                            tokio::time::sleep(answers_after).await;
                        }
                        let answer = serde_json::to_vec(&answer).unwrap();
                        let _ = write_frame(&mut writer, KIND_RESP, &answer).await;
                    }
                });
            }
        });
    }

    /// Scenario: a person has a repository read that takes the deck fourteen
    /// minutes. The app waits for it, on every connection it uses; past its
    /// own limit it says that the deck did not answer.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_long_reading_is_waited_for() {
        let minute = Duration::from_secs(60);
        for (takes, read) in [(14 * minute, true), (READING_CLIENT_LIMIT + minute, false)] {
            let dir = tempfile::tempdir().unwrap();
            let socket = dir.path().join("s");
            let mut answer = AttachResponse::ok();
            answer.resolved_repository = Some(ResolvedRepository {
                commit: "a".repeat(40),
                ..Default::default()
            });
            slow_deck(&socket, takes, answer);
            let source = RepositorySource::default();
            let found = resolve_on(
                DaemonClient::new(socket),
                source,
                None,
                &SizeSettings::default(),
            )
            .await;
            match found {
                Ok(found) => assert!(read && found.commit == "a".repeat(40)),
                Err(why) => assert!(!read && why.contains("did not answer in time"), "{why}"),
            }
        }
    }
}
