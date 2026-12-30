#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #2662 M5a: the blocked hosts of an agent in Substrate, as the TUI
//! shows them and the person allows them, against a real daemon on the
//! direct transport. The direct host runs no DNS stub; the e2e-only file
//! `e2e-net-blocked` in its state directory feeds the same table the stub
//! fills in an actor.
//!
//! Linux only, beside the other direct-host tests that read the host's
//! process table.

dot_agent_deck_test_harness::link!();

#[path = "support/directory_repository.rs"]
mod directory;

use std::path::{Path, PathBuf};
use std::time::Duration;

use dot_agent_deck::agent_host::{E2E_NET_BLOCKED_FILE, E2E_STATUS_FILE};
use dot_agent_deck::daemon_client::DaemonClient;
use spec::spec;

const LIMIT: Duration = Duration::from_secs(30);

/// The pane key the agent is started with.
const PANE: &str = "net-004";

/// A shell agent that reports itself idle and then waits.
const STAND_IN: &str = r#"stty -echo
printf 'NET-004-READY\n'
"$DOT_AGENT_DECK_EXE" agent-event --type finished
exec cat
"#;

/// Start `script` as `pane`, in Substrate, and answer its agent's id.
fn start(deck: &common::TuiDeck, pane: &str, script: &Path) -> String {
    let command = format!(
        "sh {}",
        shlex::try_quote(&script.to_string_lossy()).unwrap()
    );
    let reply = directory::start(
        deck.attach_socket_path(),
        serde_json::json!({"op":"start-agent","command":command,"cwd":deck.workdir(),
            "agent_type":"open_code","rows":24,"cols":80,"env":[["DOT_AGENT_DECK_PANE_ID",pane]]}),
    );
    assert_eq!(reply["ok"], true, "start the direct-host agent: {reply}");
    reply["id"].as_str().unwrap().into()
}

