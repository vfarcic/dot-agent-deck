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

use dot_agent_deck::daemon_client::{ClientError, GatedQuery};
use dot_agent_deck::event::{AgentType, PreparedOrchestration, ProjectRole};
use dot_agent_deck::substrate::repository::{
    PreparedRepositoryStart, READING_CLIENT_LIMIT, RepositorySource, RepositoryStart,
};
use dot_agent_deck::substrate::repository_review::{self as words, Review};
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
    commit: String,
    starts: Vec<ReviewedStart>,
}

/// One command to a deck, its refusal in the deck's own words.
async fn asked<T>(
    state: &DesktopState,
    deck_id: &str,
    within: Duration,
    question: impl AsyncFnOnce(
        dot_agent_deck::daemon_client::DaemonClient,
    ) -> Result<GatedQuery<T>, ClientError>,
) -> Result<T, String> {
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    match tokio::time::timeout(within, question((*daemon.client).clone())).await {
        Ok(Ok(GatedQuery::Answered(answer))) => Ok(answer),
        Ok(Ok(GatedQuery::Unsupported)) => Err(words::TOO_OLD.to_string()),
        Ok(Err(ClientError::Server(why))) => Err(plain(&why)),
        Ok(Err(other)) => Err(plain(&other.to_string())),
        Err(_) => Err("the deck did not answer in time".to_string()),
    }
}

fn plain(why: &str) -> String {
    use dot_agent_deck::untrusted_text::{escape_control_and_bidi, without_substrate_frame};
    safe_message(escape_control_and_bidi(&without_substrate_frame(why)))
}

/// Have the deck `deck_id` names read `repository`, for one agent when
/// `command` is given and for its teams otherwise; `team` keeps that one.
#[tauri::command]
pub(crate) async fn desktop_resolve_repository(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    repository: RepositorySource,
    command: Option<String>,
    agent_type: Option<AgentType>,
    team: Option<String>,
) -> Result<ReviewedRepository, String> {
    crate::ensure_main_webview(&webview)?;
    let found = asked(
        &state,
        &deck_id,
        READING_CLIENT_LIMIT,
        async move |client| {
            client
                .resolve_repository(repository, command, agent_type)
                .await
        },
    )
    .await?;
    let starts = found
        .starts
        .iter()
        .filter(|start| team.is_none() || start.orchestration == team)
        .map(|start| ReviewedStart {
            review: words::review(&found, start),
            start: start.clone(),
        })
        .collect();
    Ok(ReviewedRepository {
        url: found.url.clone(),
        commit: found.commit.clone(),
        starts,
    })
}

/// Approve `start`, as the review showed it, and have the deck prepare it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn desktop_approve_repository_start(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    repository: RepositorySource,
    commit: String,
    start: RepositoryStart,
    command: Option<String>,
    agent_type: Option<AgentType>,
    task: Option<String>,
) -> Result<PreparedRepositoryStart, String> {
    crate::ensure_main_webview(&webview)?;
    let within = crate::daemon_bridge::DECK_REPLY_TIMEOUT;
    asked(&state, &deck_id, within, async move |client| {
        let agent = command.map(|command| (command, agent_type));
        client
            .prepare_repository_start(repository, commit, &start, agent, task, true)
            .await
    })
    .await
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
    asked(&state, &deck_id, within, async move |client| {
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
            words::revoked(of).replace(of, "${url}"),
            words::approved("team build").replace("team build", "${name}"),
            words::denied("team build").replace("team build", "${name}"),
        ] {
            assert!(
                copy.contains(&text),
                "missing in repositoryStart.ts: {text}"
            );
        }
    }
}
