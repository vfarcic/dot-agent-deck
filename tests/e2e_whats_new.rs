#![cfg(all(feature = "e2e", unix))]

//! PRD #2905 — the TUI's What's new hint and list, driven through the real
//! binary in a PTY.
//!
//! The binary is told, through `e2e`-only seams, that it runs 2.0.0
//! (`DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION`) and holds the fixture entries
//! `tests/fixtures/whats-new-entries.toml`
//! (`DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES`). The seen-state the TUI shares
//! with the desktop app is a per-test file named by
//! `DOT_AGENT_DECK_WHATS_NEW_STATE`, written and read back here through
//! `whats_new::WhatsNewState`, the API both clients use.
//!
//! The surface these tests pin:
//! - after an upgrade, a footer row above the button bar reads
//!   `What's new in DOT Deck v<running> since v<from>.` with a
//!   `[What's new W]` and a `[Dismiss H]` button;
//! - `W` opens the list, in command mode at any time and from Help (`?`),
//!   whose overlay lists it; Escape closes the list and marks it seen, as
//!   `H` on the hint does, and as `a` does when the hint opened it;
//! - in the list, `a` asks your agent about the selected item: a new pane on
//!   the deck, in the user's home folder, running the deck's
//!   `default_command`, whose first inbox message names the item and its
//!   `dot-agent-deck docs <page>` command.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::whats_new::WhatsNewState;
use spec::spec;

const RUNNING: &str = "2.0.0";
const DASHBOARD: &str = "No active agents";
const HINT: &str = "What's new in DOT Deck v2.0.0 since v1.0.0.";
const OPEN_BUTTON: &str = "[What's new W]";
const DISMISS_BUTTON: &str = "[Dismiss H]";
/// The first 2.0.0 item in the fixture, shown only while the list is open.
const FIRST_ITEM: &str = "Agents can be renamed from their dashboard card.";
const FIRST_ITEM_DOCS: &str = "dot-agent-deck docs session-management";
const STATE_WAIT: Duration = Duration::from_secs(30);

fn v(text: &str) -> semver::Version {
    semver::Version::parse(text).expect("a valid version")
}

fn fixture_entries() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/whats-new-entries.toml")
}

