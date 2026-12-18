#![cfg(all(feature = "e2e", target_os = "linux"))]

//! Replace the daemon process itself, rather than merely cutting its link.
dot_agent_deck_test_harness::link!();

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use dot_agent_deck::daemon_client::DaemonClient;
use repository::*;
use serde_json::json;
use spec::spec;

/// Emit timing evidence even if an existing restart assertion panics.
struct ReplacementTiming {
    started: std::time::Instant,
    socket_ready: Option<std::time::Duration>,
    attached: Option<std::time::Duration>,
    notice: Option<std::time::Duration>,
}

impl ReplacementTiming {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            socket_ready: None,
            attached: None,
            notice: None,
        }
    }
}

impl Drop for ReplacementTiming {
    fn drop(&mut self) {
        eprintln!(
            "RESTART_TIMING socket_ready_ms={:?} attach_response_ms={:?} restart_notice_ms={:?} observed_ms={}",
            self.socket_ready.map(|time| time.as_millis()),
            self.attached.map(|time| time.as_millis()),
            self.notice.map(|time| time.as_millis()),
            self.started.elapsed().as_millis(),
        );
    }
}

// A synthetic interactive agent: SIGWINCH redraws the authoritative received
// lines. The command runs concurrently with typing, and its visible outcome
// must survive replacement. This does not claim to emulate an LLM.
const AGENT: &str = r#"stty -echo
printf '%s\n' "$$" >> "$HOME/restart-launches"
receipts="$HOME/restart-receipts"
result="$HOME/restart-command-result"
redraw() {
    printf '\033[2J\033[HREDRAW\n'
    test ! -f "$receipts" || cat "$receipts"
    test ! -f "$result" || cat "$result"
}
trap redraw WINCH
printf 'RESTART-READY\n'
while :; do
    IFS= read -r line || continue
    case "$line" in
        command)
            (
                printf 'COMMAND-STARTED\n'
                "$DOT_AGENT_DECK_EXE" inbox fetch > "$HOME/restart-command-output" 2>&1
                code=$?
                printf 'COMMAND-EXIT:%s\n' "$code" > "$result"
                cat "$HOME/restart-command-output" "$result"
            ) & ;;
        report-command)
            printf 'COMMAND-REPORT-BEGIN\n'
            cat "$HOME/restart-command-output" "$result"
            printf 'COMMAND-REPORT-END\n' ;;
        redraw) redraw ;;
        *) printf 'APPLIED:%s\n' "$line" >> "$receipts"; printf 'APPLIED:%s\n' "$line" ;;
    esac
done
"#;

