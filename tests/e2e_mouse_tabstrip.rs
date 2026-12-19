#![cfg(feature = "e2e")]

//! PRD #80 M3 — L2 synthetic tests for tab-strip mouse parity.
//!
//! Spawns the real `dot-agent-deck` binary inside an isolated PTY, opens a
//! second tab (an orchestration tab) so the tab strip renders, then drives the mouse
//! via SGR reports through the `TuiDeck::click` / `wait_for_in_grid` helpers:
//!   - mouse/tabstrip/001 — clicking a non-active tab header switches to it
//!     (same outcome as Tab / Ctrl+PageDown).
//!   - mouse/tabstrip/004 — a digit sent in the same burst as a tab-header click
//!     acts on the clicked tab's cards.
//!   - mouse/tabstrip/002 (click→close half) — clicking an orchestration tab's `[×]`
//!     opens the shared confirmation, whose Close choice closes it (same outcome
//!     as Ctrl+W). The presence/absence of `[×]`
//!     across tab kinds is pinned by the L1 spec in `render_tab_strip.rs`.
//!
//! Decision 6: gated behind the `e2e` feature so `cargo test-fast` never
//! compiles it.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// Open a second tab (an orchestration tab) so the deck has ≥2 tabs and the tab strip
/// renders. Drives Ctrl+N → directory picker → select current dir →
/// new-pane form → pick the fixture's orchestration → submit. Synchronizes on
/// observable screen state at each step. The tab strip only renders when
/// ≥2 tabs exist, so waiting for the `Dashboard` header to appear confirms
/// the second tab was created (the strip is hidden with a lone Dashboard).
fn open_orchestration_tab(deck: &TuiDeck, right_presses: usize, selected: &str) {
    deck.send_bytes(b"\x0e"); // Ctrl+N → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_bytes(b" "); // Space: choose current dir → new-pane form
    deck.wait_for_string("Mode:");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; one extra Right passes No mode, and `right_presses` keeps
    // counting from there.
    for _ in 0..right_presses + 1 {
        deck.send_bytes(b"\x1b[C");
    }
    deck.wait_for_string(selected);
    deck.send_bytes(b"\r\r"); // Mode → Name → submit
    deck.wait_for_string("Dashboard"); // tab strip appears only with ≥2 tabs
}

fn open_second_tab(deck: &TuiDeck) {
    deck.wait_for_string("No active agents");
    open_orchestration_tab(deck, 1, "demo-orch");
}

/// Scenario: With a Dashboard tab and an orchestration tab open (the latter is
/// active after creation), click the inactive `Dashboard` tab header in the
/// top strip. The deck must switch to the Dashboard view — the same outcome
/// as pressing Tab / Ctrl+PageUp — so the dashboard's session-count title
/// (`dot-agent-deck — N agent(s)`, shown only on the Dashboard tab, not on
/// an orchestration tab) appears, proving click-to-switch funnels through the shared
/// tab-switch action.
#[spec("mouse/tabstrip/001")]
#[test]
fn tabstrip_001_click_header_switches_tab() {
    let deck = TuiDeck::launch_with_fixture("orch-deck");
    open_second_tab(&deck);

    // The Dashboard header sits in the top strip and is currently inactive
    // (the freshly-opened orchestration tab is active). Click it.
    let (col, row) = deck
        .find_in_grid("Dashboard")
        .expect("tab strip should render a Dashboard header");
    deck.click(col + 1, row);

    // Switching to the Dashboard tab shows the dashboard's session-count title
    // (the orchestration tab view does not render it).
    deck.wait_for_string("dot-agent-deck \u{2014}");
}

/// Scenario: With a Dashboard tab and an orchestration tab open, click the `[×]`
/// close glyph on the orchestration tab's header. The tab must remain until the shared
/// confirmation appears and Close is explicitly chosen, then close — the same
/// outcome as Ctrl+W on that tab — leaving only the Dashboard, so the tab strip
/// collapses and no `×` glyph remains on screen.
#[spec("mouse/tabstrip/002")]
#[test]
fn tabstrip_002_click_close_glyph_closes_tab() {
    let deck = TuiDeck::launch_with_fixture("orch-deck");
    open_second_tab(&deck);

    // Click the orchestration tab's close affordance.
    let (col, row) = deck.wait_for_in_grid("×");
    deck.click(col, row);

    // The glyph is a request, not a one-click teardown: the tab and its close
    // affordance remain behind the shared Cancel-default modal.
    deck.wait_for_string("Close this tab and all its agents?");
    assert!(deck.snapshot_grid().contains('×'));
    deck.send_bytes(b"\x1b[B"); // Down → select Close
    deck.send_bytes(b"\r"); // Enter → confirm

    // Tab closed → back to a lone Dashboard → strip hidden, no × remains.
    deck.wait_for_absence("×");
}

