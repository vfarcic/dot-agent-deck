#![cfg(feature = "e2e")]

//! PRD #89 Phase 1 — L2 (real-binary PTY) coverage for *snapshot freshness*.
//!
//! Today the saved-session snapshot is written ONLY at clean teardown/quit
//! (`run_tui`'s pre-teardown `config::SavedSession::snapshot(...)` block). PRD
//! #89 Phase 1 makes it continuously fresh: the snapshot must also be written
//! on meaningful TUI state changes (M1.2 — new pane, rename, tab open/close…)
//! and on the detach paths (M1.3 — Ctrl+W close-pane, disconnect, detach from
//! the quit dialog), coalesced so a burst of changes is one or two writes.
//!
//! These two tests drive the REAL binary through a PTY with
//! `DOT_AGENT_DECK_SESSION` redirected to a test-owned path, perform a state
//! change / detach WITHOUT quitting, and assert the snapshot file on disk
//! reflects it. They are RED until M1.2/M1.3 land: the only writer today is
//! teardown, which these tests never reach.
//!
//! No LLM tokens are spent — the panes run `sleep 600` (Agent: none).
//!
//! Decision 6: gated behind the `e2e` feature so `cargo test-fast` never
//! compiles it.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use spec::spec;

/// Create a plain dashboard pane (no mode) running `command` via the new-pane
/// flow, then wait until it has spawned and auto-focused (PaneInput → the
/// bottom bar shows `[Command Mode Ctrl+D]`). Mirrors `e2e_dashboard_selection`'s
/// `spawn_mode` minus the mode-selection Right(s): Ctrl+N → dir-picker (Space
/// confirms the cwd) → form (one Right from `dispatcher`, where the git work dir
/// opens it since issue #2895, to `No mode`, Enter past Mode, Enter past the default Name, clear
/// the Command field, type the command, Enter submits). The leading Ctrl+D
/// guarantees we drive the global Ctrl+N from Normal mode even when a previously
/// spawned pane left us in PaneInput (and resumes the focused pane when already
/// in Normal mode).
///
/// The Command field opens pre-filled with the previous spawn's command, and
/// typing appends to it: without the clear, a second call runs the two commands
/// run together (`sleep 600sleep 601`), which exits at once.
fn spawn_plain_pane(deck: &TuiDeck, command: &str) {
    deck.send_keys(b"\x04"); // Ctrl+D toggles between PaneInput and Normal
    deck.send_keys(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // Space → confirm current dir → new-pane form
    deck.wait_for_string("No mode"); // form up, Mode field focused at "dispatcher"
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right → No mode.
    deck.send_keys(b"\x1b[C");
    deck.send_keys(b"\r"); // Mode → Name
    deck.send_keys(b"\r"); // Name (default) → Command
    // The form has no clear-line key, so the pre-fill is popped with a run of
    // Backspace (0x7f) bytes; extra pops on an empty field are no-ops.
    deck.send_keys(&[0x7fu8; 64]);
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r"); // submit
    deck.wait_for_string("[Command Mode Ctrl+D]"); // pane spawned & auto-focused
}

/// Scenario: Launch the deck with `DOT_AGENT_DECK_SESSION` redirected to a
/// test-owned path that has NO prior snapshot, then create a new dashboard pane
/// running `sleep 600` via the new-pane flow (Ctrl+N → Space → form → submit)
/// and DO NOT quit. The new pane is a meaningful TUI state change, so a fresh
/// `session.toml` must be written to that path containing the new pane's
/// `sleep 600` command. RED today: the snapshot is only written at clean
/// teardown/quit, which this test never reaches — so the file never appears.
#[spec("session/save/001")]
#[test]
fn save_001_new_pane_state_change_writes_snapshot() {
    // A test-owned snapshot path the deck's `session_path()` will read/write
    // (via the `DOT_AGENT_DECK_SESSION` env). Kept alive for the whole test so
    // the dir is not reaped early.
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");

    // Precondition: a fresh launch (no `--continue`, restore not yet wired)
    // must not have written any snapshot yet — the RED signal below is purely
    // "the state change wrote nothing".
    assert!(
        !session_file.exists(),
        "no prior snapshot must exist at launch, but one was found at {session_file:?}"
    );

    // Meaningful state change WITHOUT quitting: create a new dashboard pane.
    spawn_plain_pane(&deck, "sleep 600");

    // The snapshot must now reflect the new pane. RED today (only teardown
    // writes the snapshot; we never quit), so the file never appears.
    let written =
        common::wait_for_file_substr_count(&session_file, "sleep 600", 1, Duration::from_secs(10));
    assert!(
        written,
        "creating a new dashboard pane is a meaningful state change (PRD #89 M1.2): a fresh \
         snapshot containing the pane's `sleep 600` command must be written to \
         {session_file:?} WITHOUT quitting, but no such snapshot appeared.\nFile exists: {}",
        session_file.exists()
    );
}

/// Scenario: Launch the deck with `DOT_AGENT_DECK_SESSION` redirected to a
/// test-owned path, create two `sleep 600` dashboard panes, detach to Normal
/// mode and arm the dashboard selection (`j` → `▸`), then DELETE any snapshot
/// already on disk, request the selected pane's close with Ctrl+W, and accept
/// the confirmation with Down+Enter. Closing a pane is a detach path that must flush a
/// fresh snapshot reflecting the (still non-empty) workspace — so a new
/// `session.toml` containing a surviving `sleep 600` pane must reappear, without
/// quitting.
#[spec("session/save/002")]
#[test]
fn save_002_detach_path_writes_snapshot() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");

    // Two dashboard panes present → a real workspace to detach from.
    spawn_plain_pane(&deck, "sleep 600");
    spawn_plain_pane(&deck, "sleep 600");

    // Detach to Normal mode and confirm both panes registered as cards.
    deck.send_keys(b"\x04"); // Ctrl+D → Normal mode / Dashboard
    deck.wait_for_string("2 agent(s)");

    // Arm the dashboard selection so Ctrl+W has a concrete card to close
    // (PRD #113: the destructive close is a no-op on an unarmed dashboard).
    deck.send_keys(b"j");
    deck.wait_for_string("\u{25b8}"); // ▸ — a card is highlighted

    // Remove any snapshot already written by the new-pane state changes (M1.2)
    // so the assertion below is provably driven by the detach path (M1.3), not
    // a stale earlier write.
    let _ = std::fs::remove_file(&session_file);

    // Detach path: request the selected pane's close, then deliberately accept
    // the safety confirmation. One card remains, so the workspace is non-empty.
    deck.send_keys(b"\x17"); // Ctrl+W → arm close confirmation
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B"); // Down → select Close
    deck.send_keys(b"\r"); // Enter → confirm close selected pane
    deck.wait_for_string("1 agent(s)"); // close took effect

    // The detach must have flushed a fresh snapshot reflecting the surviving
    // workspace. RED today: Ctrl+W writes no snapshot (only clean teardown
    // does), so the deleted file never reappears.
    let written =
        common::wait_for_file_substr_count(&session_file, "sleep 600", 1, Duration::from_secs(10));
    assert!(
        written,
        "closing a pane with Ctrl+W is a detach path (PRD #89 M1.3): a fresh snapshot \
         reflecting the surviving `sleep 600` workspace must be flushed to {session_file:?} \
         WITHOUT quitting, but no such snapshot reappeared after the close.\nFile exists: {}",
        session_file.exists()
    );
}

