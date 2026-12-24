#![cfg(feature = "e2e")]

//! PRD #2174 — the star reminder's state is shared by the TUI and the desktop
//! app. These L2 tests drive the real binary against a reminder state written
//! the way the desktop app writes it, and read back what the TUI's answer
//! leaves for the desktop app.
//!
//! The desktop app's half of the state is `config::StarPromptState` too (its
//! crate calls `load_from` / `increment_and_check` / `snooze` /
//! `dismiss_permanently` on the same file), so the desktop's launches and
//! choices are made here through that API, at the path the
//! `DOT_AGENT_DECK_STAR_PROMPT` override names for both clients.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::{TuiDeck, wait_for_file_contains};
use dot_agent_deck::config::StarPromptState;
use spec::spec;

const TITLE: &str = "Enjoying DOT Deck?";
const DASHBOARD: &str = "No active agents";

/// `launches` desktop launches, none of them answered.
fn desktop_launches(path: &Path, launches: u64) {
    for _ in 0..launches {
        StarPromptState::load_from(path).increment_and_check();
    }
}

/// The TUI, sharing the reminder state at `path`.
fn tui(path: &Path) -> TuiDeck {
    TuiDeck::builder()
        .with_env("DOT_AGENT_DECK_STAR_PROMPT", path.to_string_lossy())
        .launch_with_fixture("minimal")
}

/// Wait for the star prompt, and for it to take keys: it ignores them for
/// [`dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM`] after it opens.
fn star_prompt(deck: &TuiDeck) {
    deck.wait_until_grid_then_hold(
        "the star prompt, until it takes an answer",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + Duration::from_millis(300),
        |grid| grid.contains(TITLE),
    );
}

/// Scenario: the desktop app has been launched nine times, so the TUI's
/// launch is the tenth. The TUI shows the star prompt; the user presses `d`.
/// The shared state now says "Don't ask again", and the desktop app's next
/// thirty launches are not asked.
#[spec("prompt/star/002")]
#[test]
fn star_002_dont_ask_again_in_the_tui_stops_the_desktop_app() {
    let dir = common::harness_tempdir().expect("tempdir");
    let path = dir.path().join("star-prompt-state.json");
    desktop_launches(&path, 9);

    let deck = tui(&path);
    star_prompt(&deck);
    deck.send_keys(b"d");
    deck.wait_for_absence(TITLE);
    wait_for_file_contains(&path, "\"permanently_dismissed\": true");

    let state = StarPromptState::load_from(&path);
    assert_eq!(state.launch_count, 10, "the TUI counted its launch");
    for launch in 11..=40 {
        assert!(
            !StarPromptState::load_from(&path).increment_and_check(),
            "desktop launch {launch} asked after Don't ask again in the TUI"
        );
    }
}

/// Scenario: the desktop app was launched nine times and its tenth launch
/// was answered "Don't ask again". The TUI is launched next and shows the
/// dashboard with no star prompt.
#[spec("prompt/star/002")]
#[test]
fn star_002_dont_ask_again_in_the_desktop_app_stops_the_tui() {
    let dir = common::harness_tempdir().expect("tempdir");
    let path = dir.path().join("star-prompt-state.json");
    desktop_launches(&path, 9);
    let mut desktop = StarPromptState::load_from(&path);
    assert!(
        desktop.increment_and_check(),
        "the desktop's tenth launch asks"
    );
    desktop
        .dismiss_permanently()
        .expect("desktop saves Don't ask again");

    let deck = tui(&path);
    deck.wait_for_string(DASHBOARD);
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains(TITLE),
        "the TUI asked after Don't ask again in the desktop app:\n{grid}"
    );
    wait_for_file_contains(&path, "\"launch_count\": 11");
}

/// Scenario: the TUI's launch is the tenth, after nine desktop launches, and
/// the user presses `l` (Later). The desktop app's next nine launches are not
/// asked, and the tenth after the answer is.
#[spec("prompt/star/002")]
#[test]
fn star_002_later_in_the_tui_delays_the_desktop_app_ten_launches() {
    let dir = common::harness_tempdir().expect("tempdir");
    let path = dir.path().join("star-prompt-state.json");
    desktop_launches(&path, 9);

    let deck = tui(&path);
    star_prompt(&deck);
    deck.send_keys(b"l");
    deck.wait_for_absence(TITLE);
    wait_for_file_contains(&path, "\"last_prompt_at_launch\": 10");

    for launch in 11..=19 {
        assert!(
            !StarPromptState::load_from(&path).increment_and_check(),
            "desktop launch {launch} asked within ten launches of Later"
        );
    }
    assert!(
        StarPromptState::load_from(&path).increment_and_check(),
        "desktop launch 20 did not ask"
    );
}

/// Scenario: the user is holding `l` down as the TUI starts on a launch that
/// asks. The star prompt opens under the held key, whose repeats come every
/// 100 ms and once after the longer pause a keyboard makes before its first
/// repeat, and it stays open. The user lets go, waits a moment and presses
/// `l`: the prompt closes.
#[spec("prompt/star/003")]
#[test]
fn star_003_a_key_held_as_the_prompt_opens_does_not_answer_it() {
    let dir = common::harness_tempdir().expect("tempdir");
    let path = dir.path().join("star-prompt-state.json");
    desktop_launches(&path, 9);
    let deck = tui(&path);

    // Held from before the first frame, so the press began before the prompt.
    let opened = common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
        deck.send_keys(b"l");
        deck.snapshot_grid().contains(TITLE)
    });
    assert!(opened, "no star prompt:\n{}", deck.snapshot_grid());
    // The 500 ms pause is longer than the prompt waits and shorter than what
    // reads as letting the key go.
    for pause_ms in [100, 100, 100, 500, 100, 100, 100] {
        deck.send_keys(b"l");
        deck.wait_until_grid_then_hold(
            "the star prompt, under a held `l`",
            Duration::from_millis(pause_ms),
            |grid| grid.contains(TITLE),
        );
    }

    deck.wait_until_grid_then_hold(
        "the star prompt, once the key is let go",
        dot_agent_deck::trust_prompt::HELD_KEY_GAP
            + common::load_scaled(Duration::from_millis(300)),
        |grid| grid.contains(TITLE),
    );
    deck.send_keys(b"l");
    deck.wait_for_absence(TITLE);
}
