#![cfg(all(feature = "e2e", unix))]

//! PRD #2974 — the TUI's startup notice, driven through the real binary in a
//! PTY.
//!
//! The binary reads the notice from a file the test writes, through the
//! `e2e`-only seam `DOT_AGENT_DECK_TEST_STARTUP_NOTICE`, because the notice a
//! release embeds is usually empty. The record of hidden notices is a per-test
//! file (`DOT_AGENT_DECK_STARTUP_NOTICE_STATE`).

dot_agent_deck_test_harness::link!();

use std::path::Path;

use common::TuiDeck;
use dot_agent_deck::startup_notice::{ENABLED_ENV, STATE_ENV, TEST_NOTICE_ENV};
use spec::spec;

const TITLE: &str = "Notice from DOT Deck";
const DISMISS_BUTTON: &str = "[Dismiss Esc]";
const HIDE_BUTTON: &str = "[Don't show again d]";
const HINT: &str = "What's new in DOT Deck v2.0.0 since v1.0.0.";

/// Launch the TUI with `dir/notice.md` as the build's notice and `dir`'s
/// record of hidden ones.
fn launch(dir: &Path, extra: &[(&str, String)]) -> TuiDeck {
    let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
    let mut builder = TuiDeck::builder()
        .with_pty_size(120, 40)
        .with_env(ENABLED_ENV, "1")
        .with_env(STATE_ENV, path("startup-notice-state.json"))
        .with_env(TEST_NOTICE_ENV, path("notice.md"));
    for (key, value) in extra {
        builder = builder.with_env(*key, value.clone());
    }
    builder.launch_with_fixture("minimal")
}

fn write_notice(dir: &Path, text: &str) {
    std::fs::write(dir.join("notice.md"), text).expect("write the notice");
}

/// Close the notice with `key` once it takes answers,
/// [`dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM`] after it opens. One key,
/// not a retry: an early one is ignored and restarts that wait.
fn close_with(deck: &TuiDeck, key: &[u8]) {
    deck.wait_until_grid_then_hold(
        "the notice, until it takes an answer",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + std::time::Duration::from_millis(300),
        |grid| grid.contains(TITLE),
    );
    deck.send_keys(key);
    deck.wait_for_absence(TITLE);
}

/// The first frame with the dashboard's button bar, which holds no notice.
fn assert_no_notice(deck: &TuiDeck, why: &str) {
    deck.wait_until_grid("the dashboard and its button bar", |grid| {
        grid.contains("No active agents") && grid.contains("[Help ?]")
    });
    let grid = deck.snapshot_grid();
    assert!(!grid.contains(TITLE), "{why}:\n{grid}");
}

/// Scenario: Start the TUI with a notice and an upgrade's What's new both due.
/// The notice opens alone, its Markdown drawn as text; Escape closes it and
/// only then the What's new hint shows. The next start shows the notice again,
/// since Dismiss is not for good.
#[spec("startup-notice/tui/001")]
#[test]
fn startup_notice_tui_001_comes_before_whats_new_and_returns_after_dismiss() {
    let dir = common::harness_tempdir().expect("tempdir");
    write_notice(
        dir.path(),
        "# A preview\n\nSome things are **not ready**. See [the docs](https://example.com/docs).\n",
    );
    let whats_new = dir.path().join("whats-new-state.json");
    std::fs::write(
        &whats_new,
        r#"{"last_run": "1.0.0", "seen_through": "1.0.0"}"#,
    )
    .expect("write the What's new state");
    let entries =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/whats-new-entries.toml");
    let upgrade = [
        (
            "DOT_AGENT_DECK_WHATS_NEW_STATE",
            whats_new.to_string_lossy().into_owned(),
        ),
        ("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", "2.0.0".to_string()),
        (
            "DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES",
            entries.to_string_lossy().into_owned(),
        ),
    ];

    let deck = launch(dir.path(), &upgrade);
    deck.wait_until_grid("the whole notice", |grid| {
        [TITLE, DISMISS_BUTTON, HIDE_BUTTON]
            .iter()
            .all(|part| grid.contains(part))
    });
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("Some things are not ready. See the docs."),
        "{grid}"
    );
    assert!(!grid.contains(HINT), "What's new did not wait:\n{grid}");
    close_with(&deck, b"\x1b");
    deck.wait_for_string(HINT);
    drop(deck);

    let again = launch(dir.path(), &upgrade);
    again.wait_for_string(TITLE);
}

/// Scenario: Start the TUI with a notice and press `d`: it closes, and the
/// next start shows no notice. Then the notice's text changes, as a later
/// release's would, and the start after that shows the new text.
#[spec("startup-notice/tui/002")]
#[test]
fn startup_notice_tui_002_dont_show_again_holds_until_the_text_changes() {
    let dir = common::harness_tempdir().expect("tempdir");
    write_notice(dir.path(), "The first text.");
    let deck = launch(dir.path(), &[]);
    deck.wait_for_string("The first text.");
    close_with(&deck, b"d");
    drop(deck);

    let again = launch(dir.path(), &[]);
    assert_no_notice(&again, "a hidden notice came back");
    drop(again);

    write_notice(dir.path(), "The second text.");
    launch(dir.path(), &[]).wait_for_string("The second text.");
}

/// Scenario: Start the TUI with a notice whose `platforms:` line names only
/// Windows, then with an unlimited notice and
/// `DOT_AGENT_DECK_STARTUP_NOTICE=0`. Neither start shows a notice.
#[spec("startup-notice/tui/003")]
#[test]
fn startup_notice_tui_003_another_system_or_the_switch_shows_nothing() {
    let dir = common::harness_tempdir().expect("tempdir");
    write_notice(dir.path(), "platforms: windows\n\nOnly for Windows.");
    assert_no_notice(&launch(dir.path(), &[]), "Windows' notice showed here");

    write_notice(dir.path(), "For everyone.");
    let off = launch(dir.path(), &[(ENABLED_ENV, "0".to_string())]);
    assert_no_notice(&off, "the switch did not turn it off");
}
