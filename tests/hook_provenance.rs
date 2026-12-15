//! Fast-tier coverage of the **CLI half** of the hook-socket provenance gate
//! (issue #1077): that the real `dot-agent-deck` binary forwards the per-spawn
//! capability token out of its own environment onto the wire, and omits the key
//! entirely when it has none.
//!
//! This is the one seam neither the unit tests nor the daemon's hook-loop tests
//! can see. `crate::hook_provenance` decides the policy, `crate::daemon`'s
//! `hook_provenance_*` tests drive that decision over a real socket, and both
//! build the message themselves — so a CLI that never read
//! `DOT_AGENT_DECK_PANE_CAPABILITY` would leave every one of them green while every
//! real signal was refused. Here the daemon is a **stub** that captures the raw
//! line, which is what makes the assertion about the bytes the CLI emits rather
//! than about anything the daemon decides.
//!
//! The omission half is the cross-version half, and it is as load-bearing as the
//! presence half: a CLI with no token must send the payload an older daemon has
//! always received, byte for byte, or every mixed-version pair breaks on the
//! upgrade rather than on the downgrade.

#![cfg(unix)]

dot_agent_deck_test_harness::link!();

use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use dot_agent_deck::daemon_protocol::{AttachResponse, KIND_RESP};

/// An older daemon's attach socket: it answers every `Hello` with no
/// capabilities, until `stop` is set. Against it the CLI's capability probe
/// reads the daemon as one that does not start on-demand instances, which is
/// what a real older daemon tells it.
fn older_daemon_attach_stub(listener: UnixListener, stop: Arc<AtomicBool>) {
    listener.set_nonblocking(true).expect("nonblocking");
    while !stop.load(Ordering::SeqCst) {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        stream.set_nonblocking(false).expect("blocking stream");
        let mut header = [0u8; 5];
        if stream.read_exact(&mut header).is_err() {
            continue;
        }
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut payload = vec![0u8; len];
        if stream.read_exact(&mut payload).is_err() {
            continue;
        }
        let body = serde_json::to_vec(&AttachResponse::ok()).expect("serialize Hello reply");
        let mut frame = vec![KIND_RESP];
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&body);
        let _ = stream.write_all(&frame);
    }
}

/// Run the real CLI against a stub listener that captures one line, and return
/// what it captured.
///
/// The stub accepts, reads a line and closes without replying — which for
/// `work-done` is the ordinary case (the verb reads nothing back) and for
/// `delegate` is `SocketReply::NoReply`, a documented success.
///
/// The daemon it models is an older one: its hook socket closes a delegate
/// without answering it, and its attach socket answers `Hello` without the
/// on-demand capability ([`older_daemon_attach_stub`]), which is what keeps
/// that unanswered close a silent success. Without an attach answer the probe
/// would learn nothing, and an unanswered delegate after a failed probe is
/// reported as unconfirmed (review on PR #2778, r4916492676).
/// `DOT_AGENT_DECK_ATTACH_SOCKET` is pinned to the stub rather than
/// inherited, so a run inside a deck pane cannot probe the developer's real
/// daemon. A current daemon answers every delegate, so its delegate path is
/// `tests/delegate_reply_wait.rs`'s; what this file is about is the token on
/// the wire.
fn capture_one_line(args: &[&str], token: Option<&str>) -> String {
    capture_one_line_with_input(args, token, None)
}

