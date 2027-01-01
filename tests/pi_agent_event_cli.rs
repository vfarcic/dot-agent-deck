#![cfg(unix)]

//! Fast subprocess coverage for the card detail `dot-agent-deck agent-event`
//! carries (issue #622).
//!
//! The bundled Pi extension reports through this verb, and before #622 the
//! verb could only say `running` / `waiting` / `finished`: a Pi card kept no
//! prompt, never showed the tool Pi was running and always read `Tools: 0`.
//! These run the real CLI against a listening socket, then feed what it sends
//! through `AppState::apply_event` — the seam the TUI's subscriber uses — so
//! they pin both halves: the flags reach the wire, and the wire fills the card.
//! The real-Pi end of the path is `pi/live/001` (lane 2).

// Fast-tier, does NOT link `tests/common/lib.rs`; see
// `docs/develop/e2e-temp-dirs.md`.
#[allow(clippy::duplicate_mod)] // once per file of a `fast_*` target
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixListener;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::event::{AgentEvent, AgentType, EventType};
use dot_agent_deck::state::{AppState, SessionStatus};

const PANE: &str = "pi-cli-pane";
const AGENT: &str = "pi-cli-agent";

/// Run `dot-agent-deck agent-event <args>` from a pane and return the frame it
/// put on the hook socket.
fn agent_event(args: &[&str]) -> AgentEvent {
    serde_json::from_str(agent_event_line(args, None).trim()).expect("parse emitted AgentEvent")
}

/// Run `dot-agent-deck agent-event <args>` from a pane, writing `stdin` to it
/// (none: stdin is null), and return the raw line it put on the hook socket.
fn agent_event_line(args: &[&str], stdin: Option<&[u8]>) -> String {
    agent_event_line_writing(args, stdin).0
}

