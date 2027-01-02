//! Issue #3099 — a click on the notification for a question left unanswered.
//!
//! The page posts the notification (`src/lib/osNotification.ts`) and puts the
//! agent it is about in the notification's `extra`; the plugin hands the whole
//! notification back when the user clicks it. The window is brought forward
//! here rather than by the page, so the page needs no permission to move or
//! focus windows, and the agent goes back to the page, which opens it.
//!
//! Registering the handler is also what makes the notification clickable: with
//! no handler the plugin offers the server no action and waits for none.
//!
//! **An installed app on Windows does not use the plugin**, which there hears a
//! click only while the toast is on screen: `windows_toast.rs` posts and listens
//! instead (issue #3111). Windows also starts the app for a click when it is not
//! running, so a click can come before the page listens. It is kept until the
//! page asks for it ([`desktop_question_notification_early_click`]).

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_notification::{ActionPerformed, NotificationExt};

#[cfg(windows)]
#[path = "question_notification/windows_toast.rs"]
mod windows_toast;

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

/// Clicks on their way to the page.
enum Clicks {
    /// The page does not listen yet; the agent of the last click, if any.
    Early(Option<Value>),
    /// The page listens to [`CLICKED_EVENT`].
    Heard,
}

static CLICKS: Mutex<Clicks> = Mutex::new(Clicks::Early(None));

impl Clicks {
    /// The agent to tell the page about now, if it listens.
    fn clicked(&mut self, agent: Value) -> Option<Value> {
        match self {
            Self::Early(early) => {
                *early = Some(agent);
                None
            }
            Self::Heard => Some(agent),
        }
    }

    /// The page listens from now on; the agent of a click it missed.
    fn heard(&mut self) -> Option<Value> {
        match std::mem::replace(self, Self::Heard) {
            Self::Early(early) => early,
            Self::Heard => None,
        }
    }

    /// The page that listened has gone; a click waits for the next one.
    fn unheard(&mut self) {
        if matches!(self, Self::Heard) {
            *self = Self::Early(None);
        }
    }
}

/// Post the notification for a question `agent` left waiting. `agent` is the
/// page's, and comes back to it as it is when the user clicks.
#[tauri::command]
pub(crate) async fn desktop_question_notification_post(
    app: AppHandle,
    title: String,
    body: String,
    agent: Value,
) -> Result<(), String> {
    #[cfg(windows)]
    if windows_toast::listening() {
        return windows_toast::show(&app.config().identifier, &title, &body, &agent)
            .map_err(|error| error.to_string());
    }
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .extra(AGENT_KEY, agent)
        .show()
        .map_err(|error| error.to_string())
}

/// The page listens for clicks now. Returns the agent of one that came before,
/// as the click that started the app does.
#[tauri::command]
pub(crate) fn desktop_question_notification_early_click() -> Option<Value> {
    CLICKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .heard()
}

/// The page that listened has gone, as on a reload.
pub(crate) fn document_ended() {
    CLICKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .unheard();
}

/// Report clicks on this app's notifications, for the life of the app.
pub(crate) fn listen<R: Runtime>(app: &AppHandle<R>) {
    #[cfg(windows)]
    if windows_toast::installed() {
        let handle = app.clone();
        let on_click = move |agent| on_click(&handle, Some(agent));
        match windows_toast::listen(&app.config().identifier, std::sync::Arc::new(on_click)) {
            Ok(activator) => {
                windows_toast::keep(activator);
                return;
            }
            // The plugin posts instead, and hears the click while it is on screen.
            Err(error) => eprintln!(
                "desktop notifications: a click in the notification centre will do nothing: {error}"
            ),
        }
    }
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
    let agent = performed
        .notification()
        .and_then(|notification| notification.extra().get(AGENT_KEY))
        .cloned();
    on_click(app, agent);
}

fn on_click<R: Runtime>(app: &AppHandle<R>, agent: Option<Value>) {
    // Called on a thread of the plugin's or of Windows', which must not be held.
    tauri::async_runtime::spawn(bring_forward(app.clone()));
    let Some(agent) = agent.filter(|agent| !agent.is_null()) else {
        return;
    };
    let now = CLICKS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clicked(agent);
    if let Some(agent) = now {
        let _ = app.emit(CLICKED_EVENT, agent);
    }
}

/// Stop reporting clicks. Called when the app starts to quit, so that a click
/// from then on starts a new app rather than reaching one that is leaving.
pub(crate) fn stop() {
    #[cfg(windows)]
    windows_toast::stop();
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
    /// notification that names no agent, tell it nothing. A click from before
    /// the page listens, or while it reloads, is kept for it (issue #3111).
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
        on_action(app.handle(), &performed(TAP, named.clone()));
        assert!(heard.try_recv().is_err(), "nobody listens yet");
        assert_eq!(
            desktop_question_notification_early_click(),
            Some(agent.clone())
        );
        assert_eq!(desktop_question_notification_early_click(), None);
        on_action(app.handle(), &performed(TAP, named.clone()));

        let first: serde_json::Value =
            serde_json::from_str(&heard.recv_timeout(Duration::from_secs(10)).unwrap()).unwrap();
        assert_eq!(first, agent);
        assert!(heard.try_recv().is_err(), "one click, one event");

        document_ended();
        on_action(app.handle(), &performed(TAP, named));
        document_ended();
        assert!(heard.try_recv().is_err(), "the page is reloading");
        assert_eq!(desktop_question_notification_early_click(), Some(agent));
    }
}