fn capture_one_line_with_input(args: &[&str], token: Option<&str>, input: Option<&str>) -> String {
    let dir = common::harness_tempdir().expect("create temp dir for the stub hook socket");
    let socket_path = dir.path().join("hook.sock");
    let listener = UnixListener::bind(&socket_path).expect("bind stub hook socket");
    let attach_path = dir.path().join("attach.sock");
    let attach = UnixListener::bind(&attach_path).expect("bind stub attach socket");
    let stop = Arc::new(AtomicBool::new(false));
    let attach_stub = {
        let stop = stop.clone();
        std::thread::spawn(move || older_daemon_attach_stub(attach, stop))
    };

    let captured = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        // PRD #1666 part 3, round 5: `work-done` asks first, and sends its
        // report only on the connection where the daemon confirmed, so the
        // stub confirms, then captures the report too and answers it.
        if line.contains("hook_capabilities") {
            let mut stream = reader.get_ref().try_clone().expect("clone");
            let _ = stream.write_all(b"{\"task_scoped_completion\":1}\n");
            let mut report = String::new();
            let _ = reader.read_line(&mut report);
            let _ =
                stream.write_all(b"{\"disposition\":\"uncorrelated\",\"destination\":\"inbox\"}\n");
            line.push_str(&report);
        }
        line
    });

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
    cmd.args(args)
        .env("DOT_AGENT_DECK_SOCKET", &socket_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane");
    match token {
        Some(t) => {
            cmd.env("DOT_AGENT_DECK_PANE_CAPABILITY", t);
        }
        // Explicitly removed rather than merely unset: this test binary can be
        // run from inside a real deck pane, which would otherwise hand the
        // child a genuine token and make the omission case vacuous.
        None => {
            cmd.env_remove("DOT_AGENT_DECK_PANE_CAPABILITY");
        }
    }
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("run the real CLI");
    if let Some(input) = input {
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("hook input");
    } else {
        drop(child.stdin.take());
    }
    let output = child.wait_with_output().expect("wait for CLI");
    stop.store(true, Ordering::SeqCst);
    attach_stub.join().expect("attach stub thread");
    let line = captured.join().expect("stub thread");
    assert!(
        output.status.success(),
        "{args:?} exited {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    line
}

/// A token of the shape the daemon mints — 64 lowercase hex characters.
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Scenario: Run the real status CLI against a capturing socket with a pane capability in its environment. Its raw event must carry that capability as token.
#[test]
fn agent_event_forwards_the_hook_token_from_its_environment() {
    let line = capture_one_line(&["agent-event", "--type", "running"], Some(TOKEN));
    assert!(
        line.contains(&format!("\"token\":\"{TOKEN}\"")),
        "the agent-event CLI did not forward DOT_AGENT_DECK_PANE_CAPABILITY: {line}"
    );
}

/// Scenario: Run the real hook CLI with a SessionStart on stdin and a pane capability in its environment. The event written to the socket must carry that capability as token.
#[test]
fn hook_forwards_the_hook_token_from_its_environment() {
    let line = capture_one_line_with_input(
        &["hook", "--agent", "claude-code"],
        Some(TOKEN),
        Some(r#"{"hook_event_name":"SessionStart","session_id":"cli-hook-session"}"#),
    );
    assert!(
        line.contains(&format!("\"token\":\"{TOKEN}\"")),
        "the hook CLI did not forward DOT_AGENT_DECK_PANE_CAPABILITY: {line}"
    );
}

#[test]
fn work_done_forwards_the_hook_token_from_its_environment() {
    let line = capture_one_line(&["work-done", "--task", "done"], Some(TOKEN));
    assert!(
        line.contains(&format!("\"token\":\"{TOKEN}\"")),
        "the work-done CLI did not forward DOT_AGENT_DECK_PANE_CAPABILITY: {line}"
    );
}

#[test]
fn delegate_forwards_the_hook_token_from_its_environment() {
    let line = capture_one_line(
        &["delegate", "--to", "worker", "--task", "do it"],
        Some(TOKEN),
    );
    assert!(
        line.contains(&format!("\"token\":\"{TOKEN}\"")),
        "the delegate CLI did not forward DOT_AGENT_DECK_PANE_CAPABILITY: {line}"
    );
}

/// Scenario: Run signal, status and hook CLIs without a capability. Every captured payload must omit the token key entirely for older-daemon compatibility.
/// The cross-version half. A CLI with no token must not put the key on the wire
/// at all, so a daemon that predates the field receives exactly the JSON it
/// always received.
#[test]
fn a_cli_with_no_token_omits_the_key_entirely() {
    for args in [
        vec!["work-done", "--task", "done"],
        vec!["delegate", "--to", "worker", "--task", "do it"],
        vec!["agent-event", "--type", "running"],
        vec!["hook", "--agent", "claude-code"],
    ] {
        let input = (args[0] == "hook")
            .then_some(r#"{"hook_event_name":"SessionStart","session_id":"cli-hook-session"}"#);
        let line = capture_one_line_with_input(&args, None, input);
        assert!(
            !line.contains("token"),
            "{args:?} put a token key on the wire with nothing to put in it, which is not the \
             payload a pre-#1077 daemon has always received: {line}"
        );
    }
}

/// An empty or whitespace-only value in the environment is "no token", not a
/// token. Presenting one would be refused as malformed and would read in the
/// daemon's log as a forgery rather than as an environment that never carried
/// one.
#[test]
fn a_blank_hook_token_is_treated_as_absent() {
    let line = capture_one_line(&["work-done", "--task", "done"], Some("   "));
    assert!(
        !line.contains("token"),
        "a blank DOT_AGENT_DECK_PANE_CAPABILITY must be omitted, not presented: {line}"
    );
}

// ---------------------------------------------------------------------------
// Issue #1129: the acknowledgement half.
//
// `work-done` and `dispatch` used to write their line and exit 0 whatever the
// daemon then did with it, so a message the provenance gate refused was
// indistinguishable from one it acted on. The daemon now answers both verbs with
// a `SignalAck` at the gate. These tests own the CLI end of that exchange — what
// the binary does with the four lines it can get back — against a stub, which is
// the only way to drive a refusal without also building the daemon state that
// produces one.
// ---------------------------------------------------------------------------

/// Run the real CLI against a stub that reads one line and then writes `reply`
/// (nothing at all when `reply` is `None`, which is a daemon predating the ack).
/// Returns the process output.
fn cli_against_stub_reply(args: &[&str], reply: Option<&str>) -> std::process::Output {
    let dir = common::harness_tempdir().expect("create temp dir for the stub hook socket");
    let socket_path = dir.path().join("hook.sock");
    let listener = UnixListener::bind(&socket_path).expect("bind stub hook socket");
    let reply = reply.map(str::to_string);

    let stub = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        if let Some(reply) = reply {
            let mut stream = reader.into_inner();
            let _ = stream.write_all(format!("{reply}\n").as_bytes());
            let _ = stream.flush();
        }
    });

    // No attach socket listens at this path: the verbs driven here
    // (`dispatch` and `work-done`) are not `delegate`, so the capability
    // probe's verdict on an unanswered close does not apply, and pinning keeps
    // the developer's real daemon out of reach of a run inside a deck pane.
    //
    // The CLI runs in the temp dir, not the checkout (issue #929). `dispatch`
    // with no `--dir` falls back to this process's working directory when the
    // daemon cannot name the caller's, and reads `.dot-agent-deck.toml` there:
    // under the checkout that is the repository's own config, whose default
    // orchestration is on-demand, so the CLI refused the dispatch before it
    // connected and the stub's `accept` never returned.
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(args)
        .current_dir(dir.path())
        .env("DOT_AGENT_DECK_SOCKET", &socket_path)
        .env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            dir.path().join("attach.sock"),
        )
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    // A CLI that exited without connecting would leave the stub blocked in
    // `accept` and the test hung until nextest's timeout; one connection of
    // our own releases it, so the assertions report what the CLI did instead.
    // When the CLI did connect, the stub has dropped its listener and this
    // connect is refused, which is ignored.
    let _ = std::os::unix::net::UnixStream::connect(&socket_path);
    stub.join().expect("stub thread");
    output
}

