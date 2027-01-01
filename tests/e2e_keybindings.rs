#![cfg(feature = "e2e")]

//! L2 end-to-end keybinding tests (PRD #40 — Customizable Keybindings).
//!
//! Each function spawns the real `dot-agent-deck` binary inside an
//! isolated PTY, stages a `keybindings.toml` in the per-test HOME's
//! config dir (`$HOME/.config/dot-agent-deck/keybindings.toml`), drives
//! keystrokes through the PTY master, and asserts on the rendered grid
//! via the `vt100` parser. These tests are *interface-agnostic*: they
//! drop a config file and assert observable TUI behaviour, so they do
//! not depend on any not-yet-written config struct API.
//!
//! Decision 6: gated behind the `e2e` feature so CI's `cargo test-fast`
//! never compiles them. PRD #40 design: keybindings resolve CLIENT-SIDE
//! (the TUI event loop reads the config and matches keys to actions; the
//! daemon stays binding-agnostic), so placing the file under the
//! client's HOME and asserting on the rendered grid is the right level.
//!
//! ROUND 1 (RED): every test here is expected to FAIL until the
//! keybinding config system is implemented — today the deck does not
//! read `keybindings.toml` at all, so remapped keys do nothing, unbound
//! keys still fire their hardcoded defaults, and no fallback warning is
//! emitted.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// Scenario: Stage a `keybindings.toml` that rebinds the global
/// `new_pane` action from its default `Ctrl+n` to `Alt+Shift+l`, launch the
/// deck against the `minimal` fixture, and press `Alt+Shift+l`. The New Agent
/// directory picker should open. Close it, then press the old default
/// (`Ctrl+n`) followed by `?`, and confirm the help overlay opens with no
/// picker — proving the binding was resolved client-side from the config
/// rather than from the hardcoded default.
#[spec("keybindings/remap/001")]
#[test]
fn remap_001_global_action_rebind() {
    // PRD #40 catalog: keybindings/remap/001 — a config remap of a
    // GLOBAL action takes effect on the new combo and removes the old
    // default. Bindings resolve CLIENT-SIDE: the file lives under the
    // TUI client's HOME and the TUI event loop matches the keypress.
    // PRD #312 removed `toggle_layout`, which this test used to remap;
    // `new_pane` is a global action with an equally visible effect.
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[global]\n\
             new_pane = \"Alt+Shift+l\"\n",
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("No active agents");

    // Alt+Shift+l: Alt sends an ESC prefix; Shift+l is the uppercase
    // `L`. One write so crossterm decodes it as a single chord.
    deck.send_keys(b"\x1bL");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b"\x1b"); // Esc closes the picker
    deck.wait_for_absence("Select Directory");

    // The OLD default (Ctrl+n) must no longer open the picker once the action
    // has been rebound. Press it, then a known-default sentinel (`?` opens
    // help) so we can prove both keys were processed in order.
    deck.send_keys(b"\x0e"); // Ctrl+n
    deck.send_keys(b"?"); // help (default binding, unchanged)
    deck.wait_for_string("Create new agent");
    assert!(
        !deck.snapshot_grid().contains("Select Directory"),
        "old default Ctrl+n still opened the New Agent picker after the action \
         was rebound to Alt+Shift+l — client-side resolution should have \
         replaced the default binding.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a `keybindings.toml` written before the layout toggle was
/// removed, setting `toggle_layout` alongside a `help` remap, and launch the
/// deck against the `minimal` fixture. It must start normally, print a
/// warning naming `toggle_layout` and saying it was removed, and still apply
/// the rest of the file: `F1` opens the help overlay. `Ctrl+t` then toggles
/// nothing — no `Layout:` message appears.
#[spec("keybindings/remap/005")]
#[test]
fn remap_005_removed_toggle_layout_starts_with_a_readable_warning() {
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[global]\n\
             toggle_layout = \"Alt+Shift+l\"\n\
             [dashboard]\n\
             help = \"F1\"\n",
        )
        .launch_with_fixture("minimal");

    // The warning is printed before the TUI takes the screen, so it is in the
    // raw output stream rather than the settled grid.
    deck.wait_for_stream_string(
        "[global] toggle_layout' — ignored: the stacked/tiled layout toggle was removed",
    );
    deck.wait_for_string("No active agents");

    deck.send_keys(b"\x14"); // Ctrl+t
    deck.send_keys(b"\x1bOP"); // F1 under TERM=xterm-256color
    deck.wait_for_string("Create new agent");
    assert!(
        !deck.snapshot_grid().contains("Layout:"),
        "Ctrl+t must not toggle a layout any more.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a `keybindings.toml` that rebinds the dashboard
/// `help` action from `?` to `F1`, launch against the `minimal` fixture,
/// and press `F1`. The help overlay should appear (it carries the
/// "Create new agent" line).
#[spec("keybindings/remap/002")]
#[test]
fn remap_002_dashboard_action_rebind() {
    // PRD #40 catalog: keybindings/remap/002 — a config remap of a
    // DASHBOARD action (help: ? -> F1) takes effect; pressing F1 opens
    // the help overlay.
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[dashboard]\n\
             help = \"F1\"\n",
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("No active agents");

    // F1 under TERM=xterm-256color is the SS3 sequence ESC O P.
    deck.send_keys(b"\x1bOP");

    // The help overlay lists "Create new agent" among the global
    // shortcuts. RED today: F1 is not bound to anything, so the overlay
    // never opens and this times out.
    deck.wait_for_string("Create new agent");
}

/// Scenario: Stage a `keybindings.toml` that tries to hijack `Ctrl+C`
/// for another action (`new_pane = "Ctrl+C"`), launch against the
/// `minimal` fixture, and press `Ctrl+C`. The quit/detach modal ("Quit
/// dot-agent-deck?") must still open — `Ctrl+C` is a non-overridable
/// safety net, so an action bound to it can never hijack it. This is a
/// guard test: it must stay green so config can never disable the
/// emergency quit. (Quit is not a configurable action — `Ctrl+C` is
/// hardcoded in the event loop — so this exercises the GLOBAL-block
/// Ctrl+C exclusion path.)
#[spec("keybindings/safety/001")]
#[test]
fn safety_001_ctrl_c_always_quits() {
    // PRD #40 catalog: keybindings/safety/001 — Ctrl+C always opens the
    // quit modal even when another action is bound to Ctrl+C. Edge case
    // from the PRD: "Ctrl+C -> always quits regardless of config".
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[global]\n\
             new_pane = \"Ctrl+C\"\n",
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("No active agents");

    // Ctrl+C == 0x03.
    deck.send_keys(b"\x03");

    // The quit-confirmation modal renders "Quit dot-agent-deck?".
    deck.wait_for_string("Quit dot-agent-deck?");
}

/// Scenario: Stage a `keybindings.toml` that tries to hijack `Ctrl+C`
/// through the *tab-navigation* dispatch path by binding both
/// `move_left` and `move_right` to `Ctrl+C`, launch against the
/// `minimal` fixture, and press `Ctrl+C`. The quit/detach modal ("Quit
/// dot-agent-deck?") must still open — `Ctrl+C` is never routed through
/// the config tab-cycle path, so it can never be turned into a tab
/// switch. Regression guard for FIX2 (the `!is_ctrl_c` gate on the
/// Normal-mode move_left/move_right dispatch in src/app/ui.rs): before that
/// fix, `move_left = "Ctrl+C"` would have matched the tab-cycle branch
/// and consumed the keypress, so the quit modal would not open and this
/// would have been RED.
#[spec("keybindings/safety/002")]
#[test]
fn safety_002_ctrl_c_survives_tab_nav_hijack() {
    // PRD #40 catalog: keybindings/safety/002 — Ctrl+C always opens the
    // quit modal even when a TAB-NAV action (move_left / move_right) is
    // bound to Ctrl+C. Complements safety/001 (global-block path) by
    // covering the Normal-mode tab-cycle dispatch path.
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[dashboard]\n\
             move_left = \"Ctrl+C\"\n\
             move_right = \"Ctrl+C\"\n",
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("No active agents");

    // Ctrl+C == 0x03.
    deck.send_keys(b"\x03");

    // The quit-confirmation modal still renders "Quit dot-agent-deck?".
    deck.wait_for_string("Quit dot-agent-deck?");
}

/// Scenario: Stage a `keybindings.toml` that unbinds `new_pane`
/// (`new_pane = ""`), launch against the `minimal` fixture, and press
/// the default `Ctrl+n`. Nothing should happen — no directory picker /
/// new-pane flow opens. We then press the default `?` (help) and wait
/// for the help overlay, proving the deck is still in Normal mode and
/// processed the keystrokes in order, before asserting the directory
/// picker never appeared.
#[spec("keybindings/unbind/001")]
#[test]
fn unbind_001_empty_binding_is_noop() {
    // PRD #40 catalog: keybindings/unbind/001 — an empty-string binding
    // unbinds the action; the default key becomes a no-op. Edge case
    // from the PRD: "Empty binding (quit = \"\") -> action is unbound".
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            "[global]\n\
             new_pane = \"\"\n",
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("No active agents");

    // Ctrl+n == 0x0e. With new_pane unbound this must do nothing; today
    // the deck ignores the config and Ctrl+n opens the directory picker.
    deck.send_keys(b"\x0e");

    // `?` opens help only from Normal mode. If Ctrl+n was correctly a
    // no-op the deck is still in Normal mode and help opens; if the
    // directory picker had opened (RED, today), `?` is swallowed and the
    // help overlay never appears, so this times out.
    deck.send_keys(b"?");
    deck.wait_for_string("Create new agent");

    // And the directory-picker chrome must be absent.
    assert!(
        !deck.snapshot_grid().contains("Select Directory"),
        "Ctrl+n opened the directory picker even though new_pane was \
         unbound — the empty binding should have made it a no-op.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a malformed (unparseable) `keybindings.toml`, launch
/// against the `minimal` fixture, and confirm the deck still comes up
/// with default bindings working (`?` opens help) and emits a warning
/// mentioning "keybindings" on stderr (captured in the PTY byte stream).
#[spec("keybindings/fallback/001")]
#[test]
fn fallback_001_malformed_config() {
    // PRD #40 catalog: keybindings/fallback/001 — a malformed config
    // does not crash the deck: it falls back to defaults and warns on
    // stderr. Edge case from the PRD: "Malformed config -> warn on
    // stderr, fall back to defaults".
    let deck = TuiDeck::builder()
        .with_keybindings_toml(
            // Not valid TOML: dangling key, unterminated string, junk.
            "[global\n\
             quit = \n\
             === not toml ===\n",
        )
        .launch_with_fixture("minimal");

    // The deck still launches to its empty dashboard.
    deck.wait_for_string("No active agents");

    // Default bindings still work: `?` opens the help overlay.
    deck.send_keys(b"?");
    deck.wait_for_string("Create new agent");

    // A warning mentioning "keybindings" is printed to stderr at startup
    // (merged into the PTY byte stream before the TUI clears the screen,
    // so it survives in the rolling byte history). RED today: the deck
    // never reads keybindings.toml, so no such warning is emitted and
    // this times out.
    deck.wait_for_stream_string("keybindings");
}

/// Scenario: Seed a global `schedules.toml` (one enabled task, `kbsopen`) via
/// `DOT_AGENT_DECK_SCHEDULES`, launch against the `minimal` fixture, and from
/// the empty dashboard press the DEFAULT lowercase `s`. The "Schedules"
/// manager dialog must open — proving the dialog open-shortcut is routed
/// through the keybinding registry with a case-insensitive default (lowercase
/// `s` as well as `S`, like the registry's `t`/`T` and `l`/`L` pairs), rather
/// than the hardcoded uppercase-only `Shift+S`. We confirm the dialog (not
/// merely a button-bar label) opened by waiting for the seeded task name
/// `kbsopen`, which renders only inside the dialog's list. RED today: the
/// open-shortcut bypasses the registry and is uppercase-only, so lowercase `s`
/// is a no-op and the dialog never opens.
#[spec("keybindings/scheduler/001")]
#[test]
fn scheduler_001_lowercase_s_opens_manager() {
    // PRD #127 finding #4 (RED): the manager dialog open-shortcut is a
    // hardcoded `KeyCode::Char('S')` that bypasses the KbAction registry, so it
    // is uppercase-only and not remappable. The fix routes it through the
    // registry with a default that accepts lowercase `s` (case-insensitive,
    // keeping `S`). This test drops NO keybindings.toml — it asserts the
    // *default* binding accepts lowercase `s`.
    let dir = common::harness_tempdir().expect("scratch tempdir");
    let sched_path = dir.path().join("schedules.toml");
    std::fs::write(
        &sched_path,
        "[[scheduled_tasks]]\n\
         name = \"kbsopen\"\n\
         cron = \"0 9 * * *\"\n\
         working_dir = \"/tmp\"\n\
         command = \"cat\"\n\
         prompt = \"kbsopen prompt\"\n\
         enabled = true\n",
    )
    .expect("write fixture schedules.toml");

    let deck = TuiDeck::builder()
        .with_env("DOT_AGENT_DECK_SCHEDULES", sched_path.to_string_lossy())
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");

    // Default lowercase `s` in dashboard command mode.
    deck.send_keys(b"s");

    // The dialog lists the seeded task by name; `kbsopen` is unique to the
    // dialog's list (never the button bar), so its appearance proves the
    // manager dialog opened from the lowercase `s` press.
    deck.wait_for_string("kbsopen");
    drop(dir);
}

/// Scenario: Launch the deck with a restored pane running `cat`, which opens
/// focused, and type `tz` and Enter into it: `cat` echoes `tz` back and the
/// deck does not zoom. Press `Ctrl+D` for command mode, then a plain `t`,
/// which names nothing since the layout toggle was removed, and a plain `z`:
/// the deck zooms and the bar says `Zoom: on`, as `Ctrl+z` would, with no
/// `Layout:` message.
#[spec("keybindings/letters/004")]
#[test]
fn letters_004_plain_letter_acts_in_command_mode_and_reaches_the_pane_program() {
    let deck = TuiDeck::builder()
        .with_pty_size(200, 40)
        .with_continue_session("lp", "cat")
        .launch_with_fixture("minimal");
    // The restored pane opens focused: keys go to `cat`.
    deck.wait_for_string("[Command Mode Ctrl+D]");

    // In the pane, `t` and `z` are the program's: the tty echoes the line as
    // typed and `cat` prints it back, so it shows twice, and `z` does not zoom.
    deck.send_bytes(b"tz\r");
    deck.wait_until_grid("cat echoed the typed letters", |g| {
        // A row of the pane is its text between the pane's `│` borders.
        g.lines()
            .filter(|line| line.split('│').any(|cell| cell.trim() == "tz"))
            .count()
            >= 2
    });
    assert!(
        !deck.snapshot_grid().contains("Zoom:"),
        "a `z` typed into the pane zoomed the deck\n{}",
        deck.snapshot_grid()
    );

    // In command mode the same plain `z` is the zoom toggle. PRD #312: `t`
    // was the layout toggle's letter and now does nothing.
    deck.send_bytes(b"\x04"); // Ctrl+D → command mode
    deck.wait_for_string("[New Agent n/Ctrl+N]");
    deck.send_bytes(b"t");
    deck.send_bytes(b"z");
    deck.wait_for_string("Zoom: on");
    assert!(
        !deck.snapshot_grid().contains("Layout:"),
        "a plain `t` in command mode must not toggle a layout\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Launch the deck with a restored pane running `cat`, which opens
/// focused, and a seeded schedule. In the pane, type `ab` and press `Ctrl+R`:
/// the pane's terminal reprints the line (`^R`), so the chord reached the
/// program, and no rename opens. Press `Ctrl+D` for command mode, then
/// `Ctrl+S`: the Schedules manager opens, as a plain `s` does.
#[spec("keybindings/letters/007")]
#[test]
fn letters_007_ctrl_form_acts_in_command_mode_and_reaches_the_pane_program() {
    let dir = common::harness_tempdir().expect("scratch tempdir");
    let sched_path = dir.path().join("schedules.toml");
    std::fs::write(
        &sched_path,
        "[[scheduled_tasks]]\n\
         name = \"ctrlsopen\"\n\
         cron = \"0 9 * * *\"\n\
         working_dir = \"/tmp\"\n\
         command = \"cat\"\n\
         prompt = \"ctrlsopen prompt\"\n\
         enabled = true\n",
    )
    .expect("write fixture schedules.toml");
    let deck = TuiDeck::builder()
        .with_pty_size(200, 40)
        .with_env("DOT_AGENT_DECK_SCHEDULES", sched_path.to_string_lossy())
        .with_continue_session("lp", "cat")
        .launch_with_fixture("minimal");
    // The restored pane opens focused: keys go to `cat`.
    deck.wait_for_string("[Command Mode Ctrl+D]");

    // `Ctrl+R` in the pane is the program's: the pane's line discipline
    // answers it by reprinting the line, which it shows as `^R`.
    deck.send_bytes(b"ab\x12");
    deck.wait_until_grid("the pane's terminal reprinted the line on Ctrl+R", |g| {
        g.contains("ab^R")
    });
    assert!(
        !deck.snapshot_grid().contains("Rename: "),
        "Ctrl+R in the pane opened a rename\n{}",
        deck.snapshot_grid()
    );
    deck.send_bytes(b"\r");
    deck.wait_until_grid("cat echoed the line", |g| {
        g.lines()
            .filter(|line| line.split('│').any(|cell| cell.trim() == "ab"))
            .count()
            >= 2
    });
    assert!(
        !deck.snapshot_grid().contains("ctrlsopen"),
        "the Schedules manager opened from the pane\n{}",
        deck.snapshot_grid()
    );

    // In command mode the same kind of chord is the command.
    deck.send_bytes(b"\x04"); // Ctrl+D → command mode
    deck.wait_for_string("[New Agent n/Ctrl+N]");
    deck.send_bytes(b"\x13"); // Ctrl+S
    deck.wait_for_string("ctrlsopen");
    drop(dir);
}