/// Drive the new-pane dialog to open the single orchestration in the `orch-deck`
/// fixture. The Mode chip row is `[dispatcher] [No mode] [Orch:
/// demo-orch] [schedule]` and the form opens on `dispatcher` in the harness's
/// git work dir (issue #2895), so TWO Rights select the orchestration; selecting an
/// orchestration HIDES the Command field, so a second Enter submits the form.
/// Mirrors `e2e_dashboard_selection`'s `open_orchestration`.
fn open_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n → directory picker
    deck.send_keys(b" "); // Space → confirm current dir → new-pane form
    deck.wait_for_string("No mode"); // form up, Mode field focused at "dispatcher"
    deck.send_keys(b"\x1b[C\x1b[C"); // Right ×2 → [Orch: demo-orch]
    deck.send_keys(b"\r"); // Mode → Name
    deck.send_keys(b"\r"); // submit (Command hidden for an orchestration)
}

/// Scenario: Launch the deck against the `orch-deck` fixture (one orchestration
/// `demo-orch` with `orchestrator`+`worker` `cat` roles) with
/// `DOT_AGENT_DECK_SESSION` redirected to a test-owned path, then open the
/// orchestration via the new-pane form (Ctrl+N → Right ×2 → Enter → Enter) and DO
/// NOT quit. Opening an orchestration tab is a meaningful state change (Phase 1
/// M1.1), so the coalescer flushes a fresh snapshot — and that snapshot must
/// capture the orchestration metadata (a `[panes.orchestration]` block carrying
/// the resolved `config_name`, the roles in display order, and the
/// `start_role_index`) so the daemon-empty restore path can later rebuild the
/// tab. RED today: the snapshot builder never populates `SavedPane.orchestration`
/// (it writes `orchestration = None`) and the orchestration SpawnPane path
/// records no `pane_metadata` for the role panes, so no `[panes.orchestration]`
/// block is ever written.
#[spec("session/save/004")]
#[test]
fn save_004_orchestration_tab_capture_writes_orchestration_metadata() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("orch-deck");
    deck.wait_for_string("No active agents");

    // Open the orchestration tab; its two `cat` role panes render as deck cards.
    open_orchestration(&deck);
    deck.wait_for_string("worker"); // the 2nd role card → orchestration tab is up

    // The flushed snapshot MUST carry the orchestration metadata. RED today:
    // capture is deferred to Step 2, so the `[panes.orchestration]` block never
    // appears (the snapshot has empty `pane_metadata` for orchestration panes,
    // so it is cleared rather than written with the block).
    let captured = common::wait_for_file_substr_count(
        &session_file,
        "[panes.orchestration]",
        1,
        Duration::from_secs(10),
    );
    assert!(
        captured,
        "opening an orchestration tab must capture orchestration metadata into the snapshot \
         (PRD #89 M2b.2/M2b.3 capture): a `[panes.orchestration]` block must be written to \
         {session_file:?} WITHOUT quitting, but none appeared.\nFile contents: {:?}",
        std::fs::read_to_string(&session_file).ok()
    );

    // The captured block must name the resolved orchestration config, its roles
    // (in display order), and the start cursor so the restore branch can rebuild
    // the tab faithfully.
    let toml = std::fs::read_to_string(&session_file).unwrap_or_default();
    assert!(
        toml.contains("config_name = \"demo-orch\""),
        "the captured orchestration block must record the resolved config name \
         (`config_name = \"demo-orch\"`).\nFile contents:\n{toml}"
    );
    assert!(
        toml.contains("orchestrator") && toml.contains("worker"),
        "the captured orchestration block must record both fixture roles \
         (`orchestrator`, `worker`).\nFile contents:\n{toml}"
    );
    assert!(
        toml.contains("start_role_index = 0"),
        "the captured orchestration block must record the start cursor \
         (`start_role_index = 0`, the `start = true` orchestrator at index 0).\nFile contents:\n{toml}"
    );
}

