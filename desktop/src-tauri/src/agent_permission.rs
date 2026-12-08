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
/// agents stop the deck from now on, otherwise the deck refuses agents'
/// stop requests. The deck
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

/// How long [`hold_watch`] waits before opening the watch again after it
/// failed to open or the deck closed it (the TUI's
/// `hold_agent_permission_watch` waits the same).
const WATCH_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// The task holding one deck's agent-permission watch, aborted when this is
/// dropped.
///
/// PRD #1886 re-review N1: [`hold_watch`] loops until the deck says it has no
/// such watch, so a bare `JoinHandle` dropped with its deck watcher (the deck
/// was removed, or its watcher superseded, and the watcher task aborted
/// mid-await) detached the task, which then held a `WatchAgentPermissions`
/// connection to that deck for good: the deck went on believing a client
/// could ask its question. Dropping this guard ends the task, and the watch
/// connection with it, on every path out of the watcher, an abort included.
#[must_use = "dropping the guard ends the watch at once"]
pub(crate) struct WatchGuard(tokio::task::JoinHandle<()>);

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Run `task` until the returned guard is dropped.
fn spawn_guarded(task: impl std::future::Future<Output = ()> + Send + 'static) -> WatchGuard {
    WatchGuard(tokio::spawn(task))
}

/// Hold this deck's agent-permission watch for as long as the returned guard
/// lives: while one is held, an agent's attempt to stop the deck waits for
/// the person's answer instead of being refused outright. A watch that fails
/// to open, or that the deck closes, is opened again after
/// [`WATCH_RETRY_AFTER`], as the TUI's is (PRD #1886 review R8); the task ends
/// on a deck that predates the question, and when the guard is dropped.
pub(crate) fn hold_watch(client: std::sync::Arc<DaemonClient>) -> WatchGuard {
    spawn_guarded(hold_open(
        move || {
            let client = client.clone();
            async move {
                match client.watch_agent_permissions().await {
                    Ok(GatedQuery::Answered(mut watch)) => {
                        Opened::Held(Box::pin(async move { watch.closed().await }))
                    }
                    Ok(GatedQuery::Unsupported) => Opened::Unsupported,
                    Err(_) => Opened::Failed,
                }
            }
        },
        WATCH_RETRY_AFTER,
    ))
}

/// One attempt to open the watch: held until the future resolves, refused for
/// good by a deck without the question, or failed for now.
enum Opened<C> {
    Held(C),
    Unsupported,
    Failed,
}

/// Open with `open` and hold what it opens until it closes, again and again,
/// `retry_after` apart, until a deck says it has no such watch.
async fn hold_open<F, Fut, C>(mut open: F, retry_after: std::time::Duration)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Opened<C>>,
    C: std::future::Future<Output = ()>,
{
    loop {
        match open().await {
            Opened::Held(closed) => closed.await,
            Opened::Unsupported => return,
            Opened::Failed => {}
        }
        tokio::time::sleep(retry_after).await;
    }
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

    /// R8: a watch that fails to open, or that the deck closes, is opened
    /// again; a deck without the question ends the hold.
    #[tokio::test]
    async fn the_watch_is_opened_again_until_the_deck_has_none() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = attempts.clone();
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            hold_open(
                move || {
                    let n = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    async move {
                        match n {
                            0 | 2 => Opened::Failed,
                            1 | 3 => Opened::Held(async {}),
                            _ => Opened::Unsupported,
                        }
                    }
                },
                std::time::Duration::from_millis(1),
            ),
        )
        .await
        .expect("the hold ends on a deck without the question");
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 5);
    }

    /// Re-review N1: dropping the guard ends a hold that would otherwise run
    /// for good, and with it the watch it holds open — as happens when the
    /// deck watcher holding the guard is aborted (deck removed or superseded).
    #[tokio::test]
    async fn dropping_the_guard_ends_the_watch() {
        /// Signals when the held watch is dropped, as a watch connection
        /// closes when the task holding it ends.
        struct Closes(Option<tokio::sync::oneshot::Sender<()>>);
        impl Drop for Closes {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        let (opened_tx, opened_rx) = tokio::sync::oneshot::channel::<()>();
        let (closed_tx, closed_rx) = tokio::sync::oneshot::channel::<()>();
        let mut opened_tx = Some(opened_tx);
        let mut closed_tx = Some(closed_tx);
        let guard = spawn_guarded(hold_open(
            move || {
                let held = Closes(closed_tx.take());
                if let Some(tx) = opened_tx.take() {
                    let _ = tx.send(());
                }
                async move {
                    // Never closes on its own: only the guard can end it.
                    Opened::Held(async move {
                        let _held = held;
                        std::future::pending::<()>().await
                    })
                }
            },
            std::time::Duration::from_millis(1),
        ));
        tokio::time::timeout(std::time::Duration::from_secs(10), opened_rx)
            .await
            .expect("the watch opens")
            .expect("the opener reports");
        drop(guard);
        tokio::time::timeout(std::time::Duration::from_secs(10), closed_rx)
            .await
            .expect("dropping the guard ends the held watch")
            .expect("the held watch was dropped, not leaked");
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
