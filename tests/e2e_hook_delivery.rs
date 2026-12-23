#![cfg(feature = "e2e")]

//! L2 end-to-end hook-delivery tests. Each function spawns the real
//! `dot-agent-deck` binary inside an isolated PTY, writes a hook
//! payload to the per-test hook socket, and asserts on the rendered
//! grid through a `vt100` parser. PRD #77 Decision 2 + Decision 6.
//!
//! Decision 6: this file is gated behind the `e2e` feature so CI
//! (which runs only `cargo test-fast`) never compiles it.

dot_agent_deck_test_harness::link!();

use common::{TuiDeck, write_hook_line};
use spec::spec;

/// Scenario: Deliver stamped hooks to the real daemon and watch the card move
/// from its initial session to Working and Idle. Neither the daemon's own build
/// nor a different build of the same release may raise a hook-binary notice.
#[spec("hooks/delivery/009")]
#[cfg(unix)]
#[test]
fn delivery_009_stamped_hooks_apply_without_notices_for_the_same_release() {
    use dot_agent_deck::daemon_protocol::{AttachRequest, PROTOCOL_VERSION};
    let deck = TuiDeck::builder()
        .with_pty_size(180, 28)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let hello = || {
        common::attach_request_on(
            deck.attach_socket_path(),
            &AttachRequest::Hello {
                client_version: PROTOCOL_VERSION,
                client_build_version: None,
                follow_on: false,
            },
        )
        .expect("Hello response")
    };
    let own_build = hello().build_version.expect("daemon build");
    let release = own_build.split("-g").next().unwrap();
    let events = deck.subscribe_events();
    for (kind, build, rendered) in [
        ("session_start", own_build.clone(), "stamp1637"),
        ("tool_start", own_build.clone(), "Working"),
        ("idle", format!("{release}-gdeadbeef01234567"), "Idle"),
    ] {
        // A different sender spelling is deliberate: a same-file sender is
        // suppressed independently of its build, which would make the equal
        // release/different-build assertion vacuous.
        let sender = if kind == "idle" {
            deck.workdir().join("opt/another/dot-agent-deck")
        } else {
            std::path::PathBuf::from(env!("CARGO_BIN_EXE_dot-agent-deck"))
        };
        let event = serde_json::json!({
            "session_id": "stamp1637", "pane_id": "stamp-pane-1637",
            "agent_type": "claude_code", "event_type": kind,
            "timestamp": "2026-10-10T12:00:00Z", "tool_name": "Bash",
            "deck_build": build, "deck_exe": sender
        });
        write_hook_line(deck.hook_socket_path(), &event.to_string()).unwrap();
        events.wait_for(
            |e| e.session_id == "stamp1637" && serde_json::to_value(&e.event_type).unwrap() == kind,
            std::time::Duration::from_secs(10),
        );
        deck.wait_for_string(rendered);
        let notices = hello().hook_binary_notices.expect("notices on Hello");
        assert!(
            notices.is_empty(),
            "same-release stamp raised a notice: {notices:?}"
        );
        assert!(!deck.snapshot_grid().contains("hooks run"));
    }
}