/// Scenario: Launch the deck with its session saves held for ten minutes after
/// each write and the terminal-error fault armed on a sentinel path, create two
/// dashboard panes (`sleep 600`, then `sleep 601`, clearing the form's
/// pre-filled command before each) and confirm the second one is not on disk
/// yet; then create the sentinel, so the deck's next wait for terminal input
/// fails with an I/O error and the deck leaves. The save on the way out must
/// still run: the snapshot's saved panes must carry exactly the commands
/// `sleep 600` and `sleep 601`, and the deck must still report the terminal
/// error.
#[spec("session/save/006")]
#[test]
fn save_006_terminal_io_error_still_runs_the_final_save() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    let fault = session_dir.path().join("terminal-io-error");

    let mut deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        // Hold every coalesced save for ten minutes after the last write, so
        // the second pane below is a change only the final save can write.
        .with_env("DOT_AGENT_DECK_TEST_SNAPSHOT_COALESCE_MS", "600000")
        .with_env(
            "DOT_AGENT_DECK_TEST_TERMINAL_IO_ERROR",
            fault.to_str().expect("fault path is UTF-8"),
        )
        .launch_with_fixture("plain-project");
    deck.wait_for_string("No active agents");

    spawn_plain_pane(&deck, "sleep 600");
    spawn_plain_pane(&deck, "sleep 601");
    deck.send_keys(b"\x04"); // Ctrl+D → Normal mode / Dashboard
    deck.wait_for_string("2 agent(s)");

    // Precondition: the coalescer is holding the second pane. Without this, a
    // pass below could come from an ordinary coalesced save.
    assert!(
        !common::wait_for_file_substr_count(&session_file, "sleep 601", 1, Duration::from_secs(2)),
        "the held coalescer must not have written the second pane before the fault; \
         snapshot at {session_file:?}:\n{}",
        std::fs::read_to_string(&session_file).unwrap_or_default()
    );

    // The fault: the render loop's next wait for terminal input fails.
    std::fs::write(&fault, b"").expect("create the terminal-error sentinel");
    let exited = deck.wait_for_exit_within(Duration::from_secs(30));
    assert!(
        exited.is_some(),
        "the deck must leave after its terminal input fails"
    );

    // Read the panes the snapshot holds, by their exact command: a substring
    // match would also accept the global `last_command`, or a malformed
    // command that merely contains `sleep 601`.
    let snapshot = std::fs::read_to_string(&session_file).unwrap_or_default();
    let pane_commands: Vec<String> = toml::from_str::<toml::Table>(&snapshot)
        .ok()
        .and_then(|table| table.get("panes").and_then(|p| p.as_array()).cloned())
        .unwrap_or_default()
        .iter()
        .map(|pane| {
            pane.get("command")
                .and_then(|c| c.as_str())
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert_eq!(
        pane_commands,
        ["sleep 600", "sleep 601"],
        "a terminal I/O error must still run the save on the way out, so the snapshot's \
         `[[panes]]` must be exactly the two panes created, `sleep 600` then `sleep 601`, \
         but {session_file:?} holds:\n{snapshot}"
    );
    assert!(
        deck.stream_text()
            .contains("DOT_AGENT_DECK_TEST_TERMINAL_IO_ERROR"),
        "the deck must still report the terminal error it left on; stream:\n{}",
        deck.stream_text()
    );
}
