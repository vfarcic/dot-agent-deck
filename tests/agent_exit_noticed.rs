//! What the deck does when an agent's program ends by itself, on every
//! platform (PRD #2828).
//!
//! On Unix the pane's output ends with the program, and the deck takes that as
//! its exit. A Windows console keeps its output open after the program in it is
//! gone, so there the deck has to watch the program itself. These tests ask for
//! the same result on both: a registry starts a real program in a real pane
//! (a ConPTY on Windows), the program ends, and nobody closes the pane.

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

use std::sync::Arc;
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{
    AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions, TabMembership,
};
use dot_agent_deck::inbox_display::PaneTermination;

/// How long the deck may take to notice an exit. Generous for a loaded runner:
/// every wait ends as soon as its condition holds.
const NOTICED: Duration = Duration::from_secs(20);

/// After a moment, in which the test hands it a task, print a line and end with
/// code 3.
const PRINTS_AND_EXITS: &str = if cfg!(windows) {
    "ping -n 4 127.0.0.1 >nul& echo last-words-2828& exit 3"
} else {
    "sleep 2; echo last-words-2828; exit 3"
};

/// Print two thousand lines, then end at once.
const PRINTS_A_LOT_AND_EXITS: &str = if cfg!(windows) {
    "for /L %i in (1,1,2000) do @echo line-%i-end"
} else {
    "i=1; while [ $i -le 2000 ]; do echo line-$i-end; i=$((i+1)); done"
};

/// Runs until it is closed.
const STAYS: &str = if cfg!(windows) {
    "ping -n 120 127.0.0.1 >nul"
} else {
    "sleep 120 && true"
};

async fn holds(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + NOTICED;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn role(command: &'static str, pane: &str, index: usize, name: &str) -> SpawnOptions<'static> {
    SpawnOptions {
        command: Some(command),
        env: vec![(DOT_AGENT_DECK_PANE_ID.to_string(), pane.to_string())],
        tab_membership: Some(TabMembership::Orchestration {
            name: "exits".to_string(),
            role_index: index,
            role_name: name.to_string(),
            is_start_role: index == 0,
            orchestration_cwd: None,
            display_title: None,
            orchestration_id: Some("orchestration-2828".to_string()),
        }),
        ..SpawnOptions::default()
    }
}

/// Scenario: Start an orchestrator that keeps running and a worker that prints
/// one line and ends with code 3, with a delegated task still open on the
/// worker. Without anybody closing the worker's pane, the deck must drop it
/// from the running agents and mark it ended by itself, report its exit code
/// and its last line, and tell the orchestrator that the worker exited.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_ends_by_itself_is_noticed_and_reported() {
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let orchestrator = registry
        .spawn_agent(role(STAYS, "pane-orchestrator", 0, "orchestrator"))
        .expect("start the orchestrator");
    let worker = registry
        .spawn_agent(role(PRINTS_AND_EXITS, "pane-worker", 1, "coder"))
        .expect("start the worker");
    // What a delegate records of the task it gives the worker.
    let task = registry
        .arm_outstanding_delegation(
            "pane-worker",
            "coder",
            "pane-orchestrator",
            &orchestrator,
            None,
        )
        .expect("arm the delegation");
    registry.bind_delegation_worker_agent_id("pane-worker", task.seq, &worker);

    let running = || -> Vec<String> {
        registry
            .agent_records()
            .into_iter()
            .map(|record| record.id)
            .collect()
    };
    assert!(
        holds(|| !running().contains(&worker)).await,
        "the worker's program ended, and the deck still lists it as running"
    );
    assert_eq!(running(), std::slice::from_ref(&orchestrator));
    assert_eq!(
        registry
            .agent_record_any(&worker)
            .expect("its card stays")
            .crashed,
        Some(true),
        "an agent nobody closed ended by itself"
    );

    assert!(
        holds(|| registry
            .ended_roles()
            .iter()
            .any(|role| role.termination.is_some()))
        .await,
        "how the worker ended was never recorded: {:?}",
        registry.ended_roles()
    );
    let ended = registry.ended_roles();
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert!(
        matches!(
            ended[0].termination,
            Some(PaneTermination::PaneCommandExited { code: 3, .. })
        ),
        "{:?}",
        ended[0].termination
    );
    assert!(
        ended[0]
            .last_output
            .iter()
            .any(|line| line.contains("last-words-2828")),
        "what it printed last: {:?}",
        ended[0].last_output
    );

    let told = || -> Vec<String> {
        registry
            .inbox()
            .list("pane-orchestrator")
            .into_iter()
            .map(|message| message.subject)
            .collect()
    };
    assert!(
        holds(|| told().iter().any(|subject| subject == "worker exited")).await,
        "the orchestrator was not told that its worker exited: {:?}",
        told()
    );
    registry.shutdown_all();
}

/// Scenario: Start a program that prints two thousand lines and ends at once.
/// The pane must show the last of them although the program is gone, since
/// what it had printed was still on its way when it ended.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_program_printed_before_it_ended_still_arrives() {
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some(PRINTS_A_LOT_AND_EXITS),
            ..SpawnOptions::default()
        })
        .expect("start the program");
    assert!(
        holds(|| registry.agent_records().is_empty()).await,
        "the program ended, and the deck still lists it as running"
    );
    let screen = String::from_utf8_lossy(&registry.snapshot(&id).unwrap_or_default()).into_owned();
    assert!(
        screen.contains("line-2000-end"),
        "the last line is missing; the pane ends with {:?}",
        screen
            .chars()
            .rev()
            .take(400)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
    );
    registry.shutdown_all();
}

/// Scenario: On Windows, start a program that leaves another running on its
/// own console and then ends. The deck must notice the exit all the same: the
/// program it started decides, not what that left behind.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_program_left_on_the_console_does_not_hide_the_exit() {
    child_lifetime_bound::arm();
    let registry = Arc::new(AgentPtyRegistry::new());
    registry
        .spawn_agent(SpawnOptions {
            command: Some("start /B ping -n 120 127.0.0.1& exit 0"),
            ..SpawnOptions::default()
        })
        .expect("start the program");
    assert!(
        holds(|| registry.agent_records().is_empty()).await,
        "the program ended, and the deck still lists it as running"
    );
    registry.shutdown_all();
}
