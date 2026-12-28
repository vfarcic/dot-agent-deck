#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M9a: what a client is told across a restart of a cluster deck
//! whose agents the next daemon process adopts.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;
#[path = "support/substrate_restart.rs"]
mod substrate_restart;
#[path = "support/substrate_tui.rs"]
mod substrate_tui;

use dot_agent_deck::daemon_client::{DaemonClient, Incarnation};
use repository::*;
use serde_json::json;
use spec::spec;
use substrate_restart::*;
use substrate_tui::{tui_with_agent, tui_with_agent_as};

const AGENT: &str = "printf 'ADOPTION-READY\\n'; exec cat\n";

/// The process a `Hello` names, the id its agent ids belong to, and the
/// incarnation a client binds the ids it learns to.
fn identity_of(
    rt: &tokio::runtime::Runtime,
    client: &DaemonClient,
) -> (String, String, Incarnation) {
    let hello = rt
        .block_on(client.hello_response())
        .expect("the deck answers Hello");
    (
        hello
            .instance_id
            .clone()
            .expect("the deck names its process"),
        hello
            .agent_ids
            .clone()
            .expect("the deck names the id its agent ids belong to"),
        Incarnation::of_hello(&hello),
    )
}

fn listed(socket: &std::path::Path) -> Vec<String> {
    request(socket, json!({"op":"list-agents"}))["agent_records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

/// Scenario: Start an agent on a deck whose agents run on agent hosts, read what its Hello names, and replace only the test's daemon with SIGTERM. The new daemon names another process but the same id its agent ids belong to, which a client binds the ids it holds to; it lists the agent under the same id and gives the next agent another id, so a client reconnecting finds the same agents under the same ids and keeps their panes instead of showing them gone.
#[spec("substrate/restart/013")]
#[test]
fn restart_013_a_client_finds_the_same_agents_under_the_same_ids_after_a_restart() {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    std::fs::write(deck.root.join("agent.sh"), AGENT).unwrap();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    let rt = runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let id = started(&deck.socket, "pi", "adopted-agent", URL);
    let (process, agent_ids, incarnation) = identity_of(&rt, &client);

    deck.replace(libc::SIGTERM, false);

    let (process_after, agent_ids_after, incarnation_after) = identity_of(&rt, &client);
    assert_ne!(process_after, process, "another process answers");
    assert_eq!(
        agent_ids_after, agent_ids,
        "the agent ids still belong to the id a client knew"
    );
    assert!(
        incarnation_after.same_process(&incarnation),
        "a client keeps the ids it holds bound to the deck"
    );
    assert!(
        listed(&deck.socket).contains(&id),
        "the agent is listed under its id"
    );
    let next = started(&deck.socket, "pi", "next-agent", URL);
    assert_ne!(next, id, "an id an earlier process gave is not given again");
    let listed = listed(&deck.socket);
    assert!(listed.contains(&id) && listed.contains(&next), "{listed:?}");
    for agent in [id, next] {
        rt.block_on(client.stop_agent(&agent)).unwrap();
    }
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI and type into its pane. Replace the deck's daemon with SIGTERM and a new process on the same socket, as a cluster deck's pod is replaced, while the TUI stays open. The same pane stays open, shows that DOT Deck restarted, and a line typed afterwards reaches the agent, which answers it, rather than the pane saying the agent is gone.
#[spec("substrate/restart/027")]
#[test]
fn restart_027_a_tui_pane_stays_open_while_the_deck_is_replaced() {
    let (_fixture, deck) = tui_with_agent(
        &[],
        "#!/bin/sh\nstty -echo\necho TUI-ADOPT-READY\nwhile IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; done\n",
    );
    deck.wait_for_string("TUI-ADOPT-READY");
    deck.send_keys(b"before-restart\r");
    deck.wait_for_string("ANSWER:before-restart");
    let records = common::agent_records_on(deck.attach_socket_path());
    assert_eq!(records.len(), 1);
    let agent = records[0].id.clone();

    replace_tui_daemon(&deck);

    deck.wait_for_string(RESTART_NOTICE);
    deck.send_keys(b"after-restart\r");
    deck.wait_for_string("ANSWER:after-restart");
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("the deck restarted"), "{grid}");
    assert!(!grid.contains("disconnected"), "{grid}");
    let records = common::agent_records_on(deck.attach_socket_path());
    assert_eq!(
        records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [agent.as_str()],
        "the same agent, under the same id"
    );
    deck.send_keys(b"\x04"); // out of the pane, to command mode
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI that reports it needs input, so its card reads Needs Input. Replace the deck's daemon while the TUI stays open. After the restart notice, the new daemon lists the agent as needing input and its card reads Needs Input, the status it last reported, though the agent reported nothing since.
#[spec("substrate/restart/024")]
#[test]
fn restart_024_the_last_status_is_shown_after_the_deck_is_replaced() {
    let (_fixture, deck) = tui_with_agent(
        &[],
        "#!/bin/sh\nstty -echo\n\"$DOT_AGENT_DECK_EXE\" agent-event --type waiting\necho TUI-STATUS-READY\nexec cat >/dev/null\n",
    );
    deck.wait_for_string("TUI-STATUS-READY");
    deck.send_keys(b"\x04"); // to the dashboard, where the card is
    deck.wait_for_string("Needs Input");

    replace_tui_daemon(&deck);

    deck.wait_for_string(RESTART_NOTICE);
    // The new daemon's own view, which a client's earlier one cannot stand
    // in for.
    let status = || {
        common::agent_records_on(deck.attach_socket_path())
            .first()
            .and_then(|record| record.live.as_ref().map(|live| live.status.clone()))
    };
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || status()
            == Some(dot_agent_deck::state::SessionStatus::WaitingForInput)),
        "the new daemon shows the status the agent last reported: {:?}",
        status()
    );
    assert!(
        deck.wait_for_grid_string_within("Needs Input", std::time::Duration::from_secs(10)),
        "the card shows the status the agent last reported:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: On a deck whose agents run in Substrate, an OpenCode agent's provider refuses it because the usage limit is reached, so its card reads Blocked. Replace the deck's daemon while the TUI stays open. After the restart notice the new daemon lists the agent as blocked by a usage limit with the same reset time and without the provider's own message, and its card still reads Blocked.
#[spec("substrate/restart/082")]
#[test]
fn restart_082_a_blocked_agent_is_still_blocked_after_the_deck_is_replaced() {
    use dot_agent_deck::quota_block::BlockedKind;
    use dot_agent_deck::state::SessionStatus;
    let resets = chrono::Utc::now().timestamp() + 3 * 60 * 60;
    let limit = format!(
        r#"{{"session_id":"ses_e2e2662","event":"session.error","error_name":"APIError","error_message":"PROVIDERS-WORDS","response_markers":{{"error":{{"type":"usage_limit_reached","resets_at":{resets}}}}}}}"#
    );
    let (_fixture, deck) = tui_with_agent_as(
        &[],
        &opencode_reporting(&[&limit], "OPENCODE-BLOCKED"),
        "",
        "opencode",
    );
    let blocked = || {
        common::agent_records_on(deck.attach_socket_path())
            .first()
            .and_then(|record| record.live.as_ref()?.blocked.clone())
    };
    deck.wait_for_string("OPENCODE-BLOCKED");
    status_becomes(&deck, SessionStatus::Blocked);
    let before = blocked().expect("why it is blocked");
    assert_eq!(before.detail.as_deref(), Some("PROVIDERS-WORDS"));

    replace_tui_daemon(&deck);

    deck.wait_for_string(RESTART_NOTICE);
    status_becomes(&deck, SessionStatus::Blocked);
    let after = blocked().expect("why it is blocked");
    assert_eq!(after.kind, BlockedKind::UsageLimit);
    assert_eq!(after.resets_at_ms, Some(resets * 1000));
    assert_eq!(after.detected_at_ms, before.detected_at_ms);
    assert_eq!(after.detail, None);
    deck.send_keys(b"\x04");
    deck.wait_for_string("● Blocked");
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI while the cluster has no room for it. Replace the deck's daemon while the TUI stays open: the card still reads `Substrate · start failed` with `Did not start:` and the reason. Close it and replace the daemon again: the deck lists no agent.
#[spec("substrate/start/021")]
#[test]
fn start_021_a_failed_start_is_still_shown_after_the_deck_is_replaced() {
    const NO_ROOM: &str = "the cluster has no room for the agent";
    let (_fixture, deck) = tui_with_agent(
        &[("DOT_AGENT_DECK_E2E_DIRECT_START_FAIL", NO_ROOM)],
        "#!/bin/sh\nexec cat\n",
    );
    deck.wait_for_string("Did not start:");
    deck.send_keys(b"\x04"); // to the dashboard, where the card is
    let failed = || {
        common::agent_records_on(deck.attach_socket_path())
            .first()
            .and_then(|record| record.placement.clone())
            .and_then(|placement| placement.start_error)
    };
    assert_eq!(failed().as_deref(), Some(NO_ROOM));

    replace_tui_daemon(&deck);

    assert!(
        common::wait_until(std::time::Duration::from_secs(20), || failed().as_deref()
            == Some(NO_ROOM)),
        "the new daemon lists the failed start: {:?}",
        failed()
    );
    deck.wait_until_grid("the card after the restart", |grid| {
        grid.contains("Substrate · start failed") && grid.contains("Did not start:")
    });
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");

    replace_tui_daemon(&deck);
    assert!(common::agent_records_on(deck.attach_socket_path()).is_empty());
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI, and post a deck message to it that it never fetches. Replace the deck's daemon while the TUI stays open. The agent's card says DOT Deck restarted and that the message may not have reached the agent and is not sent again, naming its id.
#[spec("substrate/restart/025")]
#[test]
fn restart_025_the_card_names_messages_the_agent_had_not_confirmed() {
    let (_fixture, deck) = tui_with_agent(
        &[],
        "#!/bin/sh\nstty -echo\necho TUI-INBOX-READY\nexec cat >/dev/null\n",
    );
    deck.wait_for_string("TUI-INBOX-READY");
    let records = common::agent_records_on(deck.attach_socket_path());
    let pane = records[0].pane_id_env.clone().expect("pane id");
    let posted = request(
        deck.attach_socket_path(),
        json!({"op":"post-message", "pane_id":pane,
            "expected_agent_id":records[0].id, "subject":"task",
            "body":"UNCONFIRMED-2662", "origin":"seed"}),
    );
    assert_eq!(posted["ok"], true, "post-message: {posted}");
    let id = posted["id"].as_str().expect("the message id").to_string();
    let map = deck.workdir().join("state/actor-map.json");
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            std::fs::read_to_string(&map).is_ok_and(|text| text.contains(&id))
        }),
        "the actor map keeps the unconfirmed message"
    );

    replace_tui_daemon(&deck);

    wait_for_notice(&deck, &id);
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// A full-screen agent, as Claude Code is: it switches to the terminal's
/// alternate screen, and each time its terminal is resized, which the deck's
/// adoption asks for to have it redraw, it clears the screen and draws one
/// line from the top, counting its draws.
const FULL_SCREEN_AGENT: &str = "#!/bin/sh\nstty -echo\nn=0\ndraw() { n=$((n+1)); printf '\\033[H\\033[2JFULL-SCREEN-DRAW-%s\\r\\n' \"$n\"; }\nprintf '\\033[?1049h'\ntrap draw WINCH\ndraw\nwhile :; do sleep 1 & wait $!; done\n";

/// The number of [`FULL_SCREEN_AGENT`]'s last draw on `screen`, 0 when none
/// shows.
fn draws(screen: &str) -> u32 {
    const LEAD: &str = "FULL-SCREEN-DRAW-";
    screen
        .match_indices(LEAD)
        .filter_map(|(at, _)| {
            let digits: String = screen[at + LEAD.len()..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().ok()
        })
        .max()
        .unwrap_or(0)
}

/// Wait until `deck`'s screen shows the restart notice and names message `id`
/// as not sent again. All of it together: a frame reaches the screen in
/// pieces, so one line of the notice is no sign that the rest is drawn.
fn wait_for_notice(deck: &common::TuiDeck, id: &str) {
    deck.wait_until_grid(
        &format!("the restart notice, naming {id} as not sent again"),
        |grid| {
            [RESTART_NOTICE, "not sent again", id]
                .iter()
                .all(|shown| grid.contains(shown))
        },
    );
}

/// Post a deck message to the only agent of `deck`, which it never fetches,
/// and wait until the actor map keeps it as unconfirmed. Answers its id.
fn post_unconfirmed(deck: &common::TuiDeck, body: &str) -> String {
    let records = common::agent_records_on(deck.attach_socket_path());
    let pane = records[0].pane_id_env.clone().expect("pane id");
    let posted = request(
        deck.attach_socket_path(),
        json!({"op":"post-message", "pane_id":pane,
            "expected_agent_id":records[0].id, "subject":"task",
            "body":body, "origin":"seed"}),
    );
    assert_eq!(posted["ok"], true, "post-message: {posted}");
    let id = posted["id"].as_str().expect("the message id").to_string();
    let map = deck.workdir().join("state/actor-map.json");
    // Says only whether the id is there: the map holds the fixture's
    // capabilities, which stay out of the test's output.
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            std::fs::read_to_string(&map).is_ok_and(|text| text.contains(&id))
        }),
        "the actor map keeps the unconfirmed message {id}"
    );
    id
}

/// The rows and columns agent `id` runs at, as the daemon at `socket` lists it.
fn agent_size(socket: &std::path::Path, id: &str) -> Option<(u16, u16)> {
    common::agent_records_on(socket)
        .into_iter()
        .find(|record| record.id == id)
        .map(|record| (record.rows, record.cols))
}

/// Scenario: Start a full-screen agent from a repository in the TUI on a 160×45 terminal, post it a deck message it never fetches, and make the terminal 200×50. Replace the deck's daemon: the agent clears its screen and draws again, yet the TUI's card for it says DOT Deck restarted and names the message, and still does after the terminal is widened to 220×50 and the agent clears and draws once more.
#[spec("substrate/restart/044")]
#[test]
fn restart_044_a_full_screen_agent_does_not_hide_the_restart_notice() {
    let (_fixture, mut deck) = tui_with_agent(&[], FULL_SCREEN_AGENT);
    deck.wait_for_string("FULL-SCREEN-DRAW-");
    let agent = common::agent_records_on(deck.attach_socket_path())[0]
        .id
        .clone();
    let started = agent_size(deck.attach_socket_path(), &agent);
    let id = post_unconfirmed(&deck, "UNCONFIRMED-2662-RESIZED");

    deck.resize(200, 50);
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            agent_size(deck.attach_socket_path(), &agent) != started
        }),
        "the TUI resized the agent from {started:?}"
    );
    let resized = agent_size(deck.attach_socket_path(), &agent);
    let before = draws(&deck.snapshot_grid());

    replace_tui_daemon(&deck);

    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            draws(&deck.snapshot_grid()) > before
        }),
        "the agent cleared its screen and drew again after the restart:\n{}",
        deck.snapshot_grid()
    );
    wait_for_notice(&deck, &id);
    // The card shows the notice once the deck lists the agent, which can be
    // before the TUI's pane has attached to it again and given it its size.
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            agent_size(deck.attach_socket_path(), &agent) == resized
        }),
        "the TUI's reattach sized the adopted agent to its pane, {resized:?}: {:?}",
        agent_size(deck.attach_socket_path(), &agent)
    );

    let redrawn = draws(&deck.snapshot_grid());
    deck.resize(220, 50);
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            draws(&deck.snapshot_grid()) > redrawn
        }),
        "the agent cleared its screen and drew again at the new size"
    );
    wait_for_notice(&deck, &id);
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: Start a full-screen agent from a repository in the TUI, post it a deck message it never fetches, and replace the deck's daemon. The deck lists the agent as taken back, naming the message; a desktop-sized client attaching resizes the agent, which clears its screen and draws again, and its screen shows only what the agent drew. A second TUI opened on the same deck at 120×40 shows on the agent's card that DOT Deck restarted and the message's id, and the first TUI still does.
#[spec("substrate/restart/046")]
#[test]
fn restart_046_every_client_shows_the_restart_notice_outside_the_agents_screen() {
    let (_fixture, deck) = tui_with_agent(&[], FULL_SCREEN_AGENT);
    deck.wait_for_string("FULL-SCREEN-DRAW-");
    let socket = deck.attach_socket_path().to_path_buf();
    let agent = common::agent_records_on(&socket)[0].id.clone();
    let id = post_unconfirmed(&deck, "UNCONFIRMED-2662-CLIENTS");

    replace_tui_daemon(&deck);
    wait_for_notice(&deck, &id);

    let restarted =
        reported_restart(&socket, &agent).expect("the deck lists the agent as taken back");
    assert_eq!(restarted.unconfirmed, std::slice::from_ref(&id));

    let wait = std::time::Duration::from_secs(10);
    let mut desktop = Viewer::attach(&socket, &agent, "desktop-sized", (30, 90));
    assert!(
        common::wait_until(wait, || agent_size(&socket, &agent) == Some((30, 90))),
        "the desktop-sized client resized the agent: {:?}",
        agent_size(&socket, &agent)
    );
    assert!(
        desktop.shows(&["FULL-SCREEN-DRAW-"], wait),
        "the client's screen shows the agent's draw: {:?}",
        desktop.text()
    );
    let screen = desktop.text();
    assert!(
        !screen.contains("DOT Deck restarted") && !screen.contains(&id),
        "the agent's screen holds only what the agent drew: {screen:?}"
    );

    let second = common::TuiDeck::builder()
        .with_pty_size(120, 40)
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            deck.hook_socket_path().to_string_lossy(),
        )
        .with_env("DOT_AGENT_DECK_ATTACH_SOCKET", socket.to_string_lossy())
        .launch_with_fixture("minimal");
    wait_for_notice(&second, &id);
    drop((second, desktop));

    wait_for_notice(&deck, &id);
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// An OpenCode stand-in that reports, through `hook --agent opencode` in its
/// sandbox, the events of `then` after a session and a prompt, prints
/// `ready` and waits.
fn opencode_reporting(then: &[&str], ready: &str) -> String {
    let mut script = String::from(
        "#!/bin/sh\nstty -echo\nh() { printf '%s' \"$1\" | \"$DOT_AGENT_DECK_EXE\" hook --agent opencode; }\n",
    );
    for event in [
        r#"{"session_id":"ses_e2e2662","event":"session.created"}"#,
        r#"{"session_id":"ses_e2e2662","event":"session.prompt","prompt":"go"}"#,
    ]
    .iter()
    .chain(then)
    {
        script.push_str(&format!("h '{event}'\n"));
    }
    script.push_str(&format!("echo {ready}\nexec cat >/dev/null\n"));
    script
}