/// A state file recording that 1.0.0 ran last and its list was seen, so the
/// running 2.0.0 is an upgrade with 2.0.0's and 1.5.0's entries due.
fn upgraded_state(dir: &Path) -> PathBuf {
    let path = dir.join("whats-new-state.json");
    std::fs::write(&path, r#"{"last_run": "1.0.0", "seen_through": "1.0.0"}"#)
        .expect("write the whats-new state");
    path
}

/// The What's new environment every test here launches with: the running
/// version, the fixture entries and the state at `state`. `dir` holds the
/// star reminder and saved session files, so whether an earlier version ran
/// is read from files this test controls.
fn whats_new_env(dir: &Path, state: &Path) -> Vec<(String, String)> {
    let path = |p: &Path| p.to_string_lossy().into_owned();
    vec![
        ("DOT_AGENT_DECK_WHATS_NEW_STATE".into(), path(state)),
        (
            "DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION".into(),
            RUNNING.into(),
        ),
        (
            "DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES".into(),
            path(&fixture_entries()),
        ),
        (
            "DOT_AGENT_DECK_STAR_PROMPT".into(),
            path(&dir.join("star-prompt-state.json")),
        ),
        (
            "DOT_AGENT_DECK_SESSION".into(),
            path(&dir.join("session.toml")),
        ),
    ]
}

fn tui(dir: &Path, state: &Path, extra: &[(&str, String)]) -> TuiDeck {
    let mut builder = TuiDeck::builder().with_pty_size(160, 60);
    for (key, value) in whats_new_env(dir, state) {
        builder = builder.with_env(key, value);
    }
    for (key, value) in extra {
        builder = builder.with_env(*key, value.clone());
    }
    builder.launch_with_fixture("minimal")
}

/// The grid once the dashboard and its button bar are drawn. The deck decides
/// whether the hint shows before it draws its first frame, and the hint's row
/// sits above the bar, so a grid holding the bar already holds the hint when
/// one is due. Not `wait_until_quiescent`: an idle dashboard still writes a
/// few bytes on every 16 ms pass, so a 50 ms silence never comes.
fn first_frame(deck: &TuiDeck) -> String {
    deck.wait_until_grid("the dashboard and its button bar", |grid| {
        grid.contains(DASHBOARD) && grid.contains("[Help ?]")
    });
    deck.snapshot_grid()
}

/// Wait until the state at `path` says the list was seen through 2.0.0.
fn wait_for_seen_through_running(path: &Path) {
    let seen = common::wait_until(STATE_WAIT, || {
        WhatsNewState::load_from(path).seen_through() == Some(v(RUNNING))
    });
    assert!(
        seen,
        "the state never recorded `seen_through` {RUNNING}: {}",
        std::fs::read_to_string(path).unwrap_or_else(|e| format!("<unreadable: {e}>"))
    );
}

/// Scenario: The state says 1.0.0 ran last and the TUI runs as 2.0.0. The
/// footer shows the What's new hint; `W` opens the list with 2.0.0's items and
/// its Removed section; Escape closes it, takes the hint down and records the
/// list seen through 2.0.0. A second launch on the same state shows no hint.
#[spec("whats-new/hint/001")]
#[test]
fn whats_new_hint_001_after_an_upgrade_the_hint_opens_the_list_and_stays_dismissed() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());

    let deck = tui(dir.path(), &state, &[]);
    deck.wait_for_string(HINT);
    deck.wait_for_string(OPEN_BUTTON);
    deck.wait_for_string(DISMISS_BUTTON);

    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.wait_for_string("Removed");
    deck.wait_for_string("Instead: Zoom the focused pane with z.");
    deck.wait_for_string("Schedules can run on a cron expression.");

    deck.send_keys(b"\x1b");
    deck.wait_for_absence(FIRST_ITEM);
    deck.wait_for_absence(HINT);
    wait_for_seen_through_running(&state);
    let recorded = WhatsNewState::load_from(&state);
    assert_eq!(recorded.last_run(), Some(v(RUNNING)), "{recorded:?}");
    assert_eq!(recorded.previous(), Some(v("1.0.0")), "{recorded:?}");
    drop(deck);

    let again = tui(dir.path(), &state, &[]);
    let grid = first_frame(&again);
    assert!(
        !grid.contains("What's new in DOT Deck"),
        "the second launch showed the hint after it was dismissed:\n{grid}"
    );
}

/// Scenario: After an upgrade the user presses `H` on the hint without opening
/// the list: the hint goes and the state records the list seen through 2.0.0.
/// Help (`?`) still lists What's new under `W`, and `W` from Help opens the
/// list with the same 2.0.0 items, which Escape closes.
#[spec("whats-new/hint/002")]
#[test]
fn whats_new_hint_002_a_dismissed_list_stays_reachable_from_help() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());

    let deck = tui(dir.path(), &state, &[]);
    deck.wait_for_string(HINT);
    deck.send_keys(b"H");
    deck.wait_for_absence(HINT);
    wait_for_seen_through_running(&state);
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains(FIRST_ITEM),
        "dismissing the hint must not open the list:\n{grid}"
    );

    deck.send_keys(b"?");
    deck.wait_until_grid("Help lists What's new under W", |grid| {
        grid.lines().any(|line| {
            line.to_lowercase().contains("what's new")
                && line.split_whitespace().any(|token| token == "W")
        }) && grid.to_lowercase().contains("toggle this help")
    });
    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.wait_for_string("Removed");

    deck.send_keys(b"\x1b");
    deck.wait_for_absence(FIRST_ITEM);
    assert_eq!(
        WhatsNewState::load_from(&state).seen_through(),
        Some(v(RUNNING)),
        "reopening the list leaves the record where dismissing put it"
    );
}

