//! Exact inbox-body extraction for current synthetic coverage.
//! The old suffix fixtures remain feature-gated for the explicitly deferred
//! lane-2 test migration; they describe those tests' legacy expectations,
//! rather than the current delivery contract.
#![allow(dead_code)] // Individual harness targets use different helpers.

/// Extract the normal inbox frame inside an integration's prompt without trimming its body.
pub fn inbox_body<'a>(text: &'a str, id: &str) -> &'a str {
    let opening = format!("[dot-agent-deck message {id} ");
    let frame = text
        .strip_prefix(&opening)
        .or_else(|| {
            text.split_once(&format!("\n{opening}"))
                .map(|(_, frame)| frame)
        })
        .expect("receipt's inbox envelope");
    let (_, rest) = frame.split_once('\n').expect("inbox header");
    let (sender, body) = rest.split_once('\n').expect("inbox sender");
    assert!(
        sender.starts_with("Sent by: "),
        "sender {sender:?} in prompt {text:?}"
    );
    let (body, _) = body
        .split_once(&format!("\n[end of dot-agent-deck message {id}]"))
        .expect("inbox footer");
    body
}

/// Under a press on a button of a page.
#[cfg(feature = "e2e-live")]
pub const PRESS_PAGE: &str = "Before you do this, send the section holding this button again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --sections <path>, where the file holds that section's HTML. What you send replaces the whole section, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work, read the page again with dot-agent-deck fleet get, and send this section with the result together with every other section the outcome changed (where one of them holds another, only the outer one, with both changes); only then may you change or remove the button.";

/// Under a press on a button of a view without a page.
#[cfg(feature = "e2e-live")]
pub const PRESS_WHOLE_VIEW: &str = "Before you do this, send the whole view again with a short line beside the button, such as Working on ..., using dot-agent-deck fleet send --file <path>. What you send replaces the whole view, so copy the button into it unchanged: the deck shows the press's state on it. Then do the work and send the whole view again with the result; only then may you change or remove the button.";

/// Under a message to a dispatcher that has a page.
#[cfg(feature = "e2e-live")]
pub const MESSAGE_PAGE: &str = "Answer with dot-agent-deck fleet send --reply <text>, and update the sections it changes with dot-agent-deck fleet send --sections <path>.";

/// Under a message to a dispatcher whose view has no page, or that has no
/// view yet.
#[cfg(feature = "e2e-live")]
pub const MESSAGE_WHOLE_VIEW: &str = "Answer with dot-agent-deck fleet send --reply <text>, and if it changes the view, send the whole view again with dot-agent-deck fleet send --file <path>.";
