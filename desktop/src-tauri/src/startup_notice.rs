//! PRD #2974: the desktop app's startup notice, the TUI's in the desktop's own
//! dialog.
//!
//! The notice, its parsing and the record of hidden ones are the crate's
//! ([`dot_agent_deck::startup_notice`]), so both clients show the same text
//! and Don't show again in either holds in both. The webview asks once at
//! startup ([`desktop_startup_notice_launch`]) and reports how the notice was
//! closed ([`desktop_startup_notice_close`]); it never names a notice, so it
//! can hide only the one this build carries.

use std::sync::atomic::{AtomicBool, Ordering};

use dot_agent_deck::startup_notice::{self as notice, Block};
use serde::Serialize;
use tauri::Webview;

/// What the launch found: the notice's blocks, if one is due, and why its file
/// could not be read, if it could not.
#[derive(Debug, Default, Serialize)]
pub struct StartupNoticeLaunch {
    pub blocks: Option<Vec<Block>>,
    pub problem: Option<String>,
}

/// Whether the notice was closed in this run of the app: Dismiss holds until
/// the next start, a reload of the webview not being one.
static CLOSED: AtomicBool = AtomicBool::new(false);

fn launch(closed: bool, due: Result<Option<notice::Notice>, String>) -> StartupNoticeLaunch {
    if closed {
        return StartupNoticeLaunch::default();
    }
    match due {
        Ok(due) => StartupNoticeLaunch {
            blocks: due.map(|notice| notice.blocks),
            problem: None,
        },
        Err(e) => StartupNoticeLaunch {
            blocks: None,
            problem: Some(format!("The startup notice cannot be shown: {e}")),
        },
    }
}

/// The notice to show at this start of the app, if any.
#[tauri::command]
pub async fn desktop_startup_notice_launch(
    webview: Webview,
) -> Result<StartupNoticeLaunch, String> {
    crate::ensure_main_webview(&webview)?;
    tokio::task::spawn_blocking(|| launch(CLOSED.load(Ordering::Relaxed), notice::due()))
        .await
        .map_err(|error| format!("Could not read the startup notice: {error}"))
}

/// The user closed the notice, for good when `hide`. The error says why that
/// could not be saved.
#[tauri::command]
pub async fn desktop_startup_notice_close(webview: Webview, hide: bool) -> Result<(), String> {
    crate::ensure_main_webview(&webview)?;
    CLOSED.store(true, Ordering::Relaxed);
    if !hide {
        return Ok(());
    }
    tokio::task::spawn_blocking(|| match notice::due()? {
        Some(shown) => notice::hide_at(&notice::state_path(), &shown.fingerprint),
        None => Ok(()),
    })
    .await
    .map_err(|error| format!("Could not save the startup notice's state: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_answers_the_blocks_until_the_notice_is_closed() {
        let due = || notice::parse("Hello **you**, see [this](https://example.com/x).");
        let json = serde_json::to_value(launch(false, due())).unwrap();
        let run = |text: &str, strong: bool| serde_json::json!({ "text": text, "strong": strong, "emphasis": false, "strike": false, "code": false });
        let text = |text: &str, strong: bool| {
            let mut run = run(text, strong);
            run["type"] = "text".into();
            run
        };
        assert_eq!(
            json,
            serde_json::json!({
                "blocks": [{ "type": "paragraph", "content": [
                    text("Hello ", false),
                    text("you", true),
                    text(", see ", false),
                    { "type": "link", "href": "https://example.com/x", "content": [run("this", false)] },
                    text(".", false),
                ] }],
                "problem": null,
            })
        );
        assert!(launch(true, due()).blocks.is_none(), "closed in this run");
        let broken = launch(false, Err("why".into()));
        assert!(broken.blocks.is_none() && broken.problem.unwrap().contains("why"));
    }

    /// The dialog's words are the TUI's (CLAUDE.md rule 22).
    #[test]
    fn the_dialog_uses_the_tui_notices_words() {
        let source = include_str!("../../src/lib/startupNotice.ts");
        for (name, words) in [
            ("STARTUP_NOTICE_TITLE", notice::TITLE),
            ("STARTUP_NOTICE_DISMISS", notice::DISMISS),
            ("STARTUP_NOTICE_HIDE", notice::DONT_SHOW_AGAIN),
        ] {
            let line = format!("export const {name} = \"{words}\";");
            assert!(source.contains(&line), "startupNotice.ts lacks {line}");
        }
    }
}