/// Scenario: A first install — no state file, no star reminder launches and no
/// saved session — runs as 2.0.0. The dashboard shows no What's new hint, and
/// the state records 2.0.0 as both the last run and seen, so the next upgrade
/// starts from it.
#[spec("whats-new/hint/003")]
#[test]
fn whats_new_hint_003_a_first_install_shows_nothing_and_records_the_version() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = dir.path().join("whats-new-state.json");

    let deck = tui(dir.path(), &state, &[]);
    let grid = first_frame(&deck);
    wait_for_seen_through_running(&state);
    let recorded = WhatsNewState::load_from(&state);
    assert_eq!(recorded.last_run(), Some(v(RUNNING)), "{recorded:?}");
    assert!(
        !grid.contains("What's new in DOT Deck"),
        "a first install showed the What's new hint:\n{grid}"
    );
}

/// Scenario: There is no What's new record, but the star reminder's file says
/// the deck has launched before, so an earlier version ran. The TUI, as 2.0.0,
/// shows the hint for 2.0.0 alone, without a "since", and `W` lists 2.0.0's
/// items but nothing from 1.5.0.
#[spec("whats-new/hint/005")]
#[test]
fn whats_new_hint_005_no_record_after_an_earlier_version_shows_the_running_release() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = dir.path().join("whats-new-state.json");
    std::fs::write(
        dir.path().join("star-prompt-state.json"),
        r#"{"launch_count": 3, "permanently_dismissed": true, "last_prompt_at_launch": 0}"#,
    )
    .expect("stage the star reminder's launches");

    let deck = tui(dir.path(), &state, &[]);
    deck.wait_for_string("What's new in DOT Deck v2.0.0.");
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("since v"),
        "with no record the hint names no earlier version:\n{grid}"
    );

    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.wait_for_string("Removed");
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("Schedules can run on a cron expression."),
        "with no record the list holds the running release only, not 1.5.0's items:\n{grid}"
    );
}

/// Scenario: As 2.5.0, a release with no entries, the state says 2.0.0 ran
/// before and was seen, so no hint shows. `W` opens a list that says "Nothing
/// new since v2.0.0." with a `Dismiss` button, and Escape records it seen
/// through 2.5.0; with no earlier version recorded, the list says "Nothing new
/// in v2.5.0.".
#[spec("whats-new/list/002")]
#[test]
fn whats_new_list_002_a_list_opened_with_w_is_dismissed_by_closing_it() {
    const NEWER: &str = "2.5.0";
    let version = || [("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", NEWER.to_string())];
    let dir = common::harness_tempdir().expect("tempdir");
    let state = dir.path().join("whats-new-state.json");
    std::fs::write(
        &state,
        r#"{"last_run": "2.5.0", "previous": "2.0.0", "seen_through": "2.0.0"}"#,
    )
    .expect("write the whats-new state");

    let deck = tui(dir.path(), &state, &version());
    let grid = first_frame(&deck);
    assert!(
        !grid.contains("What's new in DOT Deck"),
        "nothing is due, so no hint shows:\n{grid}"
    );
    deck.send_keys(b"W");
    deck.wait_for_string("Nothing new since v2.0.0.");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("[Dismiss]") && !grid.contains("[Close]"),
        "the list's close button is `Dismiss`:\n{grid}"
    );
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Nothing new since v2.0.0.");
    let dismissed = common::wait_until(STATE_WAIT, || {
        WhatsNewState::load_from(&state).seen_through() == Some(v(NEWER))
    });
    assert!(
        dismissed,
        "closing a list opened with W did not record it seen through {NEWER}: {}",
        std::fs::read_to_string(&state).unwrap_or_else(|e| format!("<unreadable: {e}>"))
    );
    drop(deck);

    std::fs::write(&state, r#"{"last_run": "2.5.0", "seen_through": "2.5.0"}"#)
        .expect("write the whats-new state");
    let deck = tui(dir.path(), &state, &version());
    first_frame(&deck);
    deck.send_keys(b"W");
    deck.wait_for_string("Nothing new in v2.5.0.");
}