/// [`agent_event_line`], also returning how the write to stdin ended (`None`
/// when there was no stdin). Both ends run concurrently, as the deck and the
/// Pi extension do: stdin is written from a thread of its own and the socket
/// is accepted while the CLI runs, so neither a full pipe nor a hook line
/// larger than the socket buffer (macOS keeps 8 KiB, PR #1617) can leave the
/// CLI and this test waiting on each other.
fn agent_event_line_writing(
    args: &[&str],
    stdin: Option<&[u8]>,
) -> (String, Option<std::io::Result<()>>) {
    let temp = test_temp::tempdir().expect("create agent-event socket directory");
    let socket = temp.path().join("hook.sock");
    let listener = UnixListener::bind(&socket).expect("bind agent-event socket");
    listener
        .set_nonblocking(true)
        .expect("make agent-event listener nonblocking");

    let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .arg("agent-event")
        .args(args)
        .env("DOT_AGENT_DECK_SOCKET", &socket)
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_AGENT_ID", AGENT)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run agent-event");
    let writing = stdin.map(|bytes| {
        let mut pipe = child.stdin.take().expect("piped stdin");
        let bytes = bytes.to_vec();
        // Dropping the handle closes stdin, as the Pi extension does.
        std::thread::spawn(move || pipe.write_all(&bytes))
    });

    let deadline = Instant::now() + Duration::from_secs(30);
    let line = loop {
        // Polled before the accept, so an accept that finds nothing after the
        // CLI exited means it never connected.
        let exited = child.try_wait().expect("poll agent-event").is_some();
        match listener.accept() {
            Ok((mut stream, _)) => {
                stream
                    .set_nonblocking(false)
                    .expect("make the accepted stream blocking");
                let mut line = String::new();
                stream
                    .read_to_string(&mut line)
                    .expect("read emitted AgentEvent");
                break Some(line);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if exited || Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("accept emitted AgentEvent: {error}"),
        }
    };
    let output = child.wait_with_output().expect("wait for agent-event");
    assert!(
        output.status.success(),
        "`agent-event {args:?}` failed: status={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let line = line.unwrap_or_else(|| panic!("`agent-event {args:?}` exited 0 but sent nothing"));
    let written = writing.map(|thread| thread.join().expect("stdin writer thread"));
    (line, written)
}

/// Scenario: Report a Pi turn the way the bundled extension does — session
/// start with its directory, the submitted prompt, a `bash` tool starting and
/// ending, then the turn settling — through the real `agent-event` CLI, and
/// apply each frame to a card. The card ends `Idle` with its directory, the
/// prompt, the `bash` call in its history and one completed tool, and showed
/// the tool as active while it ran.
#[test]
fn a_reported_pi_turn_fills_the_card_like_any_native_integration() {
    let mut state = AppState::default();
    state.register_pane(PANE.to_string());
    let session = format!("{PANE}-session");
    let mut apply = |args: &[&str]| {
        let event = agent_event(args);
        assert_eq!(event.agent_type, AgentType::Pi);
        assert_eq!(event.pane_id.as_deref(), Some(PANE));
        assert_eq!(event.agent_id.as_deref(), Some(AGENT));
        state.apply_event(event.clone());
        (event, state.sessions.get(&session).cloned().expect("card"))
    };

    let (_, card) = apply(&["--type", "finished", "--cwd", "/work/repo"]);
    assert_eq!(card.status, SessionStatus::Idle);
    assert_eq!(card.cwd.as_deref(), Some("/work/repo"));
    assert!(card.last_user_prompt.is_none(), "nothing submitted yet");
    assert_eq!(card.tool_count, 0, "nothing executed yet");

    let (event, card) = apply(&[
        "--type",
        "prompt",
        "--cwd",
        "/work/repo",
        "--prompt",
        "list the files",
    ]);
    assert_eq!(event.event_type, EventType::Thinking);
    assert_eq!(card.status, SessionStatus::Thinking);
    assert_eq!(card.last_user_prompt.as_deref(), Some("list the files"));

    let (event, card) = apply(&[
        "--type",
        "tool-start",
        "--cwd",
        "/work/repo",
        "--tool-name",
        "bash",
        "--tool-detail",
        "ls -la",
    ]);
    assert_eq!(event.event_type, EventType::ToolStart);
    assert_eq!(card.status, SessionStatus::Working);
    let active = card.active_tool.expect("active tool while bash runs");
    assert_eq!(active.name, "bash");
    assert_eq!(active.detail.as_deref(), Some("ls -la"));

    let (event, card) = apply(&["--type", "tool-end", "--tool-name", "bash"]);
    assert_eq!(event.event_type, EventType::ToolEnd);
    assert_eq!(card.tool_count, 1);
    assert!(card.active_tool.is_none());

    let (_, card) = apply(&["--type", "finished", "--cwd", "/work/repo"]);
    assert_eq!(card.status, SessionStatus::Idle);
    assert_eq!(card.cwd.as_deref(), Some("/work/repo"));
    assert_eq!(card.last_user_prompt.as_deref(), Some("list the files"));
    assert_eq!(card.tool_count, 1);
    assert!(
        card.recent_events
            .iter()
            .any(|e| e.event_type == EventType::ToolStart
                && e.tool_name.as_deref() == Some("bash")
                && e.tool_detail.as_deref() == Some("ls -la")),
        "the settled card keeps the bash call in its tool history"
    );
}

/// Scenario: Run the lifecycle-only invocation an older extension sends
/// (`--type running`, no other flag). It still succeeds and sends the same
/// bare frame as before, with no directory, prompt or tool on it.
#[test]
fn a_lifecycle_only_report_is_unchanged() {
    let event = agent_event(&["--type", "running"]);
    assert_eq!(event.event_type, EventType::Thinking);
    assert_eq!(event.session_id, format!("{PANE}-session"));
    assert!(event.cwd.is_none());
    assert!(event.user_prompt.is_none());
    assert!(event.tool_name.is_none());
    assert!(event.tool_detail.is_none());
}

/// Scenario: Report a prompt and a tool call whose text starts with a dash
/// (`--help me`, `-rf build`), in both the `--flag=value` form the extension
/// sends and the separate-argument form. Each is delivered as text rather than
/// refused as an unknown flag.
#[test]
fn a_detail_starting_with_a_dash_is_text_not_a_flag() {
    let event = agent_event(&["--type", "prompt", "--prompt=--help me"]);
    assert_eq!(event.user_prompt.as_deref(), Some("--help me"));
    let event = agent_event(&["--type", "prompt", "--prompt", "- item one"]);
    assert_eq!(event.user_prompt.as_deref(), Some("- item one"));
    let event = agent_event(&[
        "--type",
        "tool-start",
        "--tool-name",
        "bash",
        "--tool-detail",
        "-rf build",
        "--cwd",
        "-odd-dir",
    ]);
    assert_eq!(event.tool_detail.as_deref(), Some("-rf build"));
    assert_eq!(event.cwd.as_deref(), Some("-odd-dir"));
}

/// Scenario: Run `agent-event --type tool_start` (a misspelling). The CLI
/// exits non-zero and its error lists every type it accepts.
#[test]
fn an_unknown_type_is_refused_with_the_full_vocabulary() {
    let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["agent-event", "--type", "tool_start"])
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_SOCKET", "/nonexistent/hook.sock")
        .output()
        .expect("run agent-event");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("running, waiting, finished, prompt, tool-start, tool-end"),
        "stderr: {stderr}"
    );
}

