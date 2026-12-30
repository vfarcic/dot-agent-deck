//! Issue #3099 — a click on the notification for a question left unanswered.
//!
//! The page posts the notification (`src/lib/osNotification.ts`) and puts the
//! agent it is about in the notification's `extra`; the plugin hands the whole
//! notification back when the user clicks it. The window is brought forward
//! here rather than by the page, so the page needs no permission to move or
//! focus windows, and the agent goes back to the page, which opens it.
//!
//! Registering the handler is also what makes the notification clickable: with
//! no handler the plugin offers the server no action and waits for none. What
//! the plugin can report differs by platform (its `NotificationBuilder::show`):
//! on Windows a click counts only while the toast is on screen, not once it is
//! in the notification centre, and `docs/session-management.md` says so.

use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_notification::{ActionPerformed, NotificationExt};

/// What the page hears, with the agent its notification named as the payload.
const CLICKED_EVENT: &str = "desktop://question-notification-clicked";

/// The member of the notification's `extra` the page puts the agent in.
const AGENT_KEY: &str = "agent";

/// The plugin's name for a click on the notification itself.
const TAP: &str = "tap";

/// How often, and how many times, a restored window is asked whether it is
/// still minimised before it is given the focus anyway.
const RESTORE_POLL: Duration = Duration::from_millis(50);
const RESTORE_POLLS: u32 = 20;

/// Report clicks on this app's notifications, for the life of the app.
pub(crate) fn listen<R: Runtime>(app: &AppHandle<R>) {
    let handle = app.clone();
    if let Err(error) = app
        .notification()
        .on_action(move |performed| on_action(&handle, performed))
    {
        eprintln!("desktop notifications: a click on one will do nothing: {error}");
    }
}

fn on_action<R: Runtime>(app: &AppHandle<R>, performed: &ActionPerformed) {
    if performed.action_id() != TAP {
        return;
    }
    // Called on the plugin's own thread, which must not be held.
    tauri::async_runtime::spawn(bring_forward(app.clone()));
    if let Some(agent) = performed
        .notification()
        .and_then(|notification| notification.extra().get(AGENT_KEY))
    {
        let _ = app.emit(CLICKED_EVENT, agent);
    }
}

/// Restore the window when it is minimised, and give it the focus.
///
/// The focus waits for the restore: the window reports itself restored some
/// time after it was asked to, and a focus request made while it still counts
/// as minimised is dropped.
async fn bring_forward<R: Runtime>(app: AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.unminimize();
    for _ in 0..RESTORE_POLLS {
        if !window.is_minimized().unwrap_or(false) {
            break;
        }
        tokio::time::sleep(RESTORE_POLL).await;
    }
    let _ = window.set_focus();
}

// Unix, because the crate enables `tauri`'s `test` feature only there.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use tauri::Listener;

    fn performed(action: &str, extra: serde_json::Value) -> ActionPerformed {
        serde_json::from_value(serde_json::json!({
            "actionId": action,
            "inputValue": null,
            "notification": { "id": 7, "title": "Question waiting 10m", "extra": extra },
        }))
        .expect("the payload the plugin sends")
    }

    /// Issue #3099: a click tells the page which agent the notification was
    /// about, exactly as the page named it. Another action, and a
    /// notification that names no agent, tell it nothing.
    #[test]
    fn a_click_names_the_notifications_agent_to_the_page() {
        let app = tauri::test::mock_app();
        let (sender, heard) = channel();
        app.listen_any(CLICKED_EVENT, move |event| {
            let _ = sender.send(event.payload().to_owned());
        });
        let agent = serde_json::json!({ "deckId": "deck-a", "agentId": "7", "incarnation": "p-1" });
        let named = serde_json::json!({ AGENT_KEY: agent });

        on_action(app.handle(), &performed("snooze", named.clone()));
        on_action(app.handle(), &performed(TAP, serde_json::json!({})));
        on_action(app.handle(), &performed(TAP, named));

        let first: serde_json::Value =
            serde_json::from_str(&heard.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
        assert_eq!(first, agent);
        assert!(heard.try_recv().is_err(), "one click, one event");
    }
}
