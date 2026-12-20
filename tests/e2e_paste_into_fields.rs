#![cfg(feature = "e2e")]

//! L2 tests of a paste that arrives while one of the deck's own text fields,
//! or no field, has the keyboard (PRD #2828).
//!
//! The terminal marks a paste (bracketed paste), so the tests send one as a
//! terminal does, with `\r` for each line break.

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;

/// `text` as a terminal sends it when the user pastes it.
fn paste(deck: &TuiDeck, text: &str) {
    deck.send_bytes(format!("\x1b[200~{text}\x1b[201~").as_bytes());
}

/// Scenario: on the dashboard of an empty deck the user pastes `?`, which as a
/// key opens the help, then presses `/` and pastes two lines: they stand in
/// the filter as one line, and no help was opened. In the New Agent form the
/// user pastes two lines into the Name and then into the Command: each shows
/// them as one line, the form stays open, and no agent is started.
#[spec("prompt/paste/001")]
#[test]
fn paste_001_lands_in_the_decks_fields_and_runs_no_command() {
    let deck = TuiDeck::launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");

    paste(&deck, "?");
    deck.send_keys(b"/");
    paste(&deck, "first\rsecond\r");
    deck.wait_for_string("/ first second");
    // The deck handles its input in order, so a help would be open by now.
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("Toggle this help"), "Grid:\n{grid}");
    deck.send_keys(b"\x1b"); // Esc → the filter goes
    deck.wait_for_absence("first second");

    deck.send_keys(b"\x0e"); // Ctrl+n → directory picker
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" "); // Space → confirm the directory → the form
    deck.wait_for_string("[No mode]");
    deck.send_keys(b"\r"); // Mode → Name
    paste(&deck, "named\rhere\r");
    deck.wait_for_string("named here");
    deck.send_keys(b"\t"); // Name → Command
    paste(&deck, "touch\rstarted\r");
    deck.wait_for_string("touch started");
    let grid = deck.snapshot_grid();
    assert!(
        grid.contains("named here") && grid.contains("New Agent"),
        "the form is open and holds both.\nGrid:\n{grid}"
    );

    deck.send_keys(b"\x1b"); // Esc → the form goes
    deck.wait_for_absence("touch started");
    deck.wait_for_string("No active agents");
}