/// Scenario: Report a settled Pi turn the way extensions installed before PRD
/// #2875 do: `--type finished --turn-reply-stdin` (and `--turn-reply-failed`)
/// with a reply written to stdin. The CLI accepts both flags, reads and
/// discards all of stdin, even far more than a pipe holds, and sends the same
/// `Idle` event it sends without them, carrying no reply; neither flag is
/// listed in `agent-event --help`; and `--turn-reply=<text>` stays refused as
/// an unknown flag, so no reply can be put on argv.
#[test]
fn the_retired_turn_reply_flags_are_accepted_hidden_and_ignored() {
    let reply = "All 42 tests pass.\n\n--not-a-flag é";
    for args in [
        &["--type", "finished", "--cwd=/w", "--turn-reply-stdin"][..],
        &[
            "--type",
            "finished",
            "--cwd=/w",
            "--turn-reply-stdin",
            "--turn-reply-failed",
        ][..],
    ] {
        let line = agent_event_line(args, Some(reply.as_bytes()));
        let wire: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert!(
            wire.get("turn_reply").is_none() && !line.contains("All 42 tests pass"),
            "`agent-event {args:?}` must send no reply: {line}"
        );
        let event: AgentEvent = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(event.event_type, EventType::Idle, "{args:?}");
        assert_eq!(event.cwd.as_deref(), Some("/w"), "{args:?}");
    }

    // A writer sending far more than a pipe holds (64 KiB on Linux) still
    // finishes its write: the CLI drains stdin rather than leave the Pi
    // extension's write failing.
    let long = "x".repeat(256 * 1024);
    let (line, written) = agent_event_line_writing(
        &["--type", "finished", "--turn-reply-stdin"],
        Some(long.as_bytes()),
    );
    assert!(!line.contains("xxxx"), "the drained stdin is not sent");
    written
        .expect("stdin was written")
        .expect("the whole write is consumed, never refused");

    let help = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["agent-event", "--help"])
        .output()
        .expect("run agent-event --help");
    assert!(help.status.success());
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help.contains("turn-reply"),
        "the retired flags must not be listed in `agent-event --help`:\n{help}"
    );

    let output = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["agent-event", "--type", "finished", "--turn-reply=secret"])
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_SOCKET", "/nonexistent/hook.sock")
        .output()
        .expect("run agent-event");
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with("error: unexpected argument '--turn-reply"),
        "stderr: {stderr}"
    );
}

/// Scenario: Run `await-answer --agent pi` the way a Pi extension installed by
/// an older deck does, against a daemon stand-in that takes the question,
/// says it holds it, then sends an answer and closes. The command reports the
/// question for its pane, holds its connection until the daemon closes it,
/// prints no answer, and exits 0; the command stays hidden from `--help`.
#[test]
fn await_answer_reports_the_question_and_never_prints_an_answer() {
    use std::io::BufRead as _;

    let temp = test_temp::tempdir().expect("create await-answer socket directory");
    let socket = temp.path().join("hook.sock");
    let listener = UnixListener::bind(&socket).expect("bind await-answer socket");
    let dialog = serde_json::json!({
        "id": "await-answer-pi-7c1e",
        "kind": "select",
        "title": "await_answer_cli_3b9d colour",
        "options": ["Red", "Green", "Blue"],
    });
    let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["await-answer", "--agent", "pi", "--question"])
        .arg(dialog.to_string())
        .env("DOT_AGENT_DECK_SOCKET", &socket)
        .env("DOT_AGENT_DECK_PANE_ID", PANE)
        .env("DOT_AGENT_DECK_AGENT_ID", AGENT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run await-answer");

    let (stream, _) = listener.accept().expect("await-answer connects");
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut reader = std::io::BufReader::new(stream);
    let mut sent = String::new();
    reader.read_line(&mut sent).expect("await-answer reports");
    assert!(
        sent.contains("await_answer_cli_3b9d colour") && sent.contains(PANE),
        "await-answer must report the question for its pane: {sent}"
    );
    // A daemon from before PRD #2875 says it holds the question and later
    // answers it; the command must not hand that answer to the extension.
    let held = serde_json::json!({"question_id": "await-answer-pi-7c1e", "outcome": "held"});
    let answered = serde_json::json!({
        "question_id": "await-answer-pi-7c1e",
        "outcome": "answered",
        "answers": [{"question_index": 0, "option_indices": [3],
            "labels": ["Blue"], "roles": ["choice"]}],
    });
    writeln!(reader.get_mut(), "{held}").unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        child.try_wait().unwrap().is_none(),
        "await-answer must hold its connection while the question is up"
    );
    writeln!(reader.get_mut(), "{answered}").unwrap();
    drop(reader);

    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "await-answer did not exit when the daemon closed the connection"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().expect("await-answer output");
    assert!(output.status.success(), "await-answer exits 0: {output:?}");
    assert!(
        output.stdout.is_empty(),
        "await-answer must print no answer, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let help = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .arg("--help")
        .output()
        .expect("run --help");
    assert!(
        !String::from_utf8_lossy(&help.stdout).contains("await-answer"),
        "await-answer stays hidden from --help"
    );
}
