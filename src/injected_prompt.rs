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
//! Claude Code also submits, with no wrapper at all, a prompt the agent
//! scheduled for itself ([`opens_scheduled_turn`], issue #2846).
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
/// the openers: it moves the agent on from its report like a typed prompt, and
/// [`opens_deck_message_turn`] decides what it does to the chain.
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

/// Issue #2888: whether `event` opens a turn that answers a deck message, as
/// the daemon labelled it ([`crate::inbox_prompt::is_deck_message`]), or, on
/// OpenCode 2.x, whose busy report the hook CLI marked with
/// [`crate::event::DECK_TURN_METADATA_KEY`].
///
/// Such a turn continues the chain of turns before it for the Waiting
/// classification: an agent that answers an orchestrator's message while its
/// own background command runs is still waiting on that command, so the
/// command stays awaited. A prompt a person types still starts a new chain. It
/// still counts as the agent moving on from its card report's "Needs you"
/// ([`opens_harness_turn`] excludes it), as a new task would.
pub fn opens_deck_message_turn(event: &crate::event::AgentEvent) -> bool {
    event.event_type == crate::event::EventType::Thinking
        && (crate::inbox_prompt::is_deck_message(event)
            || event
                .metadata
                .contains_key(crate::event::DECK_TURN_METADATA_KEY))
}

/// Issue #2846: the headings of the text Claude Code submits in place of its own
/// `<<autonomous-loop…>>` prompts, which are all a `Stop` lists for them
/// (2.1.348).
const AUTONOMOUS_LOOP_HEADINGS: [&str; 2] = [
    "# Autonomous loop check",
    "# Autonomous loop tick (dynamic pacing)",
];

/// The key of every `<<autonomous-loop…>>` prompt.
const AUTONOMOUS_LOOP_KEY: &str = "autonomous-loop";

/// How much of a scheduled prompt Claude Code lists, in UTF-16 units: past it
/// comes `… [+<rest> chars]` (measured on 2.1.348).
const LISTED_PROMPT_UNITS: usize = 1000;

/// Issue #2846: what stands for a scheduled prompt, as a `Stop` lists it, in
/// [`crate::event::SCHEDULED_PROMPTS_METADATA_KEY`]: the start of its digest,
/// so the event repeats no prompt text and stays small.
pub fn scheduled_prompt_key(listed: &str) -> String {
    if listed.starts_with("<<autonomous-loop") {
        return AUTONOMOUS_LOOP_KEY.to_string();
    }
    let mut digest = crate::event::tool_input_digest(&listed.into());
    digest.truncate(16);
    digest
}

/// Issue #2846: the [`scheduled_prompt_key`] a submitted prompt would have had
/// while it was scheduled. Taken from the whole prompt, not from the start of
/// it the hook reports, so two prompts that open alike stay apart.
pub fn submitted_prompt_key(prompt: &str) -> String {
    let heading = prompt.lines().next().unwrap_or_default();
    if AUTONOMOUS_LOOP_HEADINGS.contains(&heading) {
        return AUTONOMOUS_LOOP_KEY.to_string();
    }
    let units: Vec<u16> = prompt.encode_utf16().collect();
    match units.len().checked_sub(LISTED_PROMPT_UNITS) {
        Some(rest) if rest > 0 => {
            let shown = String::from_utf16_lossy(&units[..LISTED_PROMPT_UNITS]);
            scheduled_prompt_key(&format!("{shown}… [+{rest} chars]"))
        }
        _ => scheduled_prompt_key(prompt),
    }
}

/// Issue #2846: whether `event` opens a turn with one of the prompts the agent
/// scheduled for itself, `scheduled` being the keys its last `Stop` listed.
///
/// Such a turn is the agent's own, as an [`opens_harness_turn`] one is, so it
/// continues the chain of turns before it: the agent wakes itself to look at
/// work it is still waiting for. Claude Code fires a scheduled prompt only
/// between turns, so the last `Stop` still lists it. A person who types exactly
/// the text of a prompt that is still scheduled is read as the schedule.
pub fn opens_scheduled_turn(event: &crate::event::AgentEvent, scheduled: &str) -> bool {
    event.event_type == crate::event::EventType::Thinking
        && !crate::inbox_prompt::is_deck_message(event)
        && event
            .metadata
            .get(crate::event::PROMPT_KEY_METADATA_KEY)
            .is_some_and(|key| scheduled.split(',').any(|listed| listed == key))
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