/// The refusal line the daemon writes for a `work-done` or `dispatch` it would
/// not admit — the `missing_token` case, which is the one a LEGITIMATE sender
/// reaches (a `dot-agent-deck` in the pane older than the daemon).
const REFUSAL: &str = r#"{"kind":"signal_ack","accepted":false,"reason":"missing_token","error":"refused: this pane was issued a hook capability token and the message presented none."}"#;

/// The verbs under test, with the arguments that make each one send its signal.
/// `work-done` left this list with PRD #1666 part 3, round 5: it asks the
/// daemon first and answers in its own words (`work_done_*` below).
fn fire_and_forget_invocations() -> Vec<Vec<&'static str>> {
    vec![vec!["dispatch", "unit", "--task", "do it"]]
}

/// PRD #1666 part 3, round 5 (plan D1): the refusal a daemon writes for the
/// capabilities question of a pane whose token is missing.
const QUESTION_REFUSAL: &str = r#"{"code":"missing_token","message":"refused: this pane was issued a hook capability token and the message presented none."}"#;

/// The real `work-done` CLI asks a stub daemon its capability question and is
/// refused at the gate: it exits non-zero, passing on the daemon's sentence
/// and its code.
#[test]
fn work_done_reports_a_refused_question_with_its_code() {
    let out = cli_against_stub_reply(&["work-done", "--task", "done"], Some(QUESTION_REFUSAL));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("hook capability token"), "{stderr}");
    assert!(stderr.contains("missing_token"), "{stderr}");
}

