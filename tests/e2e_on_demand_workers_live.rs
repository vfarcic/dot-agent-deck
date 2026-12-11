#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! An interactive Haiku instance works in the attached on-demand tab.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;
use std::time::Duration;

const ORCHESTRATION: &str = "on-demand-live";
const SENTINEL: &str = "on-demand-012-sentinel-6e91b4.txt";
const CONTENT: &str = "ON_DEMAND_012_REAL_WORKER_6E91B4";
const REPORT: &str = "Created on-demand-012-sentinel-6e91b4.txt";
const WAIT: Duration = Duration::from_secs(180);

fn role(deck: &TuiDeck, wanted: &str) -> Option<AgentRecord> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| {
            matches!(&record.tab_membership,
                Some(TabMembership::Orchestration { name, role_name, .. })
                    if name == ORCHESTRATION && role_name == wanted)
        })
}

fn release(deck: &TuiDeck, step: &str) {
    std::fs::write(deck.workdir().join(step), "go\n").expect("release orchestrator step");
}

fn wait_step(deck: &TuiDeck, step: &str) -> String {
    let result = deck.workdir().join(format!("{step}.rc"));
    assert!(
        common::wait_for_path(&result, WAIT),
        "orchestrator step {step} never completed\n{}",
        deck.snapshot_grid()
    );
    let output = std::fs::read_to_string(deck.workdir().join(format!("{step}.out")))
        .expect("read real CLI output");
    assert_eq!(
        std::fs::read_to_string(result).unwrap().trim(),
        "0",
        "orchestrator {step} failed: {output}\n{}",
        deck.snapshot_grid()
    );
    output
}

/// Scenario: Open an on_demand orchestration from the TUI and delegate once from its scripted orchestrator to a real interactive Claude Haiku worker. See worker-1 work in the tab, create a unique sentinel and report with work-done naming the instance; instance list then shows it idle, and instance close removes its card and agent while the orchestrator stays open.
#[test]
#[spec("orchestration/on-demand/012")]
fn on_demand_012_a_real_interactive_worker_reports_and_closes() {
    skip_unless!(common::check_claude_available());
    let deck = TuiDeck::builder()
        .with_pty_size(200, 55)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let config = format!(
        "[[orchestrations]]\nname = {ORCHESTRATION:?}\non_demand = true\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"sh ./orchestrator-live.sh\"\nstart = true\n\n\
         [[orchestrations.roles]]\nname = \"worker\"\ncommand = \"claude --model claude-haiku-4-5-20251001 --allowedTools Bash Read Write\"\nclear = true\n"
    );
    std::fs::write(deck.workdir().join(".dot-agent-deck.toml"), config).unwrap();
    let task = format!(
        "Use Bash to run exactly: sleep 3; printf '%s\\n' '{CONTENT}' > '{}'. \
         Do not change any other project file. Then report this task done using \
         dot-agent-deck work-done exactly as the When done section instructs, including \
         its --task-id, with the summary '{REPORT}'. End your turn after reporting.",
        deck.workdir().join(SENTINEL).display()
    );
    std::fs::write(deck.workdir().join("delegate-task.md"), task).unwrap();
    // Every command executes in the actual orchestrator's pane, with its own
    // minted identity. The real worker consumes its native interactive inbox.
    std::fs::write(
        deck.workdir().join("orchestrator-live.sh"),
        r#"#!/bin/sh
printf 'ON_DEMAND_LIVE_ORCHESTRATOR_READY\n'
step() {
    name="$1"
    shift
    while [ ! -f "$name" ]; do sleep 0.1; done
    "$@" > "$name.out" 2>&1
    result=$?
    printf '%s\n' "$result" > "$name.rc.tmp"
    mv "$name.rc.tmp" "$name.rc"
}
step delegate-now dot-agent-deck delegate --to worker --task-file delegate-task.md
step report-now dot-agent-deck inbox fetch
step list-now dot-agent-deck instance list --json
step close-now dot-agent-deck instance close worker-1
step final-list-now dot-agent-deck instance list --json
exec cat
"#,
    )
    .unwrap();
    deck.approve_project_trust(deck.workdir());
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\r\r");
    deck.wait_for_string("ON_DEMAND_LIVE_ORCHESTRATOR_READY");
    assert!(role(&deck, "worker-1").is_none());
    release(&deck, "delegate-now");
    wait_step(&deck, "delegate-now");
    assert!(
        deck.wait_for_grid_predicate_within(WAIT, |grid| {
            grid.lines().any(|line| {
                line.contains("· worker-1")
                    && (line.contains("Thinking") || line.contains("Working"))
            })
        }),
        "a real worker must visibly work in its instance card\n{}",
        deck.snapshot_grid()
    );
    let worker = role(&deck, "worker-1").expect("delegated worker instance");
    let (col, row) = deck.wait_for_in_grid("worker-1");
    deck.click(col, row);
    assert!(
        deck.wait_for_grid_string_within("Claude Code v", WAIT),
        "the instance must contain interactive Claude, not a print-mode command\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_for_path(&deck.workdir().join(SENTINEL), WAIT),
        "interactive Haiku did not create its sentinel\n{}",
        deck.snapshot_grid()
    );
    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(SENTINEL))
            .unwrap()
            .trim(),
        CONTENT
    );
    let orchestrator = role(&deck, "orchestrator").expect("live orchestrator");
    let pane = orchestrator.pane_id_env.as_deref().unwrap();
    assert!(
        common::wait_until(WAIT, || {
            inbox_view::messages(deck.attach_socket_path(), pane)
                .iter()
                .any(|message| {
                    message.provenance.is_some()
                        && message
                            .text
                            .as_deref()
                            .is_some_and(|text| text.contains(REPORT) && text.contains("worker-1"))
                })
        }),
        "the orchestrator must receive the real worker's named report\nInbox:\n{}\nGrid:\n{}",
        inbox_view::text(deck.attach_socket_path(), pane),
        deck.snapshot_grid()
    );
    release(&deck, "report-now");
    let report = wait_step(&deck, "report-now");
    assert!(
        report.contains(REPORT) && report.contains("worker-1"),
        "{report}"
    );
    release(&deck, "list-now");
    let output = wait_step(&deck, "list-now");
    let listed: serde_json::Value = serde_json::from_str(&output).expect("JSON instance list");
    assert_eq!(listed.as_array().unwrap().len(), 1, "{output}");
    assert_eq!(listed[0]["name"], "worker-1", "{output}");
    assert_eq!(listed[0]["state"], "idle", "{output}");
    assert!(
        deck.wait_for_grid_predicate_within(WAIT, |grid| grid
            .lines()
            .any(|line| { line.contains("· worker-1") && line.contains("Idle") })),
        "the completed interactive worker must visibly become Idle\n{}",
        deck.snapshot_grid()
    );
    release(&deck, "close-now");
    wait_step(&deck, "close-now");
    assert!(
        common::wait_until(WAIT, || {
            !common::agent_records_on(deck.attach_socket_path())
                .iter()
                .any(|record| record.id == worker.id)
                && !deck.snapshot_grid().contains("· worker-1 ")
        }),
        "instance close must remove the real worker and its card\n{}",
        deck.snapshot_grid()
    );
    release(&deck, "final-list-now");
    let output = wait_step(&deck, "final-list-now");
    let listed: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(listed, serde_json::json!([]));
    assert!(role(&deck, "orchestrator").is_some());
}
