#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Real interactive Haiku in a mixed team, with local direct-link provisioning.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_team.rs"]
#[allow(dead_code)] // The synthetic idle helper is not used for a real Claude.
mod team;

use serde_json::json;
use spec::spec;
use std::time::Duration;

const MODEL: &str = "claude-haiku-4-5-20251001";
const SENTINEL: &str = "substrate-team-haiku-2662-e4b7c9.txt";
const NONCE: &str = "SUBSTRATE_TEAM_HAIKU_E4B7C9";
const TURN: Duration = Duration::from_secs(180);

/// Scenario: Attach the TUI to a local shell orchestrator and a configured Substrate worker hosted over the direct link, using the developer's scratch OAuth login and interactive Claude Haiku. Delegate a directive to write a unique sentinel and report work-done; the worker's pane and card show Substrate, Claude visibly works and returns to Idle, and the orchestrator reads the correlated report. No cluster or API key is used.
#[spec("substrate/live/002")]
#[test]
fn live_002_mixed_team_direct_host_haiku_delegate_and_work_done() {
    assert!(
        std::env::var_os("ANTHROPIC_API_KEY").is_none(),
        "run this OAuth-only scenario with ANTHROPIC_API_KEY unset"
    );
    skip_unless!(common::check_claude_available());
    let deck = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540")
        .launch_with_fixture("minimal");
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
    common::seed_claude_worker_home(&home, &[deck.workdir().to_string_lossy().into()]).unwrap();
    // The credential importer strips the developer's hooks. Preserve the
    // hooks this agent host installed, which address its isolated sockets.
    let mut seeded: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
    seeded["hooks"] = installed["hooks"].clone();
    std::fs::write(&settings, serde_json::to_vec(&seeded).unwrap()).unwrap();
    team::type_line(&deck, &worker, "continue");
    team::wait_output(&deck, &worker, "Claude Code", team::LIMIT);
    let (col, row) = deck.wait_for_in_grid("substrate-team");
    deck.click(col, row);
    team::badge(&deck, "worker", true, "Claude Code");
    team::badge(
        &deck,
        "orchestrator",
        false,
        &format!("TEAM-READY:{orchestrator}"),
    );
    let directive = format!(
        "Use Bash to write exactly {NONCE} followed by a newline to {}/{SENTINEL}. Then run the dot-agent-deck work-done command with --task-id set to this deck message id and --task {NONCE}. Do not edit any other file. End your turn after reporting completion.",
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
        .find(|m| m.to_string().contains(SENTINEL))
        .expect("the delegate is queued");
    let task_id = task["id"].as_str().unwrap();
    assert!(
        common::wait_until(TURN, || {
            let stream = deck.stream_text();
            let turn = stream.get(boundary..).unwrap_or_default();
            common::match_needles_in_order(
                turn.as_bytes(),
                &["Thinking", "Working", "Bash", "Idle"],
            ) == 4
                && team::messages(&deck, "orchestrator")
                    .iter()
                    .any(|m| m["provenance"]["task_id"] == task_id && m.to_string().contains(NONCE))
        }),
        "real Claude must visibly work, return to Idle and report work-done:\n{}",
        deck.snapshot_grid()
    );
    common::wait_for_file_trimmed_eq(&deck.workdir().join(SENTINEL), NONCE, team::LIMIT)
        .expect("real Haiku must write the uniquely named sentinel");
    team::type_line(&deck, &orchestrator, "\"$DOT_AGENT_DECK_EXE\" inbox fetch");
    team::wait_output(&deck, &orchestrator, NONCE, team::LIMIT);
    assert_eq!(
        team::role(&deck, "worker")["id"],
        worker,
        "the interactive worker remains alive"
    );
    team::request(&deck, json!({"op":"stop-agent","id":worker}));
}
