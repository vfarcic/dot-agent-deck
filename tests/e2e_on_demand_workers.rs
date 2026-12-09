#![cfg(all(feature = "e2e", unix))]

//! PTY-attached, credential-free coverage for on-demand orchestration starts.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod view;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;
use std::cell::RefCell;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn launch() -> TuiDeck {
    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0")
        .launch_with_fixture("on-demand-workers");
    // The trigger files let the stand-in issue the genuine CLI from its own
    // pane, with the daemon-minted provenance, rather than impersonating it.
    let binary = common::contained_deck_binary();
    let script = format!(
        r#"#!/bin/sh
printf 'ON_DEMAND_ORCHESTRATOR_READY\n'
for n in 1 2; do
    while [ ! -f "delegate-$n" ]; do sleep 0.05; done
    '{}' delegate --to reviewer --task "ON_DEMAND_TASK_$n" > "delegate-$n.out" 2>&1
    result=$?
    printf '%s\n' "$result" > "delegate-$n.rc.tmp"
    mv "delegate-$n.rc.tmp" "delegate-$n.rc"
done
exec cat
"#,
        binary.display()
    );
    std::fs::write(deck.workdir().join("orchestrator.sh"), script)
        .expect("write synthetic orchestrator");
    deck.wait_for_string("No active agents");
    deck
}

fn open_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n: new pane.
    deck.send_keys(b" "); // Confirm current directory.
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C"); // Select the orchestration.
    deck.send_keys(b"\r"); // Name field.
    deck.send_keys(b"\r"); // Open the orchestration.
    deck.wait_for_string("ON_DEMAND_ORCHESTRATOR_READY");
}

fn roles(deck: &TuiDeck) -> Vec<(String, AgentRecord)> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .filter_map(|record| match &record.tab_membership {
            Some(TabMembership::Orchestration {
                name, role_name, ..
            }) if name == "on-demand" => Some((role_name.clone(), record)),
            _ => None,
        })
        .collect()
}

fn delegate(deck: &TuiDeck, number: usize) {
    std::fs::write(deck.workdir().join(format!("delegate-{number}")), "go")
        .expect("trigger delegate inside the orchestrator pane");
    let result_file = deck.workdir().join(format!("delegate-{number}.rc"));
    assert!(
        common::wait_until(TIMEOUT, || result_file.exists()),
        "the orchestrator's delegate CLI did not finish; grid:\n{}",
        deck.snapshot_grid()
    );
    let output = std::fs::read_to_string(deck.workdir().join(format!("delegate-{number}.out")))
        .expect("read delegate output");
    assert_eq!(
        std::fs::read_to_string(result_file)
            .expect("read delegate exit status")
            .trim(),
        "0",
        "delegate to an on-demand role must start an instance and succeed: {output}"
    );
}

fn wait_for_instance(deck: &TuiDeck, name: &str, task: &str) -> AgentRecord {
    let found = RefCell::new(None);
    assert!(
        common::wait_until(TIMEOUT, || {
            *found.borrow_mut() = roles(deck)
                .into_iter()
                .find_map(|(role, record)| (role == name).then_some(record));
            found.borrow().is_some()
        }),
        "delegate must start a new `{name}` instance; live roles: {:?}\ngrid:\n{}",
        roles(deck),
        deck.snapshot_grid()
    );
    let record = found.into_inner().expect("the named instance exists");
    let pane = record
        .pane_id_env
        .as_deref()
        .expect("instance has a pane id");
    assert!(
        view::wait_for(deck.attach_socket_path(), pane, task, TIMEOUT),
        "the task must reach {name}'s inbox: {}",
        view::text(deck.attach_socket_path(), pane)
    );
    assert!(
        view::messages(deck.attach_socket_path(), pane)
            .iter()
            .any(|message| {
                message.bind_agent.as_deref() == Some(record.id.as_str())
                    && message
                        .text
                        .as_deref()
                        .is_some_and(|body| body.contains(task))
            }),
        "the task must be bound to the newly started {name} agent"
    );
    record
}

/// Scenario: Open an on_demand orchestration through the TUI's new-pane form. Its orchestrator becomes visible, and the daemon's live pane list contains the orchestrator without the declared reviewer or coder workers.
#[test]
#[spec("orchestration/on-demand/003")]
fn on_demand_003_open_starts_only_the_orchestrator() {
    let deck = launch();
    open_orchestration(&deck);
    let names: Vec<_> = roles(&deck).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        ["orchestrator"],
        "on_demand opening must not spawn declared worker panes; grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Open an on_demand orchestration and have its synthetic orchestrator delegate twice to reviewer through the real CLI. Each task reaches a distinct reviewer-1 or reviewer-2 pane, and the first agent remains open with its original task despite clear = true.
#[test]
#[spec("orchestration/on-demand/004")]
fn on_demand_004_each_delegate_starts_a_new_instance_and_preserves_its_predecessor() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    assert_ne!(first.id, second.id, "each delegate starts a new agent");
    assert_ne!(
        first.pane_id_env, second.pane_id_env,
        "each instance has its own pane"
    );
    let live = roles(&deck);
    assert!(
        live.iter()
            .any(|(name, record)| name == "reviewer-1" && record.id == first.id),
        "the first reviewer must stay open despite clear = true; live roles: {live:?}"
    );
    let mut names: Vec<_> = live.into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["orchestrator", "reviewer-1", "reviewer-2"]);
    let first_pane = first.pane_id_env.as_deref().expect("first instance pane");
    assert_eq!(
        view::count_containing(deck.attach_socket_path(), first_pane, "ON_DEMAND_TASK_1"),
        1
    );
    assert_eq!(
        view::count_containing(deck.attach_socket_path(), first_pane, "ON_DEMAND_TASK_2"),
        0
    );
}
