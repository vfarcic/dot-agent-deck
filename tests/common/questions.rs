//! Helpers used only by the question PTY tests (not the shared harness).
#![allow(dead_code)]

use super::common::{self, TuiDeck};
use dot_agent_deck::question::{PendingQuestion, QuestionKind};
use dot_agent_deck::state::{SessionSnapshot, SessionStatus};
use std::time::Duration;

pub const TURN: Duration = Duration::from_secs(120);

/// The daemon's self-exit cap for every question PTY test, pinned over the
/// harness's 300 s because the waits these tests chain are not bounded by it:
/// `question/live/004` and `/005` each run two real turns, and every step
/// waits up to [`TURN`]. What actually bounds a run is nextest's kill window —
/// 720 s for `question_live_001`–`005` and 360 s for `question_live_006`
/// (`.config/nextest.toml`) — so the cap sits above the longer of the two:
/// the daemon is younger than the test, and cannot exit before nextest has
/// killed the test, so a slow run fails on its own assertion rather than on a
/// daemon that left mid-wait. 780 s also leaves the kill's grace period and
/// stays under `MAX_PINNED_ORPHAN_CAP_SECS` (900 s, linkage-check rule 11), so
/// a leaked daemon is still reaped. Raise the nextest budget past 780 s and
/// this has to move with it.
pub const QUESTION_DAEMON_MAX_LIFETIME_SECS: &str = "780";

pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn path() -> String {
    common::path_with_binary_dir()
}

pub fn agent_id(deck: &TuiDeck) -> String {
    assert!(
        // Load-scaled: the deck's daemon has to finish its pre-bind work
        // first, which took 17 s at `io full` 58% and left a flat 30 s too
        // little for the spawn after it.
        common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
            common::agent_records_on(deck.attach_socket_path()).len() == 1
        }),
        "expected one live pane:\n{}",
        deck.snapshot_grid()
    );
    common::agent_records_on(deck.attach_socket_path())[0]
        .id
        .clone()
}

pub fn snapshot(deck: &TuiDeck, id: &str) -> Option<SessionSnapshot> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.id == id)
        .and_then(|record| record.live)
}

pub fn pending(deck: &TuiDeck, id: &str, kind: QuestionKind) -> PendingQuestion {
    assert!(
        common::wait_until(TURN, || {
            snapshot(deck, id)
                .is_some_and(|live| live.pending_question.is_some_and(|q| q.kind == kind))
        }),
        "no pending {kind:?} question within {TURN:?}; live={:?}\nGrid:\n{}",
        snapshot(deck, id),
        deck.snapshot_grid()
    );
    let live = snapshot(deck, id).expect("live snapshot");
    assert_eq!(live.status, SessionStatus::WaitingForInput);
    live.pending_question.expect("pending question")
}

/// The number the agent's own menu draws beside `label` (`3. No`), read off
/// the screen the way a person reads which key to press. Matches the first
/// line drawing `<digits>. <label>`, or `<digits>. [ ] <label>` with a
/// multi-select checkbox (`[ ]`, `[✔]`, `[x]`) between them, with nothing but a
/// space or the end of the line after `label`; so `Yes` matches `1. Yes` and
/// never `2. Yes, and don't ask again`, and `No` never matches `3. No, and tell…`.
pub fn drawn_number(deck: &TuiDeck, label: &str) -> u32 {
    assert!(
        deck.wait_for_grid_predicate_within(TURN, |grid| number_beside(grid, label).is_some()),
        "the agent's menu never drew a number beside {label:?}:\n{}",
        deck.snapshot_grid()
    );
    number_beside(&deck.snapshot_grid(), label).expect("drawn just now")
}

fn number_beside(grid: &str, label: &str) -> Option<u32> {
    grid.lines().find_map(|line| {
        line.match_indices(label).find_map(|(at, _)| {
            let after = line[at + label.len()..].chars().next();
            if after.is_some_and(|c| c.is_alphanumeric() || c == ',') {
                return None;
            }
            let mut before = &line[..at];
            // A multi-select option's checkbox: `[ ] `, `[✔] `, `[x] `.
            if let Some(rest) = before.strip_suffix("] ")
                && let Some(open) = rest.rfind('[')
                && rest[open + 1..].chars().count() == 1
            {
                before = &rest[..open];
            }
            let before = before.strip_suffix(". ")?;
            let digits: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            digits.parse().ok()
        })
    })
}

