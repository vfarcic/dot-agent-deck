#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Real interactive Haiku in a cluster deck's team, its agents on direct agent hosts.

dot_agent_deck_test_harness::link!();

#[path = "support/directory_repository.rs"]
mod directory;
#[path = "support/substrate_team.rs"]
mod team;

use serde_json::json;
use spec::spec;
use std::time::Duration;

const MODEL: &str = "claude-haiku-4-5-20251001";
const SENTINEL: &str = "substrate-team-haiku-2662-e4b7c9.txt";
const NONCE: &str = "SUBSTRATE_TEAM_HAIKU_E4B7C9";
const TURN: Duration = Duration::from_secs(180);

/// Scenario: Attach the TUI to a cluster deck's team, a shell orchestrator and a worker hosted over the direct link, using the developer's scratch OAuth login and interactive Claude Haiku. Delegate a directive to write a unique sentinel, read its content during the turn, and receive work-done with a descriptive summary rather than the file's nonce; the worker's pane and card show Substrate, Claude visibly works and returns to Idle, and the orchestrator reads the correlated report. No cluster or API key is used.
#[spec("substrate/live/002")]
#[test]
fn live_002_team_direct_host_haiku_delegate_and_work_done() {
    haiku_delegate(false);
}

/// Scenario: Run interactive Claude Haiku on the direct host with the stand-in suspend, let it finish a short turn and leave its pane undrawn until its card says asleep and its host remains suspended for several seconds. The orchestrator delegates a directive that wakes Haiku to write a unique sentinel, whose content is read during the turn, and report correlated work-done with a descriptive summary rather than the file's nonce. Focus the worker to see Working followed by Idle, and read the report in the orchestrator's terminal.
// Linux only, as `tests/e2e_substrate_sleep.rs` is: the stand-in host
// reads its process table from `/proc`.
#[cfg(target_os = "linux")]
#[spec("substrate/live/003")]
#[test]
fn live_003_sleeping_haiku_wakes_for_a_delegate_and_reports_work_done() {
    haiku_delegate(true);
}

