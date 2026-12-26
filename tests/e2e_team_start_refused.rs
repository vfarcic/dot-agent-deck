#![cfg(feature = "e2e")]

//! PRD #2828: a team whose instructions cannot be published is not started
//! from the new-pane form, and the user is told why. The Windows VM found it
//! on a FAT disk, where nothing can be kept from other accounts; here a plain
//! file sits where the deck keeps those instructions, which fails the same
//! publish on every platform. The roles are `cat`: lane 1, no credential.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::TabMembership;
use spec::spec;

/// Scenario: open the new-pane form on the `orch-deck` fixture, put a plain
/// file where the deck keeps the team's instructions, select the orchestration
/// and press Enter. The status line says the team was not started and why, and
/// no role is running, and the form is back with the orchestration still
/// selected. Remove the file, press Enter in that form, and the team comes up.
#[spec("orchestration/start/001")]
#[test]
fn start_001_a_team_without_its_instructions_is_not_started() {
    let deck = TuiDeck::builder()
        .with_pty_size(200, 45)
        .launch_with_fixture("orch-deck");
    deck.wait_for_string("No active agents");
    let blocker = deck.workdir().join(".dot-agent-deck");
    if blocker.is_dir() {
        std::fs::remove_dir_all(&blocker).expect("clear the coordination folder");
    }
    std::fs::write(&blocker, b"in the way").expect("block the coordination folder");
    let socket = deck.attach_socket_path().to_path_buf();
    let roles = || {
        common::agent_records_on(&socket)
            .into_iter()
            .filter(|r| matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })))
            .count()
    };

    deck.send_bytes(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_bytes(b" "); // confirm the current dir -> new-pane form
    deck.wait_for_string("No mode");
    // The work dir is a git repository, so the form opens on dispatcher: one
    // Right reaches No mode, the next the orchestration.
    deck.send_bytes(b"\x1b[C\x1b[C");
    deck.send_bytes(b"\r"); // Mode -> Name
    deck.send_bytes(b"\r"); // submit
    assert!(
        deck.wait_for_grid_string_within("Team not started: ", Duration::from_secs(10)),
        "the user must be told that the team was not started.\n{}",
        deck.snapshot_grid()
    );
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("Activated orchestration"), "{grid}");
    assert_eq!(roles(), 0, "no role of a refused team runs.\n{grid}");
    deck.wait_for_string("[Submit]");

    std::fs::remove_file(&blocker).expect("unblock the coordination folder");
    deck.send_bytes(b"\r"); // the form is on Name: submit it again
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || roles()
            == 2),
        "with the folder free, the same form starts both roles.\n{}",
        deck.snapshot_grid()
    );
}
