#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! An interactive Haiku instance works in the attached on-demand tab.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;
use std::time::{Duration, Instant};

const ORCHESTRATION: &str = "on-demand-live";
const SENTINEL: &str = "on-demand-012-sentinel-6e91b4.txt";
const CONTENT: &str = "ON_DEMAND_012_REAL_WORKER_6E91B4";
const REPORT: &str = "Created on-demand-012-sentinel-6e91b4.txt";
const WAIT: Duration = Duration::from_secs(45);
// Leave room for failure diagnostics and teardown before nextest's 180s kill.
const TOTAL_WAIT: Duration = Duration::from_secs(140);

fn wait_for(deck: &TuiDeck, deadline: Instant, phase: &str, predicate: impl Fn() -> bool) {
    let timeout = WAIT.min(deadline.saturating_duration_since(Instant::now()));
    let started = Instant::now();
    eprintln!("[on-demand-live] phase: {phase} (budget {timeout:?})");
    assert!(
        common::wait_until(timeout, predicate),
        "on-demand live phase {phase:?} timed out after {timeout:?}\nInbox: {:#?}\nGrid:\n{}",
        inbox_view::all_messages(deck.attach_socket_path()),
        deck.snapshot_grid()
    );
    eprintln!(
        "[on-demand-live] {phase} completed in {:?}",
        started.elapsed()
    );
}

fn wait_grid(deck: &TuiDeck, deadline: Instant, phase: &str, needle: &str) {
    wait_for(deck, deadline, phase, || {
        deck.snapshot_grid().contains(needle)
    });
}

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

fn wait_step(deck: &TuiDeck, deadline: Instant, step: &str) -> String {
    let result = deck.workdir().join(format!("{step}.rc"));
    wait_for(deck, deadline, step, || result.exists());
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

/// Scenario: Open an on_demand orchestration from the TUI and delegate once from its scripted orchestrator to a real interactive Claude Haiku worker. See worker-1 work in the tab, create a unique sentinel and report with work-done naming the sentinel and instance with task provenance; instance list then shows it idle and the orchestrator is reminded of it, and instance close removes its card and agent while the orchestrator stays open.
#[test]
#[spec("orchestration/on-demand/012")]
fn on_demand_012_a_real_interactive_worker_reports_and_closes() {
    skip_unless!(common::check_claude_available());
    let deadline = Instant::now() + TOTAL_WAIT;
    let deck = TuiDeck::builder()
        .with_pty_size(200, 55)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_env("PATH", common::path_with_binary_dir())
        .with_env("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0")
        // Issue #2951: one reminder, two seconds after the worker goes idle.
        .with_env("DOT_AGENT_DECK_TEST_IDLE_REMINDER_SCHEDULE_MS", "2000")
        .launch_with_fixture("minimal");
    wait_grid(&deck, deadline, "dashboard ready", "No active agents");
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
    wait_grid(&deck, deadline, "directory picker", "Select Directory");
    deck.send_keys(b" ");
    wait_grid(&deck, deadline, "mode picker", "No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; one Right reaches No mode, the next the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C\r\r");
    wait_grid(
        &deck,
        deadline,
        "orchestrator ready",
        "ON_DEMAND_LIVE_ORCHESTRATOR_READY",
    );
    assert!(role(&deck, "worker-1").is_none());
    release(&deck, "delegate-now");
    wait_step(&deck, deadline, "delegate-now");
    wait_for(&deck, deadline, "worker visibly working", || {
        deck.snapshot_grid().lines().any(|line| {
            line.contains("· worker-1") && (line.contains("Thinking") || line.contains("Working"))
        })
    });
    let worker = role(&deck, "worker-1").expect("delegated worker instance");
    let working_pane = role(&deck, "orchestrator")
        .and_then(|record| record.pane_id_env)
        .expect("orchestrator pane");
    let (col, row) = deck.wait_for_in_grid("worker-1");
    deck.click(col, row);
    wait_grid(&deck, deadline, "interactive Claude pane", "Claude Code v");
    wait_for(&deck, deadline, "sentinel created", || {
        deck.workdir().join(SENTINEL).exists()
    });
    assert_eq!(
        inbox_view::count_containing(
            deck.attach_socket_path(),
            &working_pane,
            "have been idle for"
        ),
        0,
        "a worker at work is not idle"
    );
    assert_eq!(
        std::fs::read_to_string(deck.workdir().join(SENTINEL))
            .unwrap()
            .trim(),
        CONTENT
    );
    let orchestrator = role(&deck, "orchestrator").expect("live orchestrator");
    let pane = orchestrator.pane_id_env.as_deref().unwrap();
    // The agent may paraphrase REPORT; the sentinel identifies the completed work.
    wait_for(
        &deck,
        deadline,
        "worker report in orchestrator inbox",
        || {
            inbox_view::messages(deck.attach_socket_path(), pane)
                .iter()
                .any(|message| {
                    message.provenance.is_some()
                        && message.text.as_deref().is_some_and(|text| {
                            text.contains(SENTINEL) && text.contains("worker-1")
                        })
                })
        },
    );
    let reminded =
        || inbox_view::count_containing(deck.attach_socket_path(), pane, "have been idle for") > 0;
    release(&deck, "report-now");
    let report = wait_step(&deck, deadline, "report-now");
    assert!(
        report.contains(SENTINEL) && report.contains("worker-1"),
        "{report}"
    );
    release(&deck, "list-now");
    let output = wait_step(&deck, deadline, "list-now");
    let listed: serde_json::Value = serde_json::from_str(&output).expect("JSON instance list");
    assert_eq!(listed.as_array().unwrap().len(), 1, "{output}");
    assert_eq!(listed[0]["name"], "worker-1", "{output}");
    assert_eq!(listed[0]["state"], "idle", "{output}");
    wait_for(&deck, deadline, "worker visibly idle", || {
        deck.snapshot_grid()
            .lines()
            .any(|line| line.contains("· worker-1") && line.contains("Idle"))
    });
    wait_for(&deck, deadline, "reminder about the idle worker", reminded);
    release(&deck, "close-now");
    wait_step(&deck, deadline, "close-now");
    wait_for(&deck, deadline, "worker agent and card removed", || {
        !common::agent_records_on(deck.attach_socket_path())
            .iter()
            .any(|record| record.id == worker.id)
            && !deck.snapshot_grid().contains("· worker-1 ")
    });
    release(&deck, "final-list-now");
    let output = wait_step(&deck, deadline, "final-list-now");
    let listed: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(listed, serde_json::json!([]));
    assert!(role(&deck, "orchestrator").is_some());
}