/// Scenario: Launch the deck against the `minimal` fixture, wait
/// for the empty dashboard to render, then write a synthetic
/// Claude Code `SessionStart` hook payload (with `pane_id =
/// pane-m2-001`, `session_id = m2demo`, `agent_type = claude_code`)
/// directly to the per-test hook socket. The deck's daemon auto-
/// registers the unknown pane on its first `SessionStart` event,
/// so a card titled `m2demo` should appear on the dashboard within
/// the test budget. No real LLM tokens are spent — the harness
/// injects the event in-process.
#[spec("hooks/delivery/001")]
#[test]
fn delivery_001_session_start_creates_card() {
    // PRD #77 catalog: hooks/delivery/001 — A Claude Code SessionStart
    // hook arriving at the daemon's hook socket creates a session entry
    // on the dashboard. The harness redirects `DOT_AGENT_DECK_SOCKET`
    // to a per-test path so the deck-spawned daemon binds there;
    // `write_hook_line` then injects the JSON payload that the daemon
    // already accepts on the hook socket (see `run_hook_loop` in
    // `src/daemon.rs`).
    let deck = TuiDeck::launch_with_fixture("minimal");

    // Wait for the deck to finish painting its initial dashboard so the
    // attach-side `subscribe_events` connection is live before we inject
    // — otherwise a fast write can land before the TUI subscribes. The
    // empty-state line is sufficient evidence the dashboard rendered;
    // wait_until_quiescent would race the TUI's periodic redraw tick.
    deck.wait_for_string("No active agents");

    // The hook event uses a session_id short enough to render in full
    // (the dashboard truncates to 11 chars), and a fresh pane_id that
    // the deck has not seen — `apply_event`'s SessionStart auto-register
    // branch will adopt it and a card will appear.
    let event = serde_json::json!({
        "session_id": "m2demo",
        "agent_type": "claude_code",
        "event_type": "session_start",
        "timestamp": "2026-05-26T12:00:00Z",
        "pane_id": "pane-m2-001",
    });

    write_hook_line(deck.hook_socket_path(), &event.to_string())
        .expect("write SessionStart hook to per-test socket");

    // Asserting via `wait_for_string` against the rendered grid — the
    // catalog explicitly says "loose substring match on the session_id
    // or display_name".
    deck.wait_for_string("m2demo");
}

