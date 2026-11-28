//! Whether a hook-reported prompt is a turn the agent's harness submitted
//! itself rather than one a person typed (issue #1993).
//!
//! Claude Code reports some turns it adds on its own through the same
//! `UserPromptSubmit` hook a typed prompt uses: when a background command or
//! subagent finishes it submits a `<task-notification>` turn. Its payload has
//! no field saying who wrote the prompt (the schema's `source` is not sent by
//! Claude Code 2.1.312), so the turn is recognised by the wrapper it opens with.
//!
//! The card's prompt — `last_user_prompt`, `first_prompts` and the TUI card's
//! prompt lines — skips such a turn and keeps the previous typed prompt. The
//! hook's `user_prompt` itself is left as reported:
//! [`crate::submitted_prompt`] reads it to confirm that a prompt the deck typed
//! was delivered.
//!
//! The list is kept to wrappers seen arriving through a prompt hook. A slash
//! command the user typed is a typed prompt and matches none of them. A deck
//! message is labelled before it gets here ([`crate::inbox_prompt`]), so its
//! `✉` label matches none of them either.
//!
//! What was found for the other agents (CLAUDE.md rule 20):
//!
//! - OpenCode marks the text it adds to a user message itself `synthetic`; the
//!   deck's plugin does not report it ([`crate::opencode_manage`]), so it never
//!   reaches this check. On OpenCode 2.x the plugin marks the turn such text
//!   opens instead, which [`opens_harness_turn`] reads (issue #2542).
//! - Pi starts its own runs from `custom` messages, which carry no prompt the
//!   deck's extension could report.
//! - Codex (`<subagent_notification>`) and Devin
//!   (`<subagent_completion_notification>`) have notification wrappers of their
//!   own, but nothing has shown either one arriving through `UserPromptSubmit`,
//!   so neither is listed.

/// The openings of the turns a harness submits through the prompt hook.
///
/// Matched against the start of the prompt only: the hook cuts a prompt to
/// [`crate::submitted_prompt::USER_PROMPT_MAX_LEN`] bytes, so a notification's
/// closing tag is usually gone by the time it is reported.
const HARNESS_TURN_OPENERS: &[&str] = &["<task-notification>"];

/// Whether `prompt` is a turn the agent's harness submitted, not one a person
/// typed.
///
/// The opener must be followed by the notification's first child tag, as every
/// such turn is, so a person's prompt that merely starts with the tag's text
/// is still theirs.
pub fn is_harness_turn(prompt: &str) -> bool {
    let prompt = prompt.trim_start();
    HARNESS_TURN_OPENERS.iter().any(|opener| {
        prompt
            .strip_prefix(opener)
            .is_some_and(|rest| rest.trim_start().starts_with('<'))
    })
}

/// Issue #2505: whether `event` opens a turn the agent's harness submitted
/// itself — Claude Code's `<task-notification>` wake about a background
/// command or subagent that finished — rather than one a person typed or the
/// deck delivered.
///
/// Such a turn continues the chain of turns that started the background work
/// it reports on, so it neither starts a new turn for the Waiting
/// classification (a command started earlier in the chain is still awaited)
/// nor counts as the agent moving on from its card report's "Needs you". A
/// deck message, which Claude Code also wakes with a `<task-notification>`, is
/// labelled `✉ …` by the daemon before this is read
/// ([`crate::inbox_prompt::stamp_deck_message_prompt`]), so it matches none of
/// the openers and starts a new chain like a typed prompt.
///
/// Issue #2542: OpenCode 2.x reports such a turn as a `Thinking` with no
/// prompt, which the hook CLI marks with
/// [`crate::event::HARNESS_TURN_METADATA_KEY`] when the deck's plugin saw that
/// everything OpenCode queued for the turn was its own `synthetic` text.
pub fn opens_harness_turn(event: &crate::event::AgentEvent) -> bool {
    event.event_type == crate::event::EventType::Thinking
        && !crate::inbox_prompt::is_deck_message(event)
        && (event.user_prompt.as_deref().is_some_and(is_harness_turn)
            || event
                .metadata
                .contains_key(crate::event::HARNESS_TURN_METADATA_KEY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_notification_is_a_harness_turn() {
        assert!(is_harness_turn(
            "<task-notification><task-id>byn96iho8</task-id><tool-use-id>toolu_01</tool-use-id>"
        ));
        assert!(is_harness_turn(
            "\n<task-notification>\n<summary>Background command completed</summary>"
        ));
    }

    #[test]
    fn a_typed_prompt_is_not_a_harness_turn() {
        for typed in [
            "fix the login bug",
            "/review 42",
            "✉ build finished",
            "explain <task-notification> to me",
            "<task-notification> what does this tag mean?",
            "<task-notification>",
            "<task-notifications> are noisy",
            "",
        ] {
            assert!(!is_harness_turn(typed), "{typed:?}");
        }
    }

    /// Issue #2542: an OpenCode `Thinking` the hook CLI marked as opening a
    /// turn OpenCode started by itself opens a harness turn without a prompt;
    /// the same mark on a deck message, or on an event that opens no turn,
    /// does not.
    #[test]
    fn a_marked_opencode_turn_is_a_harness_turn() {
        use crate::event::{AgentEvent, EventType, HARNESS_TURN_METADATA_KEY};
        let event = |event_type: EventType, marked: bool| {
            let mut event = serde_json::from_value::<AgentEvent>(serde_json::json!({
                "session_id": "s", "agent_type": "open_code", "event_type": "thinking",
                "timestamp": chrono::Utc::now(),
            }))
            .unwrap();
            event.event_type = event_type;
            if marked {
                event.metadata.insert(
                    HARNESS_TURN_METADATA_KEY.into(),
                    crate::event::HARNESS_TURN_OPENCODE_SYNTHETIC.into(),
                );
            }
            event
        };
        assert!(opens_harness_turn(&event(EventType::Thinking, true)));
        assert!(!opens_harness_turn(&event(EventType::Thinking, false)));
        assert!(!opens_harness_turn(&event(EventType::ToolStart, true)));
        let mut deck_message = event(EventType::Thinking, true);
        deck_message.metadata.insert(
            crate::inbox_prompt::DECK_MESSAGE_METADATA_KEY.into(),
            String::new(),
        );
        assert!(!opens_harness_turn(&deck_message));
    }
}
