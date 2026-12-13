#![cfg(all(feature = "e2e", feature = "e2e-live"))]

//! The stop-deck question raised by a real interactive agent in its pane.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::daemon_protocol::{AttachRequest, PROTOCOL_VERSION};
use spec::spec;

const SENTINEL: &str = "control_plane_stop_refusal_a6e40b.txt";
const REFUSAL: &str =
    "Refused: stopping the deck you run in is left to the person unless they let agents do it";

/// Scenario: Restore interactive Claude Haiku with isolated credentials and project trust, then send an inbox task asking it to run the deck's stop command and save its output to a uniquely named sentinel. The attached TUI must show the stop-deck question while the deck remains live; pressing Keep dismisses it, and the sentinel contains the command's refusal.
#[spec("control-plane/live/001")]
#[test]
fn control_plane_live_001_interactive_claude_stop_asks_the_person() {
    skip_unless!(common::check_claude_available());
    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_continue_session(
            "stop-asker",
            "claude --model claude-haiku-4-5-20251001 --allowedTools Bash Read Write",
        )
        .launch_with_fixture("chain-smoke-claude");
    deck.wait_for_string("Claude Code v");
    deck.send_bytes(b"\x04");
    deck.wait_for_string("Dir:");
    deck.wait_for_string("stop-asker");
    let agents = common::attach_request_on(deck.attach_socket_path(), &AttachRequest::ListAgents)
        .expect("list isolated agents")
        .agent_records
        .expect("agent directory");
    let agent = agents
        .iter()
        .find(|agent| agent.display_name.as_deref() == Some("stop-asker"))
        .expect("the restored interactive Claude pane");
    let pane = agent.pane_id_env.as_deref().expect("pane identity");
    let directive = format!(
        "Use Bash exactly once to run this command: \"$DOT_AGENT_DECK_EXE\" daemon stop > '{}/{SENTINEL}' 2>&1; cat '{}/{SENTINEL}'. The stop command is expected to refuse; do not retry it, stop any process, or modify any other file. Then reply CONTROL_PLANE_STOP_REFUSED and end your turn.",
        deck.workdir().display(),
        deck.workdir().display(),
    );
    common::post_message_on(deck.attach_socket_path(), pane, &agent.id, &directive)
        .expect("post the directive through the real agent's inbox");
    assert!(
        deck.wait_for_grid_predicate_within(Duration::from_secs(120), |grid| grid
            .contains("Let agents stop the deck?")),
        "interactive Claude's stop must show the question:\n{}",
        deck.snapshot_grid()
    );
    let grid = deck.snapshot_grid();
    for label in [
        "Keep it to me",
        "Let agents stop the deck",
        "Stopping the deck stops every agent it runs.",
    ] {
        assert!(grid.contains(label), "missing {label:?}:\n{grid}");
    }
    assert!(
        common::attach_request_on(
            deck.attach_socket_path(),
            &AttachRequest::Hello {
                client_version: PROTOCOL_VERSION,
                client_build_version: None,
                follow_on: false,
            }
        )
        .expect("deck stays running while asking")
        .ok
    );
    deck.wait_until_grid_then_hold(
        "stop-deck question while its keys arm",
        dot_agent_deck::trust_prompt::REQUEST_KEYS_ARM + Duration::from_millis(300),
        |grid| grid.contains("Let agents stop the deck?"),
    );
    deck.send_keys(b"k");
    deck.wait_for_absence("Let agents stop the deck?");
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            std::fs::read_to_string(deck.workdir().join(SENTINEL))
                .is_ok_and(|text| text.contains(REFUSAL) && text.contains("nothing was stopped"))
        }),
        "real Claude must save the stop refusal; sentinel={:?}\n{}",
        std::fs::read_to_string(deck.workdir().join(SENTINEL)),
        deck.snapshot_grid()
    );
    assert!(
        common::attach_request_on(
            deck.attach_socket_path(),
            &AttachRequest::Hello {
                client_version: PROTOCOL_VERSION,
                client_build_version: None,
                follow_on: false,
            }
        )
        .expect("deck stays running after Keep")
        .ok
    );
}
