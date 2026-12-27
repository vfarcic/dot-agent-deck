//! Extract the normal inbox body without trimming or appending instructions.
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
