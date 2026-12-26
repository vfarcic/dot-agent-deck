#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M9a: what the clients show when an agent's start on a cluster
//! deck fails for good: the cluster has no room for it, or its repository
//! cannot be cloned.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/substrate_tui.rs"]
mod substrate_tui;

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use dot_agent_deck::agent_pty::LinkView;
use dot_agent_deck::daemon_protocol::{AttachRequest, KIND_REQ, KIND_STREAM_END, KIND_STREAM_OUT};
use spec::spec;
use substrate_tui::{tui_with_agent_in, tui_with_agent_on};

const NO_ROOM: &str = "the cluster has no room for the agent: no worker has room for the actor";

/// What an attach stream to `agent` shows, read until the deck ends it;
/// fails if it is still open after twenty seconds.
fn shown_until_the_stream_ends(socket: &Path, agent: &str) -> String {
    let mut stream = UnixStream::connect(socket).expect("connect to the attach socket");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let request = serde_json::to_vec(&AttachRequest::AttachStream {
        id: agent.to_string(),
        rows: None,
        cols: None,
        geometry_updates: false,
        client_id: None,
        shown: None,
    })
    .unwrap();
    let mut header = [0u8; 5];
    header[0] = KIND_REQ;
    header[1..].copy_from_slice(&(request.len() as u32).to_be_bytes());
    stream.write_all(&header).unwrap();
    stream.write_all(&request).unwrap();
    let mut shown = Vec::new();
    loop {
        let mut header = [0u8; 5];
        stream
            .read_exact(&mut header)
            .unwrap_or_else(|e| panic!("the stream did not end ({e}); it showed {shown:?}"));
        let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload).unwrap();
        match header[0] {
            KIND_STREAM_OUT => shown.extend(payload),
            KIND_STREAM_END => return String::from_utf8_lossy(&shown).into_owned(),
            _ => {}
        }
    }
}

/// The failed state both tests expect: the listing keeps the agent with its
/// start failed and `why`, its attach stream ends, and the TUI shows it on
/// the pane's border and the card, never as a lost link; then the person
/// closes it as any agent, and it is gone.
fn ends_as_a_start_that_failed(deck: &common::TuiDeck, why: &str) {
    deck.wait_for_string("Substrate · start failed");
    deck.wait_for_string("Did not start:");
    let records = common::agent_records_on(deck.attach_socket_path());
    assert_eq!(records.len(), 1, "listed until it is closed");
    let placement = records[0].placement.clone().expect("its placement");
    assert_eq!(placement.link, LinkView::StartFailed);
    let start_error = placement.start_error.expect("its reason");
    assert!(start_error.contains(why), "{start_error}");
    let shown = shown_until_the_stream_ends(deck.attach_socket_path(), &records[0].id);
    assert!(
        shown.contains(why),
        "the stream shows the reason: {shown:?}"
    );
    // The TUI stopped reattaching: its pane reads disconnected.
    deck.wait_for_string("start failed — disconnected");
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("link lost"), "{grid}");
    deck.send_keys(b"\x04"); // out of the pane, to command mode
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
    assert!(common::agent_records_on(deck.attach_socket_path()).is_empty());
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI while the cluster has no room for it. Its pane says the cluster has no room, and the pane's border and the card read `Substrate · start failed`, the card with `Did not start:` and the reason, not `link lost`; the deck still lists the agent with that reason, an attach stream to it ends after showing it, and closing it as any agent removes it.
#[spec("substrate/start/007")]
#[test]
fn start_007_a_start_the_cluster_has_no_room_for_ends_as_failed_in_the_tui() {
    let (_fixture, deck) = tui_with_agent_on(
        &[("DOT_AGENT_DECK_E2E_DIRECT_START_FAIL", NO_ROOM)],
        "#!/bin/sh\necho NEVER-STARTED\nexec cat\n",
        "",
    );
    deck.wait_for_string(NO_ROOM);
    ends_as_a_start_that_failed(&deck, NO_ROOM);
    assert!(!deck.snapshot_grid().contains("NEVER-STARTED"));
}

/// Scenario: On a deck whose agents run in Substrate, start an agent in the TUI in a folder its repository does not have. Its pane says the agent did not start on its host and names the folder, and it ends in the same failed state as a start the cluster refused: `Substrate · start failed` on the border and the card, `Did not start:` on the card, listed with that reason and its attach stream ended; closing it removes it.
#[spec("substrate/start/008")]
#[test]
fn start_008_a_clone_that_fails_ends_as_a_failed_start_in_the_tui() {
    let (_fixture, deck) = tui_with_agent_in(
        &[],
        "#!/bin/sh\necho NEVER-STARTED\nexec cat\n",
        ["", "no-such-folder"],
        "pi",
    );
    deck.wait_for_string("the agent did not start on its host");
    ends_as_a_start_that_failed(&deck, "no-such-folder");
    assert!(!deck.snapshot_grid().contains("NEVER-STARTED"));
}

/// Scenario: On a deck whose agents run in Substrate, start an agent in the TUI from a repository on a branch the repository does not have. The form stays open with git's reason, everything typed still in it, and the deck lists no agent.
#[spec("substrate/start/016")]
#[test]
fn start_016_a_branch_the_repository_does_not_have_is_said_in_the_form() {
    let (_fixture, deck) = tui_with_agent_on(&[], "#!/bin/sh\nexec cat\n", "no-such-branch");
    deck.wait_for_string("the repository could not be read");
    let grid = deck.snapshot_grid();
    assert!(grid.contains("New Agent"), "{grid}");
    assert!(grid.contains("Branch:       no-such-branch"), "{grid}");
    assert!(common::agent_records_on(deck.attach_socket_path()).is_empty());
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI while the cluster has no room for it. Once its card reads `Substrate · start failed` with `Did not start:` and its pane reads disconnected, the card names the agent's type, Pi, and reads Error, the stats bar counts one error, and nothing on the screen calls it Thinking, Working, Compacting or Running, because an agent that never started is not at work.
#[spec("substrate/start/009")]
#[test]
fn start_009_a_failed_start_reads_error_not_working_in_the_tui() {
    let (_fixture, deck) = tui_with_agent_on(
        &[("DOT_AGENT_DECK_E2E_DIRECT_START_FAIL", NO_ROOM)],
        "#!/bin/sh\necho NEVER-STARTED\nexec cat\n",
        "",
    );
    // The card's title names the agent's type (the `pi` command's), not
    // `No agent`, and its status is Error, the word the desktop shows for it
    // too. The stats bar counts it as one error. Waited for as one screen: a
    // frame arrives in pieces, so any one part may be drawn before another.
    let title = |grid: &str| {
        grid.lines()
            .find(|line| line.contains("widgets") && line.contains('●'))
            .map(str::to_string)
    };
    deck.wait_until_grid("the failed start's card, pane and count", |grid| {
        [
            "Substrate · start failed",
            "Did not start:",
            "start failed — disconnected",
        ]
        .iter()
        .all(|shown| grid.contains(shown))
            && title(grid)
                .is_some_and(|line| line.contains("● Error") && line.contains("Pi · widgets"))
            && grid.lines().any(|line| {
                line.contains(" active") && line.contains("1 active") && line.contains("1 error")
            })
    });
    let grid = deck.snapshot_grid();
    for working in ["Thinking", "Working", "Compacting", "Running"] {
        assert!(
            !grid.contains(working),
            "a failed start must not read {working}:\n{grid}"
        );
    }
    assert!(
        !title(&grid).is_some_and(|line| line.contains("No agent")),
        "the card names the agent's type and reads no `No agent`:\n{grid}"
    );
}