/// Pipe one Claude Code hook payload through the REAL `dot-agent-deck hook
/// --agent claude-code` CLI at the deck's per-test hook socket, the way
/// Claude Code's installed hook command delivers it.
fn claude_hook_via_cli(deck: &TuiDeck, pane_id: &str, payload: &serde_json::Value) {
    use std::io::Write as _;
    use std::process::{Command, Stdio};

    let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["hook", "--agent", "claude-code"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", deck.home_dir())
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env("DOT_AGENT_DECK_PANE_ID", pane_id)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn `dot-agent-deck hook --agent claude-code`");
    child
        .stdin
        .take()
        .expect("hook stdin")
        .write_all(payload.to_string().as_bytes())
        .expect("write hook payload");
    // PRD #1631: a `PermissionRequest` is HELD — the hook waits on the deck
    // for an answer until the question is answered or cleared, as it does
    // under Claude Code, which runs it beside its own dialog. Waiting for it
    // here would deadlock the scenario's next step, which is what clears it;
    // reap it on a thread instead.
    if payload["hook_event_name"] == "PermissionRequest" {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        return;
    }
    let output = child.wait_with_output().expect("wait for hook CLI");
    assert!(
        output.status.success(),
        "hook CLI refused {payload}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Scenario: Launch the deck, then replay issue #1354's hook sequence for one
/// Claude session through the real `hook --agent claude-code` CLI: the main
/// turn's `Bash` starts (the card reads Working) and ends, the turn stops (the
/// card reads Idle), then a background agent under the same session starts a
/// `Bash` call that never ends and `SubagentStop` follows. The card must still
/// read Idle, and keep reading it, rather than flipping back to Working. Then
/// another background subagent raises a permission request (the card reads
/// Needs Input) and fails with a `StopFailure`: the card must go back to Idle
/// (issue #1364).
#[spec("hooks/delivery/008")]
#[test]
fn delivery_008_background_subagent_tool_call_does_not_flip_idle_card_to_working() {
    const PANE: &str = "pane-sub-1354";
    const SESSION: &str = "sub1354";
    const SUBAGENT_ID: &str = "a7c1e0b2d9f34e18";
    let payload = |event: &str, extra: serde_json::Value| {
        let mut value = serde_json::json!({
            "session_id": SESSION,
            "transcript_path": format!("/home/user/.claude/projects/wt/{SESSION}.jsonl"),
            "cwd": "/home/user/code/wt",
            "permission_mode": "default",
            "hook_event_name": event,
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
    };
    let bash = |id: &str, command: &str| {
        serde_json::json!({
            "tool_name": "Bash",
            "tool_use_id": id,
            "tool_input": {"command": command},
        })
    };
    // Only the one card is on screen, so a status word anywhere in the grid
    // is that card's badge.
    let card_reads =
        |status: &'static str| move |grid: &str| grid.contains(SESSION) && grid.contains(status);

    let deck = TuiDeck::launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");

    claude_hook_via_cli(
        &deck,
        PANE,
        &payload("SessionStart", serde_json::json!({"source": "startup"})),
    );
    deck.wait_for_string(SESSION);

    let work_done = "git status --short; dot-agent-deck work-done --task-file report.md";
    claude_hook_via_cli(
        &deck,
        PANE,
        &payload("PreToolUse", bash("toolu_main_1", work_done)),
    );
    // Proves the needle can appear at all, so the Idle hold below is not
    // passing on a card that never shows Working.
    deck.wait_until_grid(
        "card reads Working on the main turn's Bash",
        card_reads("Working"),
    );

    let mut end = bash("toolu_main_1", work_done);
    end["tool_response"] = serde_json::json!({"stdout": "", "stderr": "", "interrupted": false});
    claude_hook_via_cli(&deck, PANE, &payload("PostToolUse", end));
    claude_hook_via_cli(
        &deck,
        PANE,
        &payload("Stop", serde_json::json!({"stop_hook_active": false})),
    );
    deck.wait_until_grid("card reads Idle after the turn stops", |g| {
        card_reads("Idle")(g) && !g.contains("Working")
    });

    // The background agent: Claude Code stamps `agent_id` on every hook that
    // fires inside a subagent's context. No PostToolUse ever arrives.
    let mut background = bash(
        "toolu_bg_1",
        "ls .dot-agent-deck/worker-task-*.md 2>/dev/null",
    );
    background["agent_id"] = SUBAGENT_ID.into();
    background["agent_type"] = "general-purpose".into();
    claude_hook_via_cli(&deck, PANE, &payload("PreToolUse", background));
    claude_hook_via_cli(
        &deck,
        PANE,
        &payload(
            "SubagentStop",
            serde_json::json!({
                "stop_hook_active": false,
                "agent_id": SUBAGENT_ID,
                "agent_type": "general-purpose",
                "agent_transcript_path": "/home/user/.claude/projects/wt/agent.jsonl",
            }),
        ),
    );
    // The background call reaches the card's tool history either way — it
    // is work the session did — which is also the barrier: once it is on
    // screen, the event that used to flip the badge has been applied.
    deck.wait_for_string("worker-task");

    deck.wait_until_grid_then_hold(
        "card still reads Idle after the background agent's unfinished call",
        std::time::Duration::from_secs(2),
        |g| card_reads("Idle")(g) && !g.contains("Working"),
    );

    // Issue #1364: a background subagent asks for permission — the card reads
    // Needs Input, which also proves that needle can appear — and then fails
    // (`StopFailure`, which the hook CLI turns into the `SubagentStop` it
    // stands in for). Its prompt is gone, so the card must return to Idle,
    // not keep asking, and not turn Working, Error or Blocked.
    const PROMPTING_SUBAGENT: &str = "b9d0f1e2a3c4d5e6";
    claude_hook_via_cli(
        &deck,
        PANE,
        &payload(
            "PermissionRequest",
            serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "rm -rf target"},
                "agent_id": PROMPTING_SUBAGENT,
                "agent_type": "general-purpose",
            }),
        ),
    );
    deck.wait_until_grid(
        "card reads Needs Input on the background subagent's permission request",
        card_reads("Needs Input"),
    );
    claude_hook_via_cli(
        &deck,
        PANE,
        &payload(
            "StopFailure",
            serde_json::json!({
                "error": "rate_limit",
                "last_assistant_message": "API Error: rate limit",
                "agent_id": PROMPTING_SUBAGENT,
                "agent_type": "general-purpose",
            }),
        ),
    );
    deck.wait_until_grid_then_hold(
        "card leaves Needs Input for Idle once the prompting subagent has ended",
        std::time::Duration::from_secs(2),
        |g| {
            card_reads("Idle")(g)
                && !g.contains("Needs Input")
                && !g.contains("Working")
                && !g.contains("Blocked")
                && !g.contains("Error")
        },
    );
}

/// Scenario: Two Claude Code cards are Idle and Thinking when a compaction
/// starts in each, through the real `hook --agent claude-code` CLI, and both
/// read Compacting. Each compaction then fails the way Claude Code reports it, a
/// `StopFailure` from the subagent writing the summary and nothing else: the
/// agent that was at its prompt goes back to Idle, while the one in a turn stays
/// Compacting until its next tool call reads Working and its `Stop` Idle
/// (issue #2937).
#[spec("hooks/delivery/010")]
#[test]
fn delivery_010_a_failed_compaction_at_the_prompt_returns_the_card_to_idle() {
    const RESTING: &str = "rest2937";
    const IN_TURN: &str = "turn2937";
    let deck = TuiDeck::builder()
        .with_pty_size(180, 40)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let hook = |session: &str, event: &str, extra: serde_json::Value| {
        let mut value = serde_json::json!({
            "session_id": session,
            "transcript_path": format!("/home/user/.claude/projects/wt/{session}.jsonl"),
            "cwd": "/home/user/code/wt",
            "hook_event_name": event,
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        claude_hook_via_cli(&deck, &format!("pane-{session}"), &value);
    };
    let count = |grid: &str, status: &str| grid.matches(status).count();

    for session in [RESTING, IN_TURN] {
        hook(
            session,
            "SessionStart",
            serde_json::json!({"source": "startup"}),
        );
        deck.wait_for_string(session);
    }
    hook(
        IN_TURN,
        "UserPromptSubmit",
        serde_json::json!({"prompt": "carry on"}),
    );
    deck.wait_until_grid("one card Idle, one Thinking", |g| {
        count(g, "Idle") == 1 && count(g, "Thinking") == 1
    });

    // The payloads Claude Code 2.1.357 sends when the summary request is
    // refused (measured 2026-12-23): no `SessionStart` and no `PostCompact`
    // follow, and the subagent never had a `SubagentStart`.
    for session in [RESTING, IN_TURN] {
        hook(
            session,
            "PreCompact",
            serde_json::json!({"trigger": "auto", "custom_instructions": null}),
        );
    }
    deck.wait_until_grid("both cards read Compacting", |g| {
        count(g, "Compacting") == 2
    });
    for session in [RESTING, IN_TURN] {
        hook(
            session,
            "StopFailure",
            serde_json::json!({
                "agent_id": "ab0bd367d8f2adf58",
                "error": "rate_limit",
                "last_assistant_message": "API Error: Request rejected (429)",
            }),
        );
    }
    let wait = common::load_scaled(std::time::Duration::from_secs(40));
    assert!(
        deck.wait_for_grid_predicate_within(wait, |g| {
            count(g, "Idle") == 1 && count(g, "Compacting") == 1
        }),
        "the agent whose compaction failed at its prompt must go back to Idle, \
         and only that one:\n{}",
        deck.snapshot_grid()
    );

    hook(
        IN_TURN,
        "PreToolUse",
        serde_json::json!({
            "tool_name": "Bash", "tool_use_id": "toolu_1", "tool_input": {"command": "ls"}
        }),
    );
    deck.wait_until_grid("the turn goes on: Working", |g| {
        count(g, "Idle") == 1 && count(g, "Working") == 1
    });
    hook(
        IN_TURN,
        "Stop",
        serde_json::json!({"stop_hook_active": false}),
    );
    deck.wait_until_grid("the turn ends: both Idle", |g| count(g, "Idle") == 2);
}

/// A stand-in for Claude Code's side of a permission dialog. It raises the
/// payload files it is given, one per `ask <n>` line typed into its pane,
/// through the real `hook` command, and on `no` ends that hook with `SIGTERM`
/// and reports nothing more, as Claude Code does on a keyboard No or Esc.
#[cfg(unix)]
const CLAUDE_DIALOG_STAND_IN: &str = r#"import json, pathlib, subprocess, sys
binary, payloads = sys.argv[1], [pathlib.Path(p).read_text() for p in sys.argv[2:]]
argv = [binary, "hook", "--agent", "claude-code"]
session = json.loads(payloads[0])["session_id"]
subprocess.run(argv, input=json.dumps({"hook_event_name": "SessionStart", "session_id": session}),
    text=True, check=True, stdout=subprocess.DEVNULL)
print("dialog-ready", flush=True)
hook = asked = None
for line in sys.stdin:
    words = line.split()
    if words[:1] == ["ask"]:
        asked = words[1]
        hook = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, text=True)
        hook.stdin.write(payloads[int(asked)])
        hook.stdin.close()
        print(f"asked-{asked}", flush=True)
    elif words == ["no"]:
        state = "waiting" if hook.poll() is None else "gone"
        hook.terminate()
        hook.wait()
        print(f"denied-{asked}-hook-{state}", flush=True)
"#;

/// Scenario: A stand-in for Claude Code in a deck pane asks a form the deck
/// can list, then one with seventeen options, then one with an option it
/// cannot read, each through the real hook command. The card shows `QUESTION`
/// for each; typing No into the pane takes it off the card while the card
/// stays on Needs Input, though the agent reports nothing more (issue #2901).
#[spec("question/hold/028")]
#[cfg(unix)]
#[test]
fn question_hold_028_a_denied_form_the_deck_cannot_list_leaves_the_card() {
    let form = |session: &str, options: Vec<serde_json::Value>| {
        serde_json::json!({
            "session_id": session,
            "permission_mode": "default",
            "hook_event_name": "PermissionRequest",
            "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [{
                "question": "Which one?", "header": "Pick",
                "options": options, "multiSelect": false
            }]}
        })
        .to_string()
    };
    let labelled = |n: usize| -> Vec<serde_json::Value> {
        (1..=n)
            .map(|i| serde_json::json!({"label": format!("Option {i}")}))
            .collect()
    };
    let mut unreadable = labelled(3);
    unreadable.push(serde_json::json!({"description": "an option with no label"}));
    let cases = [
        ("a form the deck lists whole", labelled(3)),
        (
            "a question with seventeen options",
            labelled(dot_agent_deck::question::MAX_OPTIONS + 1),
        ),
        ("an option the deck cannot read", unreadable),
    ];

    let scratch = common::race_safe_tempdir();
    let quote =
        |path: &std::path::Path| format!("'{}'", path.display().to_string().replace('\'', "'\\''"));
    let script = scratch.path().join("claude-dialog.py");
    std::fs::write(&script, CLAUDE_DIALOG_STAND_IN).expect("write the stand-in");
    let mut command = format!(
        "python3 -u {} {}",
        quote(&script),
        quote(std::path::Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")))
    );
    for (n, (_, options)) in cases.iter().enumerate() {
        let payload = scratch.path().join(format!("form-{n}.json"));
        std::fs::write(&payload, form("hold028", options.clone())).expect("write the form");
        command.push(' ');
        command.push_str(&quote(&payload));
    }

    let deck = TuiDeck::builder()
        .with_pty_size(200, 50)
        .with_continue_session("held-form", &command)
        .launch_with_fixture("minimal");
    let wait = common::load_scaled(std::time::Duration::from_secs(30));
    let sees = |what: &str, pred: &dyn Fn(&str) -> bool| {
        assert!(
            deck.wait_for_grid_predicate_within(wait, |grid| pred(grid)),
            "{what}:\n{}",
            deck.snapshot_grid()
        );
    };
    sees("the stand-in never started", &|grid| {
        grid.contains("dialog-ready")
    });
    for (n, (what, _)) in cases.iter().enumerate() {
        deck.send_keys(format!("ask {n}\r").as_bytes());
        sees(&format!("{what}: the card never showed it"), &|grid| {
            grid.contains(&format!("asked-{n}"))
                && grid.contains("QUESTION")
                && grid.contains("Needs Input")
        });
        deck.send_keys(b"no\r");
        sees(&format!("{what}: the stand-in never denied it"), &|grid| {
            grid.contains(&format!("denied-{n}-hook-"))
        });
        sees(
            &format!("{what}: denied at the keyboard, it must leave the card"),
            &|grid| !grid.contains("QUESTION"),
        );
        let grid = deck.snapshot_grid();
        assert!(
            grid.contains(&format!("denied-{n}-hook-waiting")),
            "{what}: the hook must still be holding when the dialog is answered:\n{grid}"
        );
        assert!(
            grid.contains("Needs Input"),
            "{what}: the closed hold must not move the status:\n{grid}"
        );
    }
}