async fn until(
    pane: &mut dot_agent_deck::daemon_client::AttachConnection,
    seen: &mut String,
    marker: &str,
) {
    tokio::time::timeout(LIMIT, async {
        while !seen.contains(marker) {
            match pane.next_output().await.unwrap() {
                Some(bytes) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                None => panic!("the pane ended before {marker:?}:\n{seen}"),
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("the pane hung waiting for {marker:?}:\n{seen}"));
}

fn replacement(signal: i32, hold_input_done: bool) {
    let mut deck = DeckProcess::new();
    deck.fixture_repository();
    std::fs::write(deck.root.join("agent.sh"), AGENT).unwrap();
    deck.with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1");
    deck.spawn(false);
    deck.wait_ready();
    let id = started(&deck.socket, "pi", "restart-agent", URL);
    let rt = runtime();
    let client = DaemonClient::new(deck.socket.clone());
    let mut old = rt.block_on(client.attach(&id)).unwrap();
    let mut seen = String::new();
    rt.block_on(until(&mut old, &mut seen, "RESTART-READY"));
    let pointer = deck.root.join("state/sd/restart-agent.current");
    let host = std::path::PathBuf::from(std::fs::read_to_string(pointer).unwrap().trim());
    let receipts = host.join("home/restart-receipts");
    rt.block_on(old.write_input(b"before-restart\ncommand\n"))
        .unwrap();
    // This proves only that the shell launched the command, not that its
    // receipts negotiation finished or the fetch was sent. Both truthful
    // interruption outcomes are checked in the command's own report below.
    rt.block_on(until(&mut old, &mut seen, "COMMAND-STARTED"));
    let hold = host.join(dot_agent_deck::agent_host::E2E_HOLD_INPUT_DONE_FILE);
    if hold_input_done {
        std::fs::write(&hold, "hold").unwrap();
    }
    // Send once while the old process is being replaced. A write failure is
    // permitted; replaying it automatically would risk duplicate input.
    let _ = rt.block_on(old.write_input(b"crossing-restart\n"));
    if hold_input_done {
        assert!(
            common::wait_until(LIMIT, || std::fs::read_to_string(&receipts)
                .is_ok_and(|text| text.contains("APPLIED:crossing-restart"))),
            "the host must apply the held-completion input before replacement"
        );
    }
    let mut timing = ReplacementTiming::new();
    deck.replace(signal, false);
    timing.socket_ready = Some(timing.started.elapsed());
    if hold_input_done {
        std::fs::remove_file(hold).unwrap();
    }
    drop(old);
    let agents = request(&deck.socket, json!({"op":"list-agents"}));
    assert!(
        agents["agent_records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == id),
        "the same agent and pane must survive daemon replacement ({signal}): {agents}"
    );
    let mut resumed = rt
        .block_on(client.attach(&id))
        .expect("reattach to the same agent");
    timing.attached = Some(timing.started.elapsed());
    let mut after = String::new();
    // PRD #2662 M9a: the clients show the restart from the agent's listing,
    // not from its output.
    let restarted = reported_restart(&deck.socket, &id)
        .expect("the deck reports the agent taken back after the restart");
    timing.notice = Some(timing.started.elapsed());
    let lines = dot_agent_deck::agent_pty::PlacementView {
        restarted: Some(restarted),
        ..Default::default()
    }
    .restart_lines();
    let notice = lines.join(" ").to_lowercase();
    assert!(
        notice.contains("earlier output") && notice.contains("check") && notice.contains("input"),
        "the notice must explain lost output and uncertain input, and ask the person to check:\n{lines:?}"
    );
    // The host may replay its unacknowledged tail. The notice describes the
    // daemon's lost history; a repeated old sentinel alone cannot distinguish
    // that tail from restored terminal history.
    rt.block_on(resumed.write_input(b"after-restart\nredraw\n"))
        .unwrap();
    rt.block_on(until(&mut resumed, &mut after, "COMMAND-EXIT:"));
    rt.block_on(until(&mut resumed, &mut after, "APPLIED:after-restart"));
    let applied = std::fs::read_to_string(&receipts).expect("the surviving agent's receipt ledger");
    assert_eq!(
        std::fs::read_to_string(host.join("home/restart-launches"))
            .unwrap()
            .lines()
            .count(),
        1,
        "adoption must keep the original process rather than execute Start again"
    );
    for (line, required) in [
        ("before-restart", true),
        ("crossing-restart", false),
        ("after-restart", true),
    ] {
        let count = applied
            .lines()
            .filter(|s| s.trim_end() == format!("APPLIED:{line}"))
            .count();
        assert!(
            count <= 1 && (!required || count == 1),
            "the agent must receive each typed line at most once ({line}, {count}):\n{applied}"
        );
    }
    assert!(
        after.contains("COMMAND-EXIT:"),
        "the command must succeed or fail, not hang:\n{after}"
    );
    // Ask the surviving shell to redraw the command's captured output after
    // it has ended. The restart notice has its own uncertainty wording and
    // is not evidence of what this particular command told the person.
    rt.block_on(resumed.write_input(b"report-command\n"))
        .unwrap();
    let mut report = String::new();
    rt.block_on(until(&mut resumed, &mut report, "COMMAND-REPORT-END"));
    let report = report.replace("\r\n", "\n");
    let command = report
        .split_once("COMMAND-REPORT-BEGIN\n")
        .expect("the shell starts its command report")
        .1
        .split_once("COMMAND-REPORT-END")
        .unwrap()
        .0;
    let (reply, code) = command
        .rsplit_once("COMMAND-EXIT:")
        .expect("the command report includes its exit status");
    let outcome = match code.trim() {
        "0" => "success",
        "1" => match reply.trim() {
            // Exact visible messages keep the known-not-sent case free of
            // any contradictory claim that delivery may have happened.
            "Could not fetch messages: the connection to the deck daemon was lost before it answered (the deck may have restarted), so no message was taken. Check that it is running with `dot-agent-deck daemon status`, then run the command again." => {
                "known-not-sent"
            }
            "Could not fetch messages: the connection to the deck daemon was lost after this fetch was sent (the deck may have restarted). The deck may already have set messages aside for it, and offers any it did again later, marked as a possible repeat: check whether you already acted on such a message before acting on it again, then run the command again." => {
                "uncertain"
            }
            other => panic!(
                "an interrupted command must report exactly known-not-sent or uncertain delivery, not {other:?}:\n{report}"
            ),
        },
        other => panic!("unexpected command exit {other:?}:\n{report}"),
    };
    eprintln!("COMMAND_OUTCOME {outcome}");
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// Scenario: Type into an agent and launch a deck command, replace only the test's daemon with SIGTERM, and reattach to the same surviving process. Its receipt ledger counts accepted input at most once, and its terminal redraws the command's actual result: success, no message taken if the fetch was not sent, or explicit uncertainty with check-and-retry guidance if it was sent.
#[spec("substrate/restart/003")]
#[test]
fn restart_003_sigterm_keeps_the_agent_and_redraws_accepted_input_once() {
    replacement(libc::SIGTERM, false);
}

/// Scenario: Type into an agent and launch a deck command, kill only the test's daemon with SIGKILL, and restart it on the same volume. The same agent redraws accepted input without duplicate execution and reports exactly success, known-not-sent, or uncertain delivery for the interrupted command, alongside the restart notice.
#[spec("substrate/restart/004")]
#[test]
fn restart_004_sigkill_keeps_the_agent_and_redraws_accepted_input_once() {
    replacement(libc::SIGKILL, false);
}

/// Scenario: Exchange earlier traffic, hold the host's InputDone acknowledgement, and type another line before killing the test daemon. Release the acknowledgement and type again: the same agent must accept the new line without duplicate execution and redraw a truthful success, known-not-sent, or uncertain result for its command.
#[spec("substrate/restart/005")]
#[test]
fn restart_005_nonzero_input_with_held_completion_accepts_new_typing() {
    replacement(libc::SIGKILL, true);
}