/// The new daemon's status for the deck's one agent, once it reads `want`.
fn status_becomes(deck: &common::TuiDeck, want: dot_agent_deck::state::SessionStatus) {
    let status = || {
        common::agent_records_on(deck.attach_socket_path())
            .first()
            .and_then(|record| record.live.as_ref().map(|live| live.status.clone()))
    };
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || status()
            == Some(want.clone())),
        "the deck shows {want:?}: {:?}",
        status()
    );
}

/// Scenario: On a deck whose agents run in Substrate, an OpenCode agent's run fails: it reports an error and then the idle that ends the run, and its card reads Error, as the deck keeps it for OpenCode. Replace the deck's daemon while the TUI stays open. After the restart notice the card still reads Error, the status it showed, not the Idle the agent reported last.
#[spec("substrate/restart/033")]
#[test]
fn restart_033_a_failed_opencode_run_still_reads_error_after_the_deck_is_replaced() {
    let (_fixture, deck) = tui_with_agent_as(
        &[],
        &opencode_reporting(
            &[
                r#"{"session_id":"ses_e2e2662","event":"session.error"}"#,
                r#"{"session_id":"ses_e2e2662","event":"session.idle"}"#,
            ],
            "OPENCODE-FAILED",
        ),
        "",
        "opencode",
    );
    deck.wait_for_string("OPENCODE-FAILED");
    status_becomes(&deck, dot_agent_deck::state::SessionStatus::Error);

    replace_tui_daemon(&deck);

    deck.wait_for_string(RESTART_NOTICE);
    status_becomes(&deck, dot_agent_deck::state::SessionStatus::Error);
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: On a deck whose agents run in Substrate, an OpenCode agent ends its turn, so its card reads Idle, and then a subagent's tool call arrives, which the card does not follow. Replace the deck's daemon while the TUI stays open. After the restart notice the card still reads Idle, not Thinking: the deck kept what the card showed, not the subagent's report.
#[spec("substrate/restart/034")]
#[test]
fn restart_034_a_subagents_tool_after_the_turn_does_not_make_the_card_busy_after_a_restart() {
    let (_fixture, deck) = tui_with_agent_as(
        &[],
        &opencode_reporting(
            &[
                r#"{"session_id":"ses_e2e2662","event":"session.idle"}"#,
                r#"{"session_id":"ses_e2e2662","event":"tool.execute.before","subagent_id":"child-1","tool_name":"bash","tool_input":{"command":"ls"}}"#,
            ],
            "OPENCODE-IDLE",
        ),
        "",
        "opencode",
    );
    deck.wait_for_string("OPENCODE-IDLE");
    status_becomes(&deck, dot_agent_deck::state::SessionStatus::Idle);

    replace_tui_daemon(&deck);

    deck.wait_for_string(RESTART_NOTICE);
    status_becomes(&deck, dot_agent_deck::state::SessionStatus::Idle);
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI and post a deck message to it that it never fetches. Its host stops answering, and the deck's daemon is replaced: the new daemon takes the agent back but cannot reach its host, so its card names nothing yet, and the deck's saved state still holds the message. The daemon is replaced again, the host answers again, and the agent's card says DOT Deck restarted and names the message, which the saved state still holds: naming it is no sign anyone read it.
#[spec("substrate/restart/035")]
#[test]
fn restart_035_messages_are_named_after_a_restart_whose_host_did_not_answer() {
    let (_fixture, deck) = tui_with_agent(
        &[],
        "#!/bin/sh\nstty -echo\necho TUI-INBOX-READY\nexec cat >/dev/null\n",
    );
    deck.wait_for_string("TUI-INBOX-READY");
    let records = common::agent_records_on(deck.attach_socket_path());
    let pane = records[0].pane_id_env.clone().expect("pane id");
    let posted = request(
        deck.attach_socket_path(),
        json!({"op":"post-message", "pane_id":pane,
            "expected_agent_id":records[0].id, "subject":"task",
            "body":"UNCONFIRMED-2662-TWICE", "origin":"seed"}),
    );
    assert_eq!(posted["ok"], true, "post-message: {posted}");
    let id = posted["id"].as_str().expect("the message id").to_string();
    let map = deck.workdir().join("state/actor-map.json");
    let kept = || std::fs::read_to_string(&map).is_ok_and(|text| text.contains(&id));
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), kept),
        "the actor map keeps the unconfirmed message"
    );
    let hosts = agent_host_pids(&deck);
    assert_eq!(hosts.len(), 1, "the agent's one host");
    let frozen = Frozen::new(hosts);

    replace_tui_daemon(&deck);
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            listed(deck.attach_socket_path()).len() == 1
        }),
        "the new daemon took the agent back"
    );
    // The adoption without the host leaves the message saved; the pane
    // naming it after the second replacement below is what shows it was not
    // let go here.
    assert!(
        kept(),
        "the message stays saved while the pane has not named it"
    );
    assert!(!deck.snapshot_grid().contains(&id));

    replace_tui_daemon(&deck);
    drop(frozen);

    wait_for_notice(&deck, &id);
    // Named is not read: the saved state keeps it as long as the agent runs,
    // so a later restart names it again.
    assert!(
        !common::wait_until(std::time::Duration::from_secs(3), || !kept()),
        "the saved state keeps the message after the pane named it"
    );
    deck.send_keys(b"\x04");
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
}