fn haiku_delegate(sleepy: bool) {
    assert!(
        std::env::var_os("ANTHROPIC_API_KEY").is_none(),
        "run this OAuth-only scenario with ANTHROPIC_API_KEY unset"
    );
    skip_unless!(common::check_claude_available());
    let mut builder = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("PATH", directory::path(None))
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540");
    if sleepy {
        builder = builder
            .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1")
            .with_env("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "2500")
            .with_env("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200");
    }
    let deck = builder.launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    // Pause before exec so the fixture can seed the newly provisioned host's
    // private HOME before Claude reads it. There is no model process yet.
    let command = format!("exec sh -c {}", shlex::try_quote(&format!(
        "stty -echo; printf 'TEAM-SEED-GATE\\n'; read -r gate; exec claude --model {MODEL} --allowedTools Bash Read Write"
    )).unwrap());
    team::configure(&deck, &command, false);
    let orchestrator = team::start(&deck, "orchestrator", &team::shell_command());
    team::wait_output(&deck, &orchestrator, "TEAM-READY:", team::LIMIT);
    let worker = team::start(&deck, "worker", &command);
    team::wait_output(&deck, &worker, "TEAM-SEED-GATE", team::LIMIT);
    let pointer = deck.workdir().join("state/sd/worker.current");
    let host = std::path::PathBuf::from(std::fs::read_to_string(pointer).unwrap());
    let home = host.join("home");
    let settings = home.join(".claude/settings.json");
    let installed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    // Claude Code runs in the worker's own clone.
    let clone = std::fs::read_dir(host.join("work"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .expect("the worker's clone");
    common::seed_claude_worker_home(&home, &[clone.to_string_lossy().into()]).unwrap();
    // The credential importer strips the developer's hooks. Preserve the
    // hooks this agent host installed, which address its isolated sockets.
    let mut seeded: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    seeded["hooks"] = installed["hooks"].clone();
    std::fs::write(&settings, serde_json::to_vec(&seeded).unwrap()).unwrap();
    // `continue` is the line the gate reads, not a shell command, so the
    // attach is held until Claude Code has started instead of until a mark.
    team::type_input_until(&deck, &worker, "continue", "Claude Code", team::LIMIT);
    team::wait_output(&deck, &worker, "Claude Code", team::LIMIT);
    let (col, row) = deck.wait_for_in_grid("substrate-team");
    deck.click(col, row);
    team::badge(&deck, "worker", "Claude Code");
    if sleepy {
        // A genuine first turn establishes Idle through Claude's own hook.
        // The visible status order distinguishes the answer from its prompt.
        let boundary = deck.stream_text().len();
        deck.send_keys(b"\x04");
        deck.wait_for_string("[Command Mode");
        deck.send_keys(b"Reply exactly SLEEP-003-READY and end your turn.\r");
        assert!(
            common::wait_until(TURN, || {
                let stream = deck.stream_text();
                common::match_needles_in_order(
                    stream.get(boundary..).unwrap_or_default().as_bytes(),
                    &["Thinking", "Idle"],
                ) == 2
            }),
            "Haiku's first turn must finish visibly:\n{}",
            deck.snapshot_grid()
        );
        deck.send_keys(b"\x04");
        deck.wait_for_string("[Back to Pane");
    }
    team::badge(&deck, "orchestrator", &format!("TEAM-READY:{orchestrator}"));
    if sleepy {
        let sleep_state =
            || std::fs::read_to_string(host.join("e2e-sleep-state")).unwrap_or_default();
        assert!(
            deck.wait_for_grid_predicate_within(team::LIMIT, |grid| {
                grid.contains("Substrate · asleep") && sleep_state().trim() == "suspended"
            }),
            "unviewed idle Haiku must sleep:\n{}\nrecord: {}\nhost log: {}",
            deck.snapshot_grid(),
            team::role(&deck, "worker"),
            std::fs::read_to_string(host.join("host.log")).unwrap_or_default()
        );
        assert!(
            !common::wait_until(Duration::from_secs(4), || sleep_state().trim()
                != "suspended"),
            "Haiku must stay asleep until delegated work arrives"
        );
    }
    let (sentinel, nonce) = if sleepy {
        (
            "substrate-sleep-haiku-2662-cf718d.txt",
            "SUBSTRATE_SLEEP_HAIKU_CF718D",
        )
    } else {
        (SENTINEL, NONCE)
    };
    let directive = format!(
        "Use Bash to write exactly {nonce} followed by a newline to {}/{sentinel}. Then run the dot-agent-deck work-done command with --task-id set to this deck message id and --task 'Completed the sentinel task'. The report summary must not contain the file's nonce. Do not edit any other file. End your turn after reporting completion.",
        deck.workdir().display()
    );
    let boundary = deck.stream_text().len();
    team::type_line(
        &deck,
        &orchestrator,
        &format!(
            "\"$DOT_AGENT_DECK_EXE\" delegate --to worker --task {}; printf 'HAIKU-DELEGATED\\n'",
            shlex::try_quote(&directive).unwrap()
        ),
    );
    team::wait_output(&deck, &orchestrator, "HAIKU-DELEGATED", team::LIMIT);
    let task = team::messages(&deck, "worker")
        .into_iter()
        .find(|m| m.to_string().contains(sentinel))
        .expect("the delegate is queued");
    let task_id = task["id"].as_str().unwrap();
    if sleepy {
        assert!(
            common::wait_until(team::LIMIT, || {
                std::fs::read_to_string(host.join("e2e-sleep-state"))
                    .unwrap_or_default()
                    .trim()
                    == "running"
                    && team::role(&deck, "worker")["placement"]["link"] == "connected"
            }),
            "the delegate must wake Haiku before focusing its pane: {}",
            team::role(&deck, "worker")
        );
        team::badge(&deck, "worker", "Claude Code");
    }
    // Observe the task's result before waiting for Idle: Haiku can clean up
    // the sentinel alongside its report after work-done, before the turn ends.
    // The stream boundary above still captures the full visible status order.
    common::wait_for_file_trimmed_eq(&deck.workdir().join(sentinel), nonce, TURN)
        .expect("real Haiku must write the uniquely named sentinel");
    assert!(
        common::wait_until(TURN, || {
            let stream = deck.stream_text();
            let turn = stream.get(boundary..).unwrap_or_default();
            common::match_needles_in_order(
                turn.as_bytes(),
                &["Thinking", "Working", "Bash", "Idle"],
            ) == 4
                && deck
                    .snapshot_grid()
                    .lines()
                    .any(|line| line.contains("· worker") && line.contains("Idle"))
                && team::messages(&deck, "orchestrator")
                    .iter()
                    // A valid human-readable report can paraphrase the task.
                    // Its provenance correlates it; the file above pins the nonce.
                    .any(|m| m["provenance"]["task_id"] == task_id)
        }),
        "real Claude must visibly work, return to Idle and report work-done:\n{}",
        deck.snapshot_grid()
    );
    // Review R5-10: exactly one report for the task, and nothing of it left
    // waiting for the worker (a batch delivered twice across the sleep would
    // show as a second report or a copy still queued).
    let reports = || {
        team::messages(&deck, "orchestrator")
            .into_iter()
            .filter(|m| m["provenance"]["task_id"] == task_id)
            .count()
    };
    assert!(
        !common::wait_until(Duration::from_secs(5), || reports() > 1),
        "exactly one work-done for the task: {:?}",
        team::messages(&deck, "orchestrator")
    );
    assert_eq!(reports(), 1, "the report for the task arrived once");
    assert!(
        common::wait_until(team::LIMIT, || {
            let inbox = &team::role(&deck, "worker")["inbox"];
            inbox["queued"] == 0 && inbox["fetched"] == 0 && inbox["claimed"] == 0
        }),
        "the worker's queue is empty once the task is done: {}",
        team::role(&deck, "worker")
    );
    let report_id = team::messages(&deck, "orchestrator")
        .into_iter()
        .find(|m| m["provenance"]["task_id"] == task_id)
        .expect("the correlated report is available")["id"]
        .as_str()
        .expect("the report has a message id")
        .to_owned();
    // The shell has no inbox waiter or agent header for a doorbell;
    // fetch explicitly, then show this report in its rendered terminal.
    team::type_line(&deck, &orchestrator, "\"$DOT_AGENT_DECK_EXE\" inbox fetch");
    team::wait_output(&deck, &orchestrator, &report_id, team::LIMIT);
    team::badge(&deck, "orchestrator", &report_id);
    assert_eq!(
        team::role(&deck, "worker")["id"],
        worker,
        "the interactive worker remains alive"
    );
    team::request(&deck, json!({"op":"stop-agent","id":worker}));
}