/// Answer at the keyboard: type the number the agent's menu draws beside
/// `label` into the focused pane, as a person does.
pub fn press_option(deck: &TuiDeck, label: &str) {
    let number = drawn_number(deck, label);
    deck.send_keys(number.to_string().as_bytes());
}

/// Check a multi-select option at the keyboard, and see its box checked. A
/// digit typed the moment the agent draws a new tab can be lost: Claude Code
/// 2.1.352 on a loaded machine dropped both toggles typed within 50 ms of its
/// sizes tab appearing, and the form went in with the sizes unanswered. So
/// type only once the option has held still on screen, and type again while
/// its box stays empty.
pub fn toggle_option(deck: &TuiDeck, label: &str) {
    let unchecked = format!("[ ] {label}");
    deck.wait_until_grid_then_hold(
        &format!("{label:?} drawn unchecked"),
        Duration::from_millis(500),
        |grid| grid.contains(&unchecked) && number_beside(grid, label).is_some(),
    );
    let deadline = std::time::Instant::now() + TURN;
    loop {
        press_option(deck, label);
        if deck.wait_for_grid_predicate_within(Duration::from_secs(5), |grid| {
            !grid.contains(&unchecked) && number_beside(grid, label).is_some()
        }) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{label:?} never showed as checked:\n{}",
            deck.snapshot_grid()
        );
    }
}

pub fn finished(deck: &TuiDeck, id: &str) {
    assert!(
        common::wait_until(TURN, || {
            snapshot(deck, id).is_some_and(|live| {
                live.pending_question.is_none() && live.status == SessionStatus::Idle
            })
        }),
        "agent did not finish; live={:?}\nGrid:\n{}",
        snapshot(deck, id),
        deck.snapshot_grid()
    );
}

pub fn cleared(deck: &TuiDeck, id: &str) {
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            snapshot(deck, id).is_some_and(|live| live.pending_question.is_none())
        }),
        "pending question did not clear; live={:?}\nGrid:\n{}",
        snapshot(deck, id),
        deck.snapshot_grid()
    );
}

pub fn visible(deck: &TuiDeck, needle: &str) {
    assert!(
        deck.wait_for_grid_string_within(needle, TURN),
        "pane never displayed {needle:?}:\n{}",
        deck.snapshot_grid()
    );
}

pub fn submit(deck: &TuiDeck, prompt: &str, composer: &str) {
    deck.send_keys(prompt.as_bytes());
    // Wait for the complete prompt to paint before Enter, avoiding paste-burst
    // submission races without introducing a timing-only readiness gate.
    let tail = prompt.split_whitespace().last().expect("nonempty prompt");
    visible(deck, tail);
    // A returned composer or the newly reported user prompt proves submission.
    // A fast OpenCode question replaces the composer before it can be observed;
    // status alone can still describe the preceding turn or a mode change.
    let id = agent_id(deck);
    let prefix: String = prompt.chars().take(64).collect();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let mut submitted = false;
    while std::time::Instant::now() < deadline {
        deck.send_keys(b"\r");
        if deck.wait_for_grid_predicate_within(Duration::from_secs(2), |grid| {
            grid.contains(composer)
                || snapshot(deck, &id).is_some_and(|live| {
                    live.last_user_prompt
                        .is_some_and(|text| text.starts_with(&prefix))
                })
        }) {
            submitted = true;
            break;
        }
    }
    assert!(
        submitted,
        "prompt was not submitted:\n{}",
        deck.snapshot_grid()
    );
}

pub fn assert_form(q: &PendingQuestion, multi: bool, appended: &str) {
    assert_eq!(q.questions.len(), 2, "expected the whole form: {q:?}");
    assert_eq!(q.questions[1].multi_select, multi);
    for question in &q.questions {
        assert!(
            question.options.iter().any(|o| o.label == appended),
            "missing appended option: {q:?}"
        );
    }
    assert_eq!(q.questions[0].options[1].label, "Green");
    assert_eq!(q.questions[1].options[0].label, "Small");
    assert_eq!(q.questions[1].options[2].label, "Large");
}

pub const FORM_PROMPT: &str = "Call the question tool exactly once with two questions. First: question 'Which colour?', header 'Colour', options Red, Green, Blue (each with a short description), single select. Second: question 'Which sizes?', header 'Sizes', options Small, Medium, Large (each with a short description). After the tool returns, flatten all selected labels (including each selected size) in question order, join them by vertical bars without spaces, and report only that result, then stop. Do not answer the questions yourself.";
