#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Lane 2: the real Claude Code and the real Codex at the question each asks
//! before it starts in a folder nothing has trusted. Neither test sends a
//! prompt. `tests/e2e_startup_trust.rs` replays the same bytes in lane 1.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;
use std::time::Duration;

const QUESTION: &str = "Trust this folder?";
/// Codex's two answers to it.
const TRUST: &str = "Trust and continue";
const BACK: &str = "Back to Agent Command Center";
/// A real agent's start on a loaded machine.
const START: Duration = Duration::from_secs(90);

fn shows(deck: &TuiDeck, moment: &str, want: impl Fn(&str) -> bool) {
    assert!(
        deck.wait_for_grid_predicate_within(START, &want),
        "{moment}:\n{}",
        deck.snapshot_grid()
    );
}

/// How long the card is watched at an unanswered question. Longer than the
/// 5 seconds or so Codex took from an answer to its session's `idle`.
const HOLD: Duration = Duration::from_secs(8);

/// The dashboard card says the agent waits at the trust question.
fn card_asks(grid: &str) -> bool {
    grid.lines()
        .any(|line| line.contains("Needs Input") || line.contains("Needs input"))
        && grid.contains(QUESTION)
}

/// Scenario: The user opens a real Claude Code on Haiku in a folder nothing has trusted. Its card shows Needs Input and "Trust this folder?" while Claude Code draws the question in the pane. The user chooses "Yes, I trust this folder" there, and the card goes to Idle.
#[spec("startup-trust/live/001")]
#[test]
fn startup_trust_live_001_a_real_claude_waits_at_trust_until_the_user_answers() {
    skip_unless!(common::check_claude_available());
    let elsewhere = common::harness_tempdir().expect("a folder to trust instead");
    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_imported_claude_credentials()
        // Seeds the onboarding Claude Code asks about first, and trusts a
        // folder that is not the one it starts in.
        .with_claude_project_trust(elsewhere.path().to_string_lossy())
        .with_continue_session("", "claude --model claude-haiku-4-5-20251001")
        .launch_with_fixture("startup-trust");
    deck.wait_for_string("Yes, I trust this folder");
    shows(&deck, "the card should say it waits at trust", card_asks);
    deck.send_bytes(b"\x1b[B");
    deck.wait_until_grid("Yes is selected", |grid| {
        grid.contains("❯ Yes, I trust this folder")
            || grid
                .lines()
                .any(|line| line.contains('❯') && line.contains("Yes, I trust"))
    });
    deck.send_bytes(b"\r");
    shows(&deck, "the answer should clear the question", |grid| {
        !grid.contains("Needs Input") && grid.contains("Idle")
    });
}

/// Scenario: The user opens a real Codex in a git repository nothing has trusted. Its card shows Needs Input and "Trust this folder?" while Codex asks in the pane, and goes on showing it while the user leaves the question alone and then moves its selection down and up. The user accepts with Enter, and the card leaves Needs Input.
#[spec("startup-trust/live/002")]
#[test]
fn startup_trust_live_002_a_real_codex_waits_at_trust_until_the_user_answers() {
    skip_unless!(common::check_codex_available());
    // The harness trusts the folder the pane starts in, so Codex is sent to
    // another. It asks in a git repository only (measured on 0.178.0).
    let untrusted = common::harness_tempdir().expect("a folder nothing has trusted");
    let git = common::fixture_git(untrusted.path(), untrusted.path())
        .args(["init", "-q"])
        .status()
        .expect("run git init");
    assert!(git.success(), "git init: {git}");
    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_imported_codex_credentials()
        .with_continue_session(
            "",
            format!(
                "codex -C {} --model {}",
                untrusted.path().display(),
                common::codex_test_model()
            ),
        )
        .launch_with_fixture("startup-trust");
    let selected = |option: &'static str| {
        move |grid: &str| {
            grid.lines()
                .any(|line| line.contains('›') && line.contains(option))
        }
    };
    shows(&deck, "Codex should ask in the pane", selected(TRUST));
    shows(&deck, "the card should say it waits at trust", card_asks);
    assert!(
        !deck.wait_for_grid_predicate_within(HOLD, |grid| !card_asks(grid)),
        "the card left a question nobody answered:\n{}",
        deck.snapshot_grid()
    );
    // Codex takes a key and draws what it did, so it ran through that time and
    // all it wrote before this has reached the pane.
    for (key, option) in [(b"\x1b[B", BACK), (b"\x1b[A", TRUST)] {
        deck.send_bytes(key);
        shows(&deck, "Codex should move its selection", selected(option));
        assert!(
            card_asks(&deck.snapshot_grid()),
            "the question is unanswered:\n{}",
            deck.snapshot_grid()
        );
    }
    deck.send_bytes(b"\r");
    shows(&deck, "the answer should clear the question", |grid| {
        !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
}
