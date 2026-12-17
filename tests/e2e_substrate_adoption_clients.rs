#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M9a: what a client is told across a restart of a cluster deck
//! whose agents the next daemon process adopts.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use dot_agent_deck::daemon_client::{DaemonClient, Incarnation};
use repository::*;
use serde_json::json;
use spec::spec;

const AGENT: &str = "printf 'ADOPTION-READY\\n'; exec cat\n";

/// The process a `Hello` names, the id its agent ids belong to, and the
/// incarnation a client binds the ids it learns to.
fn identity_of(rt: &tokio::runtime::Runtime, client: &DaemonClient) -> (String, String, Incarnation) {
    let hello = rt
        .block_on(client.hello_response())
        .expect("the deck answers Hello");
    (
        hello.instance_id.clone().expect("the deck names its process"),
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