/// The pane id of the agent whose folder is `home`, when one runs: `Some(None)`
/// for an agent there that carries no pane id.
fn pane_in(socket: &Path, home: &Path) -> Option<Option<String>> {
    common::agent_records_on(socket)
        .into_iter()
        .find(|record| {
            record
                .cwd
                .as_deref()
                .and_then(|cwd| std::fs::canonicalize(cwd).ok())
                .is_some_and(|cwd| cwd == home)
        })
        .map(|record| record.pane_id_env)
}

/// Scenario: After an upgrade, with `default_command` set to a stand-in script
/// that records its folder and then waits, the user opens the list with `W`
/// and presses `a` on the first item. A new pane starts in the user's home
/// folder running that command, its first inbox message names the item and
/// the `dot-agent-deck docs session-management` command to read, and the list
/// the hint opened is recorded as seen.
#[spec("whats-new/ask/001")]
#[test]
fn whats_new_ask_001_asking_your_agent_starts_a_seeded_agent_in_home() {
    use std::os::unix::fs::PermissionsExt;

    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let marker = dir.path().join("stand-in-started-in");
    let script = dir.path().join("stand-in-agent.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\npwd > '{}'\nexec cat\n", marker.display()),
    )
    .expect("write the stand-in agent");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in executable");
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!("default_command = \"{}\"\n", script.display()),
    )
    .expect("write config.toml");

    let deck = tui(
        dir.path(),
        &state,
        &[(
            "DOT_AGENT_DECK_CONFIG",
            config.to_string_lossy().into_owned(),
        )],
    );
    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.send_keys(b"a");

    let home = std::fs::canonicalize(deck.home_dir()).expect("canonical HOME");
    let socket = deck.attach_socket_path();
    let started = common::wait_until(STATE_WAIT, || pane_in(socket, &home).is_some());
    assert!(
        started,
        "no pane started in HOME {} after `a`; agents: {:?}\n{}",
        home.display(),
        common::agent_records_on(socket)
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    let pane_id = pane_in(socket, &home)
        .flatten()
        .expect("the started pane carries its pane id");

    assert!(
        common::wait_until(STATE_WAIT, || std::fs::read_to_string(&marker).is_ok_and(
            |cwd| std::fs::canonicalize(cwd.trim()).ok() == Some(home.clone())
        )),
        "the deck's default_command did not run in HOME: marker {:?}",
        std::fs::read_to_string(&marker)
    );

    assert!(
        inbox_view::wait_for(socket, &pane_id, FIRST_ITEM, STATE_WAIT),
        "the new agent's inbox never received a seed naming the item; inbox: {:?}",
        inbox_view::text(socket, &pane_id)
    );
    let seed = inbox_view::messages(socket, &pane_id)
        .into_iter()
        .find_map(|message| message.text.filter(|text| text.contains(FIRST_ITEM)))
        .expect("the seed is in the inbox");
    assert!(
        seed.contains(FIRST_ITEM_DOCS),
        "the seed tells the agent to read `{FIRST_ITEM_DOCS}`: {seed}"
    );
    let first = inbox_view::messages(socket, &pane_id)
        .into_iter()
        .next()
        .and_then(|message| message.text)
        .unwrap_or_default();
    assert!(
        first.contains(FIRST_ITEM),
        "the seed is the new agent's first inbox message; the first is: {first}"
    );
    wait_for_seen_through_running(&state);
}

/// Scenario: The deck runs with `HOME` set to a relative path, so the user's
/// home folder cannot be determined. After an upgrade the user opens the list
/// with `W` and presses `a`: the deck says Ask your agent did not start and
/// why, and no agent starts.
#[spec("whats-new/ask/003")]
#[test]
fn whats_new_ask_003_without_a_home_folder_nothing_starts() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());

    // Relative, so the deck refuses it as a home folder; the harness and the
    // deck resolve it under the test's own folder, so nothing leaves it.
    let deck = tui(
        dir.path(),
        &state,
        &[("HOME", "no-home-folder".to_string())],
    );
    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.send_keys(b"a");
    deck.wait_for_string("Ask your agent did not start");

    let socket = deck.attach_socket_path();
    let agents = common::agent_records_on(socket);
    assert!(
        agents.is_empty(),
        "Ask your agent started an agent with no home folder: {:?}\n{}",
        agents
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
}