/// Scenario: On a deck whose agents run in Substrate, start an agent from a repository in the TUI, then make the deck's state directory read-only and close the agent. The deck cannot record that the agent is closing, so the close is refused: the TUI says the agent was not closed and why, the agent is still listed and its saved entry is not marked closing. Once the directory is writable again, closing it again removes it.
#[spec("substrate/restart/037")]
#[test]
fn restart_037_a_close_the_deck_cannot_record_is_refused_and_the_agent_kept() {
    use std::os::unix::fs::PermissionsExt;
    let state = common::harness_tempdir().unwrap();
    let state_dir = state.path().join("state");
    std::fs::create_dir(&state_dir).unwrap();
    let (_fixture, deck) = tui_with_agent(
        &[("DOT_AGENT_DECK_STATE_DIR", state_dir.to_str().unwrap())],
        AGENT,
    );
    deck.wait_for_string("ADOPTION-READY");
    let socket = deck.attach_socket_path();
    let agents = listed(socket);
    assert_eq!(agents.len(), 1, "{agents:?}");
    let saved = || -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(state_dir.join("actor-map.json")).unwrap()).unwrap()
    };
    assert_eq!(saved()["agents"].as_array().unwrap().len(), 1);

    let writable = Writable(state_dir.clone());
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    deck.send_keys(b"\x04"); // out of the pane, to command mode
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("The agent was not closed: the deck could not record");
    assert_eq!(listed(socket), agents, "the agent is kept");
    drop(writable);
    let entry = &saved()["agents"][0];
    assert!(
        !entry["closing"].as_bool().unwrap_or(false),
        "a refused close leaves the agent unmarked: {entry}"
    );

    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
    assert!(listed(socket).is_empty());
}