/// Against a daemon that answers nothing to the capability question — one
/// older than this CLI — `work-done` sends no report, exits non-zero, and says
/// the daemon did not confirm it supports task reports (PRD #1666 part 3,
/// round 5, rewritten on purpose: it used to send and exit 0).
#[test]
fn work_done_against_a_daemon_that_does_not_answer_sends_nothing() {
    let out = cli_against_stub_reply(&["work-done", "--task", "done"], None);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("did not confirm"), "{stderr}");
}

/// The point of the whole change: a refused signal is no longer a clean exit 0.
#[test]
fn a_refused_signal_is_reported_to_the_sender() {
    for args in fire_and_forget_invocations() {
        let out = cli_against_stub_reply(&args, Some(REFUSAL));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{args:?} exited 0 on a signal the daemon refused, which is issue #1129 exactly;              stderr: {stderr}"
        );
        assert!(
            stderr.contains("hook capability token"),
            "{args:?} failed without passing on the daemon's reason: {stderr}"
        );
        assert!(
            stderr.contains("missing_token"),
            "{args:?} dropped the greppable code the daemon also put in its own warn line, so              an operator cannot match the two: {stderr}"
        );
    }
}

/// The admission is a success and says nothing — an agent running `work-done`
/// at the end of every task must not have its output decorated on the happy
/// path.
#[test]
fn an_admitted_signal_exits_zero_and_is_silent() {
    for args in fire_and_forget_invocations() {
        let out = cli_against_stub_reply(&args, Some(r#"{"kind":"signal_ack","accepted":true}"#));
        assert!(
            out.status.success(),
            "{args:?} failed on an admitted signal; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stderr.is_empty(),
            "{args:?} wrote to stderr on the happy path: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// The cross-version half, and the one that decides whether this change is safe
/// to ship: a daemon that predates the ack writes nothing back, and that must
/// stay a success. `delegate` made the same call for the same reason — the verb
/// was fire-and-forget before the daemon answered it, so a daemon that does not
/// answer must not become a phantom failure on every mixed-version pair.
#[test]
fn a_daemon_that_writes_no_ack_is_still_a_success() {
    for args in fire_and_forget_invocations() {
        let out = cli_against_stub_reply(&args, None);
        assert!(
            out.status.success(),
            "{args:?} failed against a daemon that predates the acknowledgement; stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// And the direction that would be easy to get wrong. Every field of `SignalAck`
/// is `#[serde(default)]` over an `accepted: bool`, so a line that is not an ack
/// parses into `accepted: false`. Without the affirmative-marker check that
/// would turn a daemon we do not understand — or another verb's reply arriving
/// on this connection — into a reported failure on a signal that was delivered.
#[test]
fn a_reply_that_is_not_an_ack_is_not_read_as_a_refusal() {
    for line in ["{}", r#"{"seed":null}"#, "not json at all", ""] {
        for args in fire_and_forget_invocations() {
            let out = cli_against_stub_reply(&args, Some(line));
            assert!(
                out.status.success(),
                "{args:?} treated {line:?} as a refusal; stderr: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