fn host_status(host: &std::path::Path) -> serde_json::Value {
    std::fs::read(host.join(E2E_STATUS_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// Scenario: Start the TUI with a shell agent placed in Substrate (the direct host stand-in), and have its host report that the agent's network refused pypi.org. The card shows `Blocked: pypi.org` and the badge `Substrate · blocked`, and `daemon status` names the host in its BLOCKED column. Pressing `b` opens the list with the host and its count; pressing `d` (Allow on this deck) clears it from the card and the list, the host is told, and `substrate show` lists pypi.org in the deck's network. A second refused host is then allowed for the agent alone with `substrate allow --pane`, and its line clears too.
#[spec("substrate/net/004")]
#[test]
fn net_004_the_tui_shows_a_blocked_host_and_allows_it_on_the_deck() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", directory::path(None))
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let script = deck.workdir().join("net-004.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let agent = start(&deck, PANE, &script);
    let pointer = deck.workdir().join(format!("state/sd/{PANE}.current"));
    assert!(
        common::wait_for_path(&pointer, LIMIT),
        "host pointer: {}",
        pointer.display()
    );
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap().trim());
    deck.wait_until_grid("the agent's card shows it runs in Substrate", |grid| {
        grid.contains("Substrate")
    });
    // Control: nothing blocked yet.
    assert!(!deck.snapshot_grid().contains("Blocked:"));

    std::fs::write(host.join(E2E_NET_BLOCKED_FILE), "pypi.org\n").unwrap();
    deck.wait_until_grid("the card shows the blocked host and the badge", |grid| {
        grid.contains("Blocked: pypi.org") && grid.contains("Substrate · blocked")
    });
    let status = deck.run_deck_cli(deck.workdir(), &["daemon", "status"]);
    let table = String::from_utf8_lossy(&status.stdout);
    assert!(
        table.contains("BLOCKED") && table.contains("pypi.org"),
        "daemon status names the blocked host: {table}"
    );

    deck.send_keys(b"b");
    deck.wait_until_grid("b opens the list with the host and its count", |grid| {
        grid.contains("Blocked hosts")
            && grid.contains("pypi.org  1 time")
            && grid.contains("Allow on this deck")
            && grid.contains("Allow for this agent")
    });
    deck.send_keys(b"d");
    deck.wait_until_grid(
        "the deck-wide allow is reported and the host leaves the list",
        |grid| {
            grid.contains("pypi.org is allowed on this deck.")
                && grid.contains("Nothing this agent looked up was blocked.")
        },
    );
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("the card's line and badge clear", |grid| {
        !grid.contains("Blocked: pypi.org") && !grid.contains("Substrate · blocked")
    });
    assert!(
        common::wait_until(LIMIT, || host_status(&host)["allow"]
            .as_array()
            .is_some_and(|a| a.iter().any(|h| h == "pypi.org"))),
        "the host was told: {}",
        host_status(&host)
    );
    let shown = deck.run_deck_cli(deck.workdir(), &["substrate", "show"]);
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(
        shown
            .lines()
            .any(|line| line.contains("network.allow") && line.contains("pypi.org")),
        "substrate show lists the allowed host: {shown}"
    );
    assert!(
        shown.contains("every agent may reach:") && shown.contains("pypi.org"),
        "{shown}"
    );

    // The same host refused again is not counted: it is allowed now.
    std::fs::write(
        host.join(E2E_NET_BLOCKED_FILE),
        "pypi.org\ndocs.example.com\n",
    )
    .unwrap();
    deck.wait_until_grid("only the new host is blocked", |grid| {
        grid.contains("Blocked: docs.example.com") && !grid.contains("Blocked: pypi.org")
    });
    let allowed = deck.run_deck_cli(
        deck.workdir(),
        &["substrate", "allow", "docs.example.com", "--pane", PANE],
    );
    assert!(allowed.status.success(), "{allowed:?}");
    deck.wait_until_grid("the agent-only allow clears the line", |grid| {
        !grid.contains("Blocked: docs.example.com")
    });
    let shown = deck.run_deck_cli(deck.workdir(), &["substrate", "show"]);
    assert!(
        !String::from_utf8_lossy(&shown.stdout).contains("docs.example.com"),
        "an allow for one agent leaves the deck's network alone"
    );
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// Scenario: Start the TUI with an agent of OpenCode's kind placed in Substrate (the direct host stand-in), and have its network refuse models.opencode.ai, which OpenCode looks up by itself. The card and `daemon status` stay as they were, and `b` lists the site. Once pypi.org is refused too, the card names that one alone and the badge says `Substrate · blocked`.
#[spec("substrate/net/016")]
#[test]
fn net_016_a_site_the_agent_looks_up_by_itself_leaves_its_card_alone() {
    const PANE: &str = "net-016";
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", directory::path(None))
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let script = deck.workdir().join("net-016.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let agent = start(&deck, PANE, &script);
    let pointer = deck.workdir().join(format!("state/sd/{PANE}.current"));
    assert!(common::wait_for_path(&pointer, LIMIT));
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap().trim());
    deck.wait_until_grid("the agent's card shows it runs in Substrate", |grid| {
        grid.contains("Substrate")
    });

    std::fs::write(host.join(E2E_NET_BLOCKED_FILE), "models.opencode.ai\n").unwrap();
    let listed = || {
        let agents = rt.block_on(client.list_agents()).expect("list");
        let placement = agents.into_iter().find(|a| a.id == agent)?.placement?;
        placement.blocked.map(|hosts| hosts.len())
    };
    assert!(
        common::wait_until(LIMIT, || listed() == Some(1)),
        "the deck lists the site: {:?}",
        listed()
    );
    deck.send_keys(b"b");
    deck.wait_until_grid("b lists the site", |grid| {
        grid.contains("Blocked hosts") && grid.contains("models.opencode.ai  1 time")
    });
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("the card is as it was", |grid| {
        !grid.contains("Blocked") && !grid.contains("Substrate · blocked")
    });
    let status = deck.run_deck_cli(deck.workdir(), &["daemon", "status"]);
    let table = String::from_utf8_lossy(&status.stdout);
    assert!(
        table.contains("BLOCKED") && !table.contains("models.opencode.ai"),
        "{table}"
    );

    std::fs::write(
        host.join(E2E_NET_BLOCKED_FILE),
        "models.opencode.ai\npypi.org\n",
    )
    .unwrap();
    deck.wait_until_grid("another site marks the card, alone", |grid| {
        grid.contains("Blocked: pypi.org")
            && !grid.contains("more)")
            && grid.contains("Substrate · blocked")
    });
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// Scenario: Start the TUI with a shell agent placed in Substrate (the direct host stand-in, with the stand-in egress policy), have its network refuse docs.rs, and allow docs.rs on the deck with `d` while the stand-in cluster refuses to write the agent's network. The list says the site was added to the deck's network and the agent was not updated; with the list closed, the running TUI's card says `network not updated` after the blocked site, and `b` shows why. Once the cluster answers again, allowing another site on the deck updates the agent and the card says neither any more.
#[spec("substrate/net/011")]
#[test]
fn net_011_a_running_tui_shows_and_clears_network_not_updated() {
    use dot_agent_deck::agent_link::direct::{NET_REFUSE_FILE, NETWORK_ENV};
    const PANE: &str = "net-011";
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", directory::path(None))
        .with_env(NETWORK_ENV, "1")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let script = deck.workdir().join("net-011.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let agent = start(&deck, PANE, &script);
    let pointer = deck.workdir().join(format!("state/sd/{PANE}.current"));
    assert!(
        common::wait_for_path(&pointer, LIMIT),
        "host pointer: {}",
        pointer.display()
    );
    let host = PathBuf::from(std::fs::read_to_string(&pointer).unwrap().trim());
    std::fs::write(host.join(E2E_NET_BLOCKED_FILE), "docs.rs\n").unwrap();
    deck.wait_until_grid("the card shows the blocked host", |grid| {
        grid.contains("Blocked: docs.rs")
    });
    // Control: the card says nothing of the network before the refusal.
    assert!(!deck.snapshot_grid().contains("network not updated"));

    let refuse = host.join(NET_REFUSE_FILE);
    std::fs::write(&refuse, "tcp connect error: Connection refused").unwrap();
    deck.send_keys(b"b");
    deck.wait_until_grid("b opens the list", |grid| {
        grid.contains("docs.rs  1 time") && grid.contains("Allow on this deck")
    });
    deck.send_keys(b"d");
    deck.wait_until_grid("the allow says the agent was not updated", |grid| {
        grid.contains("docs.rs was added to the deck's network, but these running")
            && !grid.contains("was not allowed")
    });
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("the running TUI's card says so", |grid| {
        grid.contains("Blocked: docs.rs · network not updated")
    });
    deck.send_keys(b"b");
    deck.wait_until_grid("the list says why", |grid| {
        grid.contains("The deck's network changed (change 1)")
            && grid.contains("Connection refused")
    });
    deck.send_keys(b"\x1b");

    std::fs::remove_file(&refuse).unwrap();
    let allowed = deck.run_deck_cli(
        deck.workdir(),
        &["substrate", "allow", "docs.example.com", "--all-agents"],
    );
    assert!(allowed.status.success(), "{allowed:?}");
    deck.wait_until_grid("the card's line clears", |grid| {
        grid.contains("Substrate")
            && !grid.contains("Blocked: docs.rs")
            && !grid.contains("etwork not updated")
    });
    rt.block_on(client.stop_agent(&agent)).unwrap();
}