/// Scenario: Open visibly distinct `alpha` and `beta` tabs so `beta` is active, then click the inactive `alpha` tab's real `×` and try both Ctrl+PageUp and Ctrl+PageDown while its confirmation is open. The modal must suppress navigation, and confirming must close the clicked/armed `alpha` tab while the active `beta` tab remains.
#[spec("mouse/tabstrip/003")]
#[test]
fn tabstrip_003_inactive_close_binds_target_and_modal_suppresses_navigation() {
    const TAB_NEXT: &[u8] = b"\x1b[6;5~";
    const TAB_PREV: &[u8] = b"\x1b[5;5~";

    let deck = TuiDeck::launch_with_fixture("tab-close-targets");
    deck.wait_for_string("No active agents");
    open_orchestration_tab(&deck, 1, "alpha");
    deck.wait_for_string("ALPHA_TAB_SENTINEL");
    open_orchestration_tab(&deck, 2, "beta");
    deck.wait_for_string("BETA_TAB_SENTINEL");

    // `wait_for_in_grid` returns the first ×: alpha's, while beta remains active.
    let (col, row) = deck.wait_for_in_grid("×");
    deck.click(col, row);
    deck.wait_for_string("Close this tab and all its agents?");
    assert!(deck.snapshot_grid().contains("BETA_TAB_SENTINEL"));

    // Each navigation chord is followed by a modal-selection move that makes
    // processing observable. The background must stay on beta throughout.
    deck.send_bytes(TAB_PREV);
    deck.send_bytes(b"\x1b[B");
    deck.wait_for_string("> Close");
    assert!(
        deck.snapshot_grid().contains("BETA_TAB_SENTINEL"),
        "Ctrl+PageUp must not switch the tab behind an open close modal"
    );
    deck.send_bytes(TAB_NEXT);
    deck.send_bytes(b"\x1b[A");
    deck.wait_for_string("> Cancel");
    assert!(
        deck.snapshot_grid().contains("BETA_TAB_SENTINEL"),
        "Ctrl+PageDown must not switch the tab behind an open close modal"
    );

    deck.send_bytes(b"\x1b[B");
    deck.send_bytes(b"\r");
    deck.wait_until_grid("clicked alpha tab closed while beta survives", |grid| {
        grid.contains("BETA_TAB_SENTINEL")
            && !grid.contains("ALPHA_TAB_SENTINEL")
            && grid.matches('×').count() == 1
    });
}

/// Scenario: With the Dashboard tab active and the `demo-orch` orchestration tab open behind it, send a click on that orchestration tab's header and the digit `1` in a single write, as a person who clicks a tab and types at once does. The deck must switch to the orchestration tab and focus its first role card, entering pane input (`[Command Mode Ctrl+D]` shows), rather than applying the digit to the Dashboard's card list, which holds no card.
#[spec("mouse/tabstrip/004")]
#[test]
fn tabstrip_004_a_digit_in_the_burst_of_a_tab_click_focuses_that_tabs_card() {
    let deck = TuiDeck::launch_with_fixture("orch-deck");
    open_second_tab(&deck);
    let (col, row) = deck
        .find_in_grid("Dashboard")
        .expect("tab strip should render a Dashboard header");
    deck.click(col + 1, row);
    deck.wait_for_string("dot-agent-deck \u{2014} 0/");
    if !deck.snapshot_grid().contains(" COMMAND ") {
        deck.send_bytes(b"\x04");
    }
    deck.wait_for_string(" COMMAND ");

    // The tab is named after the folder and its start role.
    let (col, row) = deck
        .find_in_grid("orchestrator-1 [")
        .expect("tab strip should render the orchestration tab's header");
    assert_eq!(row, 0, "the orchestration tab's header is in the tab strip");
    let (cx, cy) = (col + 2, row + 1);
    deck.send_bytes(format!("\x1b[<0;{cx};{cy}M\x1b[<0;{cx};{cy}m1").as_bytes());
    deck.wait_for_string("[Command Mode Ctrl+D]");
}
