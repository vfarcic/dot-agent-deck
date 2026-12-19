#![cfg(feature = "e2e")]

//! PRD #84 M1 — L2 reproducers for the rendering-contract failure modes that
//! only manifest through the full spawned-binary layout/resize pipeline.
//!
//! Each test spawns the real `dot-agent-deck` binary inside an isolated PTY,
//! drives a layout-changing event (terminal enlarge, zoom toggle, pane
//! close), and asserts a render-contract invariant on the
//! settled grid through the `vt100` parser. No LLM tokens are spent — panes
//! run `sleep` or the fixture's synthetic orchestration roles.
//!
//! IMPORTANT (PRD #84, and the PRD's own "race-y resize timing" note): these
//! reproducers were written against the PRE-M4 (pre-rework) code, which
//! resized every embedded pane's PTY on *every* layout-change path
//! (`Event::Resize`, the since-removed layout toggle → `resize_*_panes`, tab
//! open/close). In that pre-rework state the scramble /
//! empty-band symptoms were transient one-frame races that self-healed once
//! the path's resize fired, and so were NOT deterministically observable
//! through a PTY+vt100 harness that reads the settled grid. These tests are
//! therefore written as **invariant guards**: they exercise the real path and
//! assert the contract property the settled frame must satisfy. They flagged
//! (passed) against the pre-M4 code and pin the invariant for the M3/M4/M5
//! contract work — a regression that leaves the frame in the broken state
//! turns the guard RED. The deterministic widget-level RED for the same
//! defect class lives in `tests/render_terminal_widget.rs`.
//!
//! Decision 6: gated behind the `e2e` feature so `cargo test-fast` never
//! compiles it.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// Open the fixture's orchestration through the New Agent form.
fn open_orchestration_tab(deck: &TuiDeck) {
    deck.wait_for_string("No active agents");
    deck.send_bytes(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_bytes(b" "); // Space: choose current dir → new-pane form
    deck.wait_for_string("Mode:"); // form ready (Mode field present)
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right ×2 passes No mode to the first orchestration.
    deck.send_bytes(b"\x1b[C\x1b[C"); // Right ×2: select the first orchestration
    deck.wait_for_string("demo-orch");
    deck.send_bytes(b"\r\r"); // Mode → Name → submit
    deck.wait_for_string("Dashboard"); // tab strip appears only with ≥2 tabs
}

/// Widest rendered row, in display columns. `vt100::Screen::contents` trims
/// trailing blanks per row, so a row that reaches the right edge (a pane
/// border, the bottom bar) keeps its full length — this is how we observe
/// that the frame filled the terminal width rather than leaving an unfilled
/// band near the old width.
fn max_row_width(grid: &str) -> usize {
    grid.lines().map(|l| l.chars().count()).max().unwrap_or(0)
}

/// Scenario: Launch the deck at 80×24 with a `--continue` pane running
/// `sleep 600`, which auto-focuses (PaneInput) so its bordered `TerminalWidget`
/// renders nearly full-screen (bottom bar shows `[Command Mode Ctrl+D]`). Enlarge the
/// outer terminal to 120×24 (W → W+40), driving the `Event::Resize` path. The
/// next settled frame must fill the new width — a rendered row (the pane border
/// or the bottom bar) reaches close to column 120 — with no band of unfilled
/// columns leaving the frame stuck near the old 80-col width. Invariant guard:
/// against the PRE-M4 (pre-rework) code the empty-band symptom was a transient
/// pre-resize-propagation race that self-healed, so this pins the post-resize
/// "fills the new width" contract (extends the `resize/sigwinch` area;
/// goes/stays GREEN at M4).
#[spec("resize/render/001")]
#[test]
fn render_001_enlarge_fills_new_width() {
    let mut deck = TuiDeck::builder()
        .with_pty_size(80, 24)
        .with_continue_session("rp", "sleep 600")
        .launch_with_fixture("minimal");
    // --continue auto-focuses the restored pane: its TerminalWidget renders
    // nearly full-screen and the bottom bar shows [Command Mode Ctrl+D].
    deck.wait_for_string("[Command Mode Ctrl+D]");

    // Enlarge the outer terminal by 40 columns. The Event::Resize handler must
    // recompute layout and re-render to the new width.
    deck.resize(120, 24);

    // Invariant: the settled frame fills the enlarged width — some row reaches
    // close to column 120 (>=110 tolerates inner padding), proving the frame
    // reflowed rather than staying stuck near the old 80-col extent.
    deck.wait_until_grid("frame reflowed to the enlarged 120-col width", |g| {
        max_row_width(g) >= 110
    });
}

/// Scenario: Launch the deck at 120×32 with a `--continue` pane running
/// `sleep 600`, detach to the dashboard (Ctrl+D → Normal mode), and confirm
/// the restored No-agent pane's card body (`Launch an agent`) is rendered.
/// Zoom the dashboard with `z` and unzoom it with `z` again, waiting for the
/// `Zoom: on` and `Zoom: off` status messages. After the layout change the
/// pane's representation must stay intact — its card body is rendered again,
/// not dropped and not overwritten by a stale fragment of the zoomed layout. Invariant guard (riskiest catalog entry): the bottom-row
/// scramble the PRD describes is transient (the resize pass sizes panes from
/// the new layout), so this pins the observable "pane survives a layout
/// change intact" invariant; GREEN target at M4/M5.
#[spec("render/layout/001")]
#[test]
fn layout_001_layout_change_keeps_pane_intact() {
    // PRD #127: 200 cols so the Normal-mode bar renders the FULL labeled
    // `[New Agent n/Ctrl+N]` (at the default 120 it collapses to `[Ctrl+N]`
    // chips once the always-shown Schedules button is included).
    let deck = TuiDeck::builder()
        .with_pty_size(200, 40)
        .with_continue_session("rp", "sleep 600")
        .launch_with_fixture("minimal");
    deck.wait_for_string("[Command Mode Ctrl+D]");
    deck.send_bytes(b"\x04"); // Ctrl+D → dashboard / Normal mode
    deck.wait_for_string("[New Agent n/Ctrl+N]");
    // The restored No-agent pane's card body anchors the assertion.
    deck.wait_for_string("Launch an agent");

    // Change the dashboard's layout: zoom it, then unzoom it. PRD #312
    // removed the stacked/tiled toggle (`Ctrl+t`) this used to press; zoom is
    // the layout change left on the dashboard.
    deck.send_bytes(b"z");
    deck.wait_for_string("Zoom: on");
    deck.send_bytes(b"z");
    deck.wait_for_string("Zoom: off");

    // Invariant: the pane card body is still rendered after the layout change.
    deck.wait_until_grid("pane card intact after layout change", |g| {
        g.contains("Launch an agent")
    });
}

/// Scenario: Launch the deck against `orch-deck`, open its orchestration tab,
/// return to command mode with Ctrl+D,
/// request the close with Ctrl+W, move from Cancel to Close, and press Enter,
/// tearing the pane down and returning to a lone Dashboard. After the replace the
/// dashboard must render cleanly: the tab strip collapses (no `×` close glyph
/// remains) and no stale `demo-orch` fragment from the closed tab lingers.
/// This pins the "no stale fragment after replace" invariant; GREEN target at
/// M4/M5.
#[spec("render/layout/002")]
#[test]
fn layout_002_pane_close_leaves_no_stale_fragment() {
    let deck = TuiDeck::builder()
        .with_pty_size(120, 32)
        .launch_with_fixture("orch-deck");
    open_orchestration_tab(&deck);

    // Return from PaneInput to command mode, request the active orchestration tab's
    // close, and deliberately accept the safety confirmation.
    deck.send_bytes(b"\x04"); // Ctrl+D → command mode
    deck.send_bytes(b"\x17"); // Ctrl+W → arm close confirmation
    deck.wait_for_string("Close this tab and all its agents?");
    deck.send_bytes(b"\x1b[B"); // Down → select Close
    deck.send_bytes(b"\r"); // Enter → confirm close tab

    // Invariant: the tab strip collapses and no stale tab fragment remains.
    deck.wait_for_absence("×");
    deck.wait_until_grid("no stale orchestration fragment after pane close", |g| {
        !g.contains("demo-orch")
    });
}
