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
//!   `H` on the hint does, and as `a` does;
//! - in the list, `a` asks your agent about the whole list: the list closes
//!   and the New Agent form opens titled `Ask your agent about what's new`,
//!   showing only Command with the deck's `default_command` filled in. Enter
//!   starts that agent on the deck, in a folder of the deck's own, whose
//!   first inbox message names every entry of the list and each page's
//!   `dot-agent-deck docs <page>` command; Escape starts nothing.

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
/// The list's first item, 2.0.0's first removal, shown only while it is open.
const FIRST_ITEM: &str = "The tiled layout is removed.";
/// Every entry the list shows as 2.0.0 after 1.0.0, in its order, with its
/// page: 2.0.0's four, removals first, and 1.5.0's one.
const RANGE: [(&str, &str); 5] = [
    (FIRST_ITEM, "keyboard-shortcuts"),
    (
        "The legacy session file is no longer read.",
        "session-management",
    ),
    (
        "Agents can be renamed from their dashboard card.",
        "session-management",
    ),
    (
        "The orchestration sidebar shows each role's model.",
        "orchestration",
    ),
    ("Schedules can run on a cron expression.", "scheduled-tasks"),
];
const FORM_TITLE: &str = "Ask your agent about what's new";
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
/// new since v2.0.0." with a `[Dismiss H]` button, and Escape records it seen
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
        grid.contains("[Dismiss H]") && !grid.contains("[Close]"),
        "the list's close button is `Dismiss`, with its key:\n{grid}"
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

/// Scenario: After an upgrade, on a terminal too short for the list, `W` opens
/// it with a count of the rows below and 1.5.0's item off the screen. PageDown
/// brings that item up and turns the count to the rows above, `k` scrolls back
/// one row, and PageUp returns to the top.
#[spec("whats-new/list/004")]
#[test]
fn whats_new_list_004_a_list_taller_than_the_screen_scrolls() {
    const LAST_ITEM: &str = "Schedules can run on a cron expression.";
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let mut builder = TuiDeck::builder().with_pty_size(120, 20);
    for (key, value) in whats_new_env(dir.path(), &state) {
        builder = builder.with_env(key, value);
    }
    let deck = builder.launch_with_fixture("minimal");
    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_until_grid("the top of the list", |grid| {
        grid.contains(FIRST_ITEM)
            && grid.contains("j/k scroll")
            && grid.contains(" \u{2193} ")
            && !grid.contains(" \u{2191} ")
            && !grid.contains(LAST_ITEM)
    });
    deck.send_keys(b"\x1b[6~");
    deck.wait_until_grid("the end of the list", |grid| {
        grid.contains(LAST_ITEM) && grid.contains(" \u{2191} ") && !grid.contains(" \u{2193} ")
    });
    deck.send_keys(b"k");
    deck.wait_until_grid("one row up from the end", |grid| {
        grid.contains(" \u{2191} ") && grid.contains("\u{2193} 1 more")
    });
    deck.send_keys(b"\x1b[5~");
    deck.wait_until_grid("the top again", |grid| {
        grid.contains(FIRST_ITEM) && !grid.contains(" \u{2191} ")
    });
}

/// The pane id of the agent whose folder is `dir`, when one runs: `Some(None)`
/// for an agent there that carries no pane id.
fn pane_in(socket: &Path, dir: &Path) -> Option<Option<String>> {
    common::agent_records_on(socket)
        .into_iter()
        .find(|record| {
            record
                .cwd
                .as_deref()
                .and_then(|cwd| std::fs::canonicalize(cwd).ok())
                .is_some_and(|cwd| cwd == dir)
        })
        .map(|record| record.pane_id_env)
}

/// A `config.toml` in `dir` whose `default_command` is a stand-in script that
/// writes its folder to the returned marker and then runs `cat`.
fn stand_in_config(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let marker = dir.join("stand-in-started-in");
    let script = dir.join("stand-in-agent.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\npwd > '{}'\nexec cat\n", marker.display()),
    )
    .expect("write the stand-in agent");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in executable");
    let config = dir.join("config.toml");
    std::fs::write(
        &config,
        format!("default_command = \"{}\"\n", script.display()),
    )
    .expect("write config.toml");
    (config, script, marker)
}

/// Open the list from the hint, press `a`, and wait for the What's new form.
fn open_ask_form(deck: &TuiDeck) -> String {
    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_for_string(FIRST_ITEM);
    deck.send_keys(b"a");
    deck.wait_until_grid("the What's new form", |grid| {
        grid.contains(FORM_TITLE) && grid.contains("[Submit]")
    });
    deck.snapshot_grid()
}