/// The screen as one line of words, so a check is not split by where a
/// long line wrapped.
fn screen_words(deck: &common::TuiDeck) -> String {
    deck.snapshot_grid()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Scenario: On a deck whose agents run in Substrate, start an agent in the TUI, then replace the daemon while the deck's state directory is read-only and the agent's host refuses the adoption for good, as an image too old to be taken back does, so its session ends. The deck keeps the sandbox and the agent listed as lost, with why, for the desktop's tile; the TUI's card says `Substrate · link lost` and `Ended:`, and its Substrate connection form shows a problem saying the sandbox was kept, why, and to close the agent. With the directory writable again, the TUI's close question warns that the sandbox will be deleted, and closing the agent ends its host and the problem goes away.
#[spec("substrate/restart/043")]
#[test]
fn restart_043_a_sandbox_kept_when_its_end_cannot_be_recorded_is_shown_and_deleted_by_a_close() {
    use std::os::unix::fs::PermissionsExt;
    let (_fixture, deck) = tui_with_agent(&[], AGENT);
    deck.wait_for_string("ADOPTION-READY");
    let state_dir = deck.workdir().join("state");
    assert!(
        state_dir.join("actor-map.json").is_file(),
        "the deck's state directory"
    );
    let hosts = agent_host_pids(&deck);
    assert_eq!(hosts.len(), 1, "the agent's one host");
    let frozen = Frozen::new(hosts.clone());

    replace_tui_daemon(&deck);
    assert!(
        common::wait_until(std::time::Duration::from_secs(10), || {
            listed(deck.attach_socket_path()).len() == 1
        }),
        "the new daemon took the agent back"
    );
    for dir in host_dirs(&state_dir) {
        std::fs::write(
            dir.join(dot_agent_deck::agent_host::E2E_BEFORE_ADOPTION_FILE),
            "",
        )
        .unwrap();
    }
    let writable = Writable(state_dir.clone());
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    drop(frozen);

    // The deck's problems, as the form reads them when it opens.
    let problems = || {
        request(
            deck.attach_socket_path(),
            json!({"op":"get-substrate-settings"}),
        )
        .to_string()
    };
    assert!(
        common::wait_until(std::time::Duration::from_secs(60), || problems()
            .contains("was kept")),
        "the deck lists the kept sandbox as a problem: {}",
        problems()
    );
    let rows = listed(deck.attach_socket_path());
    assert_eq!(
        rows.len(),
        1,
        "the ended agent stays listed, for a client to close"
    );
    // What the desktop's tile reads: the lost link, and why it was kept.
    let row = request(deck.attach_socket_path(), json!({"op":"list-agents"}))["agent_records"][0]
        ["placement"]
        .to_string();
    assert!(
        row.contains("\"failed\"") && row.contains("too old to be taken back"),
        "{row}"
    );
    // The TUI's card says so too, as the desktop's tile does from the
    // listing: the lost link, and that the sandbox was kept.
    deck.wait_until_grid("the agent's card says it ended, its sandbox kept", |grid| {
        let words = grid.split_whitespace().collect::<Vec<_>>().join(" ");
        words.contains("Substrate · link lost") && words.contains("Ended:")
    });
    deck.send_keys(b"\x04"); // out of the pane, to command mode
    deck.send_keys(b",");
    deck.wait_for_string("Substrate connection");
    deck.wait_until_grid("the kept sandbox's problem line", |grid| {
        let words = grid.split_whitespace().collect::<Vec<_>>().join(" ");
        words.contains("was kept")
            && words.contains("too old to be taken back")
            && words.contains("Close the agent to delete it")
    });
    assert!(
        hosts
            .iter()
            .all(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists()),
        "the sandbox's host is kept"
    );
    deck.send_keys(b"\x1b");
    deck.wait_for_absence("Substrate connection");

    drop(writable);
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    // The question warns the close deletes the sandbox, which it reads from
    // the placement the deck replacement must not drop.
    deck.wait_until_grid("the close question names the sandbox", |grid| {
        let words = grid.split_whitespace().collect::<Vec<_>>().join(" ");
        words.contains("The agent's sandbox and everything in it will be deleted.")
    });
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
    assert!(
        common::wait_until(std::time::Duration::from_secs(20), || {
            agent_host_pids(&deck).is_empty()
        }),
        "closing the agent ended its host"
    );
    deck.send_keys(b",");
    // The hint is the form's last line, below where a problem is shown, and
    // is there only once the deck's settings are.
    deck.wait_until_grid("the whole form", |grid| {
        [
            "Substrate connection",
            "sleep_after",
            "t test the connection",
        ]
        .iter()
        .all(|shown| grid.contains(shown))
    });
    assert!(
        !screen_words(&deck).contains("was kept"),
        "the problem went away"
    );
}
