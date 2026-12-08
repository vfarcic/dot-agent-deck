//! PRD #1886: the desktop's half of the one-time "Let agents stop the deck?"
//! question — answering it, declaring the dialog to voice, and telling each
//! deck that this app can show the question.

use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery};
use serde::Serialize;
use tauri::{State, Webview};

use crate::DesktopState;

/// What the webview shows when a deck predates the question.
const NO_AGENT_PERMISSIONS: &str =
    "This deck is older than the question about agents stopping it; update the deck to answer it.";

/// The longest request id the webview may name. The deck mints 32 hex digits.
const REQUEST_ID_MAX_CHARS: usize = 64;

/// The deck's answer, as the webview reads it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentPermissionAnswerDto {
    /// What the deck now holds: `true` when agents may stop it.
    pub allowed: bool,
    /// Another client answered first, and `allowed` is that answer.
    pub already_answered: bool,
}

/// Whether `request_id` is one the deck could have minted.
fn well_formed(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.chars().count() <= REQUEST_ID_MAX_CHARS
        && request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// [`desktop_answer_agent_permission`] minus the webview.
pub(crate) async fn answer_agent_permission_on(
    state: &DesktopState,
    deck_id: &str,
    request_id: &str,
    allow: bool,
) -> Result<AgentPermissionAnswerDto, String> {
    if !well_formed(request_id) {
        return Err("the answer names no question the deck asked".into());
    }
    let scope = crate::dto::DeckScope::resolve(Some(deck_id))?;
    let daemon = state.daemon.trusted(scope.endpoint()).await?;
    daemon.require_compatible()?;
    let answer = crate::daemon_bridge::bounded_reply(
        "AnswerAgentPermission",
        daemon
            .client
            .answer_agent_permission(request_id, allow, "desktop"),
    )
    .await?;
    match answer {
        GatedQuery::Answered(answer) => Ok(AgentPermissionAnswerDto {
            allowed: answer.allowed,
            already_answered: answer.already_answered,
        }),
        GatedQuery::Unsupported => Err(NO_AGENT_PERMISSIONS.into()),
    }
}

/// The user answered the deck `deck_id`'s question `request_id`: `allow` lets
/// agents stop the deck from now on, otherwise only the user may. The deck
/// stores the answer for good, closes the question in every client and tells
/// each waiting agent. A question another client already answered returns
/// that answer with `alreadyAnswered`.
#[tauri::command]
pub(crate) async fn desktop_answer_agent_permission(
    webview: Webview,
    state: State<'_, DesktopState>,
    deck_id: String,
    request_id: String,
    allow: bool,
) -> Result<AgentPermissionAnswerDto, String> {
    crate::ensure_main_webview(&webview)?;
    answer_agent_permission_on(&state, &deck_id, &request_id, allow).await
}

/// The question's dialog opened (`open`) or closed, so voice offers its two
/// answers exactly while it shows (`agent_permission_dialog`).
#[tauri::command]
pub(crate) fn desktop_declare_agent_permission_dialog(
    webview: Webview,
    open: bool,
) -> Result<(), String> {
    crate::ensure_main_webview(&webview)?;
    crate::voice::agent_permission_dialog::declare(open);
    Ok(())
}

/// Hold this deck's agent-permission watch for as long as the returned task
/// lives: while one is held, an agent's attempt to stop the deck waits for
/// the person's answer instead of being refused outright. Ends quietly on a
/// deck that predates the question, or when the deck closes the watch.
pub(crate) fn hold_watch(client: std::sync::Arc<DaemonClient>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        if let Ok(GatedQuery::Answered(mut watch)) = client.watch_agent_permissions().await {
            watch.closed().await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The webview's dialog shows the TUI's words (CLAUDE.md rule 22): the
    /// webview copy is pinned to the same fixture the daemon's is.
    #[test]
    fn the_webview_carries_the_question_in_the_decks_words() {
        let webview = include_str!("../../src/lib/agentPermissions.ts");
        for text in [
            dot_agent_deck::agent_permissions::TITLE,
            dot_agent_deck::agent_permissions::KEEP_LABEL,
            dot_agent_deck::agent_permissions::ALLOW_LABEL,
        ] {
            assert!(
                webview.contains(text),
                "agentPermissions.ts must carry {text:?}"
            );
        }
    }

    /// A request id the deck could not have minted is refused before any deck
    /// is asked.
    #[test]
    fn a_malformed_request_id_is_refused() {
        for id in ["", "a b", "x/y", "\u{202e}abc", &"f".repeat(65)] {
            assert!(!well_formed(id), "{id:?}");
        }
        assert!(well_formed(&"0a".repeat(16)));
    }

    /// Voice offers the answers exactly while the dialog says it is open.
    #[test]
    fn the_dialog_declaration_gates_the_voice_requirement() {
        use crate::voice::table::Requirement;
        crate::voice::agent_permission_dialog::declare(true);
        assert!(Requirement::AgentPermissionDialog.met_by(None, None));
        crate::voice::agent_permission_dialog::declare(false);
        assert!(!Requirement::AgentPermissionDialog.met_by(None, None));
    }
}