/// Scenario: After an upgrade, with `default_command` set to a stand-in script
/// that records its folder and then waits, the user opens the list with `W`
/// and presses `a`. The list closes and the New Agent form opens titled for
/// What's new, showing only Command, with the stand-in filled in. Enter starts
/// the stand-in in the empty `whats-new-agent` folder beside the What's new
/// state, private to the user; its first inbox message names every entry of
/// 2.0.0 and 1.5.0, in the list's order, and each page's `dot-agent-deck docs` command, the list is
/// recorded seen, and the next launch brings the agent back and shows no hint.
#[spec("whats-new/ask/001")]
#[test]
fn whats_new_ask_001_asking_your_agent_opens_the_form_and_starts_a_seeded_agent() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let (config, script, marker) = stand_in_config(dir.path());
    let extra = [(
        "DOT_AGENT_DECK_CONFIG",
        config.to_string_lossy().into_owned(),
    )];

    let deck = tui(dir.path(), &state, &extra);
    let form = open_ask_form(&deck);
    assert!(
        !form.contains(FIRST_ITEM),
        "the list closed for the form:\n{form}"
    );
    for absent in ["Dir:", "Name:", "Mode:", "No mode", "[dispatcher]"] {
        assert!(
            !form.contains(absent),
            "the form shows only Command ({absent:?}):\n{form}"
        );
    }
    let command = form
        .lines()
        .find(|line| line.contains("Command:"))
        .unwrap_or_else(|| panic!("no Command row:\n{form}"));
    assert!(
        command.contains(&script.display().to_string()),
        "the command is the deck's default_command:\n{form}"
    );

    deck.send_keys(b"\r");
    let folder = std::fs::canonicalize(state.with_file_name("whats-new-agent"))
        .expect("the agent's folder was created beside the state file");
    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(&folder)
            .expect("the folder's metadata")
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o700, "the folder is private to the user");
    let socket = deck.attach_socket_path();
    let started = common::wait_until(STATE_WAIT, || pane_in(socket, &folder).is_some());
    assert!(
        started,
        "no pane started in {} after Enter on the form; agents: {:?}\n{}",
        folder.display(),
        common::agent_records_on(socket)
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
    let pane_id = pane_in(socket, &folder)
        .flatten()
        .expect("the started pane carries its pane id");
    assert!(
        common::wait_until(STATE_WAIT, || std::fs::read_to_string(&marker).is_ok_and(
            |cwd| std::fs::canonicalize(cwd.trim()).ok() == Some(folder.clone())
        )),
        "the deck's default_command did not run in its folder: marker {:?}",
        std::fs::read_to_string(&marker)
    );

    assert!(
        inbox_view::wait_for(socket, &pane_id, FIRST_ITEM, STATE_WAIT),
        "the new agent's inbox never received the seed; inbox: {:?}",
        inbox_view::text(socket, &pane_id)
    );
    let first = inbox_view::messages(socket, &pane_id)
        .into_iter()
        .next()
        .and_then(|message| message.text)
        .unwrap_or_default();
    let mut after = 0;
    for (text, page) in RANGE {
        let at = first[after..].find(text).unwrap_or_else(|| {
            panic!("the seed, the agent's first inbox message, names {text:?} in the list's order: {first}")
        });
        after += at;
        let docs = format!("dot-agent-deck docs {page}");
        assert!(first.contains(&docs), "the seed asks for `{docs}`: {first}");
    }
    assert!(
        first.contains("Zoom the focused pane with z."),
        "the seed gives the removal's replacement: {first}"
    );
    wait_for_seen_through_running(&state);
    drop(deck);

    // The folder outlives the deck, so the next launch restores the agent and
    // focuses it: not `first_frame`'s empty dashboard. The footer draws a due
    // hint in this mode too.
    let deck = tui(dir.path(), &state, &extra);
    deck.wait_until_grid("the restored agent and the footer", |grid| {
        grid.contains("· whats-new") && grid.contains("[Command Mode")
    });
    let frame = deck.snapshot_grid();
    assert!(
        !frame.contains(HINT),
        "the list came back after it was asked about:\n{frame}"
    );
}

/// Scenario: After an upgrade the user opens the list with `W`, presses `a`
/// and then Escape on the New Agent form. The form closes to the dashboard,
/// no agent starts, and the list stays dismissed: it was closed for the form.
#[spec("whats-new/ask/003")]
#[test]
fn whats_new_ask_003_escape_on_the_form_starts_nothing() {
    let dir = common::harness_tempdir().expect("tempdir");
    let state = upgraded_state(dir.path());
    let (config, _script, marker) = stand_in_config(dir.path());

    let deck = tui(
        dir.path(),
        &state,
        &[(
            "DOT_AGENT_DECK_CONFIG",
            config.to_string_lossy().into_owned(),
        )],
    );
    open_ask_form(&deck);
    deck.send_keys(b"\x1b");
    deck.wait_for_absence(FORM_TITLE);
    let frame = first_frame(&deck);
    assert!(
        !frame.contains(HINT),
        "the hint went down with the list:\n{frame}"
    );
    wait_for_seen_through_running(&state);

    let socket = deck.attach_socket_path();
    let agents = common::agent_records_on(socket);
    assert!(
        agents.is_empty() && !marker.exists(),
        "Escape on the form started an agent: {:?}\n{}",
        agents
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>(),
        deck.snapshot_grid()
    );
}
