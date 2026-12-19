#![cfg(all(feature = "e2e", unix))]

//! Synthetic hooks and real detached processes against the daemon and TUI.
#[path = "common/background_work.rs"]
mod background_work;
dot_agent_deck_test_harness::link!();

use background_work::{Fixture, PANE};
use dot_agent_deck::agent_pty::DOT_AGENT_DECK_PANE_ID;
use dot_agent_deck::daemon_client::StartAgentOptions;
use dot_agent_deck::event::{AgentType, EventType};
use serde_json::json;
use spec::spec;
use std::time::Duration;

/// Scenario: Send genuine-shaped Claude start/Stop hooks to a daemon-owned stand-in, then keep a real detached command alive. The card stays Idle with one background command, clears when it ends, and hides the aggregate during a new turn; a pane without hook reports retains legacy shell promotion.
#[spec("status/background/001")]
#[test]
fn background_001_reporting_turn_stays_idle_while_command_runs() {
    let f = Fixture::new(AgentType::ClaudeCode);
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    f.hook("claude-code", "Stop", json!({}));
    f.wait_past_the_sampling_grace();
    f.command("one", true);
    f.wait_commands(1);
    assert_eq!(
        f.live()["status"],
        json!("Idle"),
        "sampled background command cannot promote ended turn"
    );
    assert!(
        f.deck
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(10)), |grid| {
                grid.contains("Idle") && grid.contains("Background: 1 command")
            }),
        "Idle and background count must be visible:\n{}",
        f.deck.snapshot_grid()
    );
    let oldest = f.live()["background"]["since_ms"].clone();
    assert!(
        oldest.is_i64(),
        "sampled command has a daemon first-seen instant"
    );
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "new turn"}),
    );
    assert!(
        f.live()["background"].is_null(),
        "live turn hides previously sampled work"
    );
    let ended = f.hook("claude-code", "Stop", json!({}));
    assert_eq!(
        ended["background"]["commands"],
        json!(1),
        "Stop must broadcast its post-transition aggregate immediately"
    );
    assert_eq!(
        ended["background"]["since_ms"], oldest,
        "new foreground turn must not restart the sampled command's age"
    );
    f.command("one", false);
    f.wait_commands(0);
    assert!(
        f.live()["background"].is_null(),
        "empty snapshot aggregate must be None"
    );
    f.events.wait_for(
        |event| {
            event.agent_id.as_deref() == Some(&f.agent_id)
                && event.event_type == EventType::ShellIdle
                && serde_json::to_value(event).unwrap()["background"]["commands"] == json!(0)
                && serde_json::to_value(event).unwrap()["background_revision"]
                    .as_u64()
                    .is_some_and(|revision| {
                        revision > ended["background_revision"].as_u64().unwrap()
                    })
        },
        common::load_scaled(Duration::from_secs(10)),
    );
    assert!(
        f.deck
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(10)), |grid| {
                grid.contains("Idle") && !grid.contains("Background:")
            })
    );

    // Legacy reducer control: no genuine report and no aggregate field.
    let mut legacy = dot_agent_deck::state::AppState::default();
    legacy.register_pane("legacy-pane".into());
    let busy = serde_json::from_value(json!({"session_id": "legacy-session", "pane_id": "legacy-pane", "agent_type": "none", "event_type": "shell_busy", "timestamp": chrono::Utc::now()})).unwrap();
    legacy.apply_event(busy);
    assert_eq!(
        legacy.sessions["legacy-session"].status,
        dot_agent_deck::state::SessionStatus::Working
    );
}

/// Scenario: Replay paired Claude and Codex subagent hooks around a main Stop, including duplicate starts/stops and three unpaired internal stops. Counts and oldest receipt time follow only live ids, bounded at 128; a same-agent clear removes the old conversation's subagents while preserving a command still running in that pane.
#[spec("status/background/002")]
#[test]
fn background_002_subagent_pairing_bounds_and_codex_hooks() {
    for (agent, kind) in [
        ("claude-code", AgentType::ClaudeCode),
        ("codex", AgentType::Codex),
    ] {
        let f = Fixture::new(kind);
        f.hook(agent, "SessionStart", json!({"source": "startup"}));
        let receipt_floor = chrono::Utc::now().timestamp_millis();
        f.hook(
            agent,
            "SubagentStart",
            json!({"agent_id": "A", "agent_type": "general-purpose"}),
        );
        f.hook(
            agent,
            "SubagentStart",
            json!({"agent_id": "B", "agent_type": "general-purpose"}),
        );
        assert!(
            f.live()["background"].is_null(),
            "work during the turn is not background"
        );
        let ended = f.hook(agent, "Stop", json!({}));
        assert_eq!(
            ended["background"]["subagents"],
            json!(2),
            "Stop's broadcast must contain the post-transition count"
        );
        let original = f.assert_subagents(2);
        let since = original["background"]["since_ms"].as_i64().unwrap();
        assert!(
            since >= receipt_floor && since <= chrono::Utc::now().timestamp_millis(),
            "age uses daemon receipt time"
        );
        for id in ["internal-1", "internal-2", "internal-3"] {
            f.hook(agent, "SubagentStop", json!({"agent_id": id}));
            assert_eq!(f.assert_subagents(2)["background"], original["background"]);
        }
        f.hook(agent, "SubagentStart", json!({"agent_id": "A"}));
        assert_eq!(
            f.assert_subagents(2)["background"],
            original["background"],
            "duplicate start preserves original time"
        );
        f.hook(agent, "SubagentStop", json!({"agent_id": "A"}));
        let remaining = f.assert_subagents(1);
        assert!(
            remaining["background"]["since_ms"].as_i64().unwrap() > since,
            "removing the oldest item must recompute the age from B"
        );
        f.hook(agent, "SubagentStop", json!({"agent_id": "A"}));
        assert_eq!(f.assert_subagents(1)["background"], remaining["background"]);
        f.hook(agent, "SubagentStop", json!({"agent_id": "B"}));
        f.assert_subagents(0);
        for id in [String::new(), "x".repeat(257), "é".repeat(129)] {
            f.hook(agent, "SubagentStart", json!({"agent_id": id}));
            let tool = f.hook(agent, "PreToolUse", json!({"agent_id": id, "tool_name": "Bash", "tool_input": {"command": "echo bounded"}}));
            assert!(
                tool["metadata"]
                    .get(dot_agent_deck::event::SUBAGENT_ID_METADATA_KEY)
                    .is_some(),
                "invalid tracker id must retain subagent attribution"
            );
            f.assert_subagents(0);
            assert_eq!(
                f.live()["status"],
                json!("Idle"),
                "invalid tracker id is never a main-thread tool"
            );
        }
        for n in 0..129 {
            f.hook(
                agent,
                "SubagentStart",
                json!({"agent_id": format!("bounded-{n}")}),
            );
        }
        f.assert_subagents(128);
        for n in 0..128 {
            f.hook(
                agent,
                "SubagentStop",
                json!({"agent_id": format!("bounded-{n}")}),
            );
        }
        f.assert_subagents(0);
        f.command("one", true);
        f.wait_commands(1);
        let command_since = f.live()["background"]["since_ms"].clone();
        f.hook(agent, "SubagentStart", json!({"agent_id": "before-clear"}));
        f.hook(
            agent,
            "SessionStart",
            json!({"source": "clear", "session_id": "background-cleared-session"}),
        );
        let ended = f.hook(
            agent,
            "Stop",
            json!({"session_id": "background-cleared-session"}),
        );
        assert_eq!(
            ended["background"]["commands"],
            json!(1),
            "same-agent clear preserves the still-running command: {ended}"
        );
        assert_eq!(
            ended["background"]["subagents"],
            json!(0),
            "same-agent clear retires old-conversation subagents: {ended}"
        );
        assert_eq!(
            ended["background"]["since_ms"], command_since,
            "same-agent clear preserves command age"
        );
        f.wait_commands(1);
        f.hook(
            agent,
            "SubagentStart",
            json!({"session_id": "background-cleared-session", "agent_id": "after-clear"}),
        );
        let before_sample = f.events.snapshot().len();
        f.command("two", true);
        f.wait_commands(2);
        f.wait_count_event(before_sample, 2);
        let live = f.live();
        assert_eq!(
            live["background"]["commands"],
            json!(2),
            "monitor and hooks share the new generation's card: {live}"
        );
        assert_eq!(live["background"]["subagents"], json!(1));
        f.command("one", false);
        f.command("two", false);
        f.wait_commands(0);
    }
}

/// Scenario: Send the payloads the deck's OpenCode plugin sends for a root session that starts a subagent's child session, through the real `hook --agent opencode` CLI. The child's start and tool call leave the live turn's status alone; after the root goes idle the card reads Waiting with `Background: 1 subagent`, since the root started that child in the turn that just ended (issue #2690); the child going busy again neither double-counts nor moves the card, and the child going idle clears the line and returns the card to Idle.
#[spec("status/background/010")]
#[test]
fn background_010_opencode_child_session_counts_as_a_subagent() {
    let f = Fixture::new(AgentType::OpenCode);
    f.opencode("session.created", json!({}));
    f.opencode(
        "session.prompt",
        json!({"prompt": "delegate the slow work"}),
    );
    f.opencode("subagent.start", json!({"subagent_id": "child-1"}));
    let tool = f.opencode(
        "tool.execute.before",
        json!({"subagent_id": "child-1", "tool_name": "bash", "tool_input": {"command": "sleep 60"}}),
    );
    assert!(
        tool["metadata"]
            .get(dot_agent_deck::event::SUBAGENT_ID_METADATA_KEY)
            .is_some(),
        "a child session's tool call is its subagent's: {tool}"
    );
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Thinking"),
        "a child session's start and tool call do not move the live turn's status: {live}"
    );
    assert!(
        live["background"].is_null(),
        "work during the turn is not background: {live}"
    );

    let ended = f.opencode("session.status", json!({"status": "idle"}));
    assert_eq!(
        ended["background"]["subagents"],
        json!(1),
        "the root's idle broadcast carries the running child: {ended}"
    );
    f.assert_subagents(1);
    assert_eq!(
        f.live()["status"],
        json!("Waiting"),
        "issue #2690: a child the ended turn started is awaited"
    );
    assert!(
        f.deck
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(10)), |grid| {
                grid.contains("Waiting") && grid.contains("Background: 1 subagent")
            }),
        "Waiting and the background subagent must be visible:\n{}",
        f.deck.snapshot_grid()
    );
    let original = f.live()["background"].clone();

    f.opencode("subagent.start", json!({"subagent_id": "child-1"}));
    f.opencode(
        "tool.execute.before",
        json!({"subagent_id": "child-1", "tool_name": "bash", "tool_input": {"command": "ls"}}),
    );
    assert_eq!(
        f.assert_subagents(1)["background"],
        original,
        "the same child going busy again is not a second subagent"
    );
    assert_eq!(
        f.live()["status"],
        json!("Waiting"),
        "a background child's tool call does not turn the ended turn Working"
    );

    f.opencode("subagent.stop", json!({"subagent_id": "child-1"}));
    f.assert_subagents(0);
    assert_eq!(f.live()["status"], json!("Idle"));
    assert!(
        f.deck.wait_for_grid_predicate_within(
            common::load_scaled(Duration::from_secs(10)),
            |grid| {
                grid.contains("Idle") && !grid.contains("Waiting") && !grid.contains("Background:")
            }
        ),
        "the line clears when the child goes idle:\n{}",
        f.deck.snapshot_grid()
    );
}

/// Scenario: Change a real stand-in pane's detached command count from one to two to one while its completed turn stays Idle. Each count change reaches subscribers once, identical Idle+busy samples do not spam events, and retiring the spawn while a command is live cannot transfer the old observation to a successor in that pane.
#[spec("status/background/006")]
#[test]
fn background_006_monitor_count_edges_no_idle_spam_and_replacement() {
    let mut f = Fixture::new(AgentType::ClaudeCode);
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    f.hook("claude-code", "Stop", json!({}));
    f.wait_past_the_sampling_grace();
    for (name, enabled, count) in [("one", true, 1), ("two", true, 2), ("two", false, 1)] {
        let before = f.events.snapshot().len();
        f.command(name, enabled);
        f.wait_commands(count);
        f.wait_count_event(before, count);
    }
    f.assert_no_repeated_shell_events();
    f.runtime
        .block_on(f.client.stop_agent(&f.agent_id))
        .unwrap();
    let before = f.events.snapshot().len();
    f.agent_id = f
        .runtime
        .block_on(f.client.start_agent(StartAgentOptions {
            command: Some(common::capability_export_command("cat")),
            cwd: Some(f.deck.workdir().to_string_lossy().into_owned()),
            display_name: Some("successor".into()),
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), PANE.into())],
            agent_type: Some(AgentType::ClaudeCode),
            ..Default::default()
        }))
        .unwrap();
    f.capability = f
        .runtime
        .block_on(common::recorded_hook_capability(
            f.deck.workdir(),
            &f.agent_id,
        ))
        .unwrap();
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    f.hook("claude-code", "Stop", json!({}));
    f.assert_successor_clean(before);
}

/// Scenario: Display a background subagent on an attached TUI, then let its parent stand-in exit naturally without a SessionEnd hook. The departed card's line clears via an explicit-zero revision-stamped frame, and a successor in the same pane retains its own background work even if that old clear is replayed.
#[spec("status/background/014")]
#[test]
fn background_014_natural_exit_clears_the_attached_card_only() {
    let mut f = Fixture::new(AgentType::ClaudeCode);
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    f.hook(
        "claude-code",
        "SubagentStart",
        json!({"agent_id": "departed-child"}),
    );
    let ended = f.hook("claude-code", "Stop", json!({}));
    assert!(
        f.deck
            .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(10)), |grid| {
                grid.contains("Background: 1 subagent")
            }),
        "precondition: background is visible:\n{}",
        f.deck.snapshot_grid()
    );
    let old_id = f.agent_id.clone();
    let before = f.events.snapshot().len();
    std::fs::write(f.deck.workdir().join("parent-exit.run"), "exit naturally").unwrap();
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            let records = f.runtime.block_on(f.client.list_agents()).unwrap();
            !records.iter().any(|record| record.id == old_id)
        }),
        "stand-in did not exit naturally"
    );
    let cleared = f
        .deck
        .wait_for_grid_predicate_within(common::load_scaled(Duration::from_secs(5)), |grid| {
            !grid.contains("Background:")
        });
    let departed_grid = f.deck.snapshot_grid();
    let frames: Vec<_> = f.events.snapshot().into_iter().skip(before).collect();
    let clear = frames
        .iter()
        .find(|event| {
            event.agent_id.as_deref() == Some(&old_id)
                && event.background.is_some_and(|work| work.is_empty())
                && event.background_revision.is_some_and(|revision| {
                    revision > ended["background_revision"].as_u64().unwrap()
                })
        })
        .cloned();

    f.agent_id = f
        .runtime
        .block_on(f.client.start_agent(StartAgentOptions {
            command: Some(common::capability_export_command("cat")),
            cwd: Some(f.deck.workdir().to_string_lossy().into_owned()),
            display_name: Some("successor".into()),
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), PANE.into())],
            agent_type: Some(AgentType::ClaudeCode),
            ..Default::default()
        }))
        .unwrap();
    f.capability = f
        .runtime
        .block_on(common::recorded_hook_capability(
            f.deck.workdir(),
            &f.agent_id,
        ))
        .unwrap();
    f.hook(
        "claude-code",
        "SessionStart",
        json!({"source": "startup", "session_id": "successor-session"}),
    );
    f.hook(
        "claude-code",
        "SubagentStart",
        json!({"agent_id": "successor-child", "session_id": "successor-session"}),
    );
    f.hook(
        "claude-code",
        "Stop",
        json!({"session_id": "successor-session"}),
    );
    f.assert_subagents(1);
    // Replay the daemon's actual carrier: retirement may use an informational
    // event, so do not invent a shell/status event with different semantics.
    if let Some(control_clear) = clear.as_ref() {
        let mut tui = dot_agent_deck::state::AppState::default();
        tui.register_pane(PANE.into());
        // An attached client has seen the predecessor and the successor's
        // announcement; preserve that generation evidence in this replay.
        for frame in f.events.snapshot() {
            tui.apply_event(frame);
        }
        assert!(
            tui.sessions
                .values()
                .any(|card| card.agent_id.as_deref() == Some(&f.agent_id)),
            "precondition: replay holds the successor"
        );
        tui.apply_event(control_clear.clone());
        let held = tui
            .sessions
            .values()
            .find(|card| card.agent_id.as_deref() == Some(&f.agent_id))
            .expect("successor survives departed clear");
        assert_eq!(
            held.live_snapshot().background.unwrap().subagents,
            1,
            "departed clear must not clear the successor"
        );
    }
    assert!(
        cleared && clear.is_some(),
        "natural exit must clear the attached card and broadcast a newer explicit-zero frame for the departed agent; cleared={cleared}, clear={clear:?}, frames={frames:?}\n{departed_grid}"
    );
}

/// Scenario: An OpenCode-shaped stand-in reports, through the real `hook --agent opencode` CLI, a typed turn that starts a real detached command and ends while it runs: the attached card reads Waiting with `Background: 1 command`. OpenCode then starts a turn of its own, reported as a busy status with no prompt that the deck's plugin marks `turn_origin: "harness"`, and ends it while the command still runs: the card still reads Waiting. A turn whose prompt and busy status the plugin marks `turn_origin: "deck"`, for a deck message OpenCode took, keeps the card Waiting the same way (issue #2888) and shows on the card as `✉ <subject>`, not the hand-over text (issue #2893). The same turn without either mark, as an older plugin sends it, leaves the card Idle with its background line (issue #2542).
#[spec("status/waiting/007")]
#[test]
fn status_waiting_007_opencode_turn_it_started_itself_keeps_waiting() {
    let f = Fixture::new(AgentType::OpenCode);
    let grid_within = |what: &str, predicate: &dyn Fn(&str) -> bool| {
        assert!(
            f.deck.wait_for_grid_predicate_within(
                common::load_scaled(Duration::from_secs(10)),
                |grid| predicate(grid)
            ),
            "{what}:\n{}",
            f.deck.snapshot_grid()
        );
    };
    let idle = json!({"status": "idle"});
    f.opencode("session.created", json!({}));
    // Turn 1 ends with nothing running, so the turns below each start after
    // an ended one.
    f.opencode("session.status", json!({"status": "busy"}));
    f.opencode("session.prompt", json!({"prompt": "turn 1"}));
    f.opencode("session.status", idle.clone());

    // Turn 2 starts a command and ends while it runs.
    f.opencode("session.status", json!({"status": "busy"}));
    f.opencode("session.prompt", json!({"prompt": "turn 2"}));
    let before = f.events.snapshot().len();
    f.command("one", true);
    f.wait_sampled_in_turn(before);
    let ended = f.opencode("session.status", idle.clone());
    f.wait_commands(1);
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a turn that ended while its own command runs is Waiting: {live} (idle broadcast {ended})"
    );
    grid_within("the card reads Waiting with its Background line", &|grid| {
        grid.contains("● Waiting") && grid.contains("Background: 1 command")
    });

    // OpenCode starts a turn of its own to report another background command
    // that finished, and ends it while the command still runs.
    let woke = f.opencode(
        "session.status",
        json!({"status": "busy", "turn_origin": "harness"}),
    );
    assert!(
        woke["metadata"]
            .get(dot_agent_deck::event::HARNESS_TURN_METADATA_KEY)
            .is_some(),
        "the hook CLI marks the turn OpenCode started itself: {woke}"
    );
    let ended = f.opencode("session.status", idle.clone());
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a turn OpenCode started itself keeps the chain's command awaited: {live} (idle \
         broadcast {ended})"
    );
    assert_eq!(live["background"]["awaited"], json!(1), "{live}");
    grid_within(
        "the card still reads Waiting after OpenCode's own turn",
        &|grid| grid.contains("● Waiting") && grid.contains("Background: 1 command"),
    );

    // Issue #2888: OpenCode takes a deck message into a turn, reported as
    // its prompt and then a busy status, each of which the plugin marks
    // `turn_origin: "deck"`, and ends it while the command still runs: still
    // Waiting. The prompt is the plugin's hand-over of a message the daemon
    // was posted: the inbox framing, then the message's block.
    let id = match f
        .runtime
        .block_on(f.client.post_message(
            PANE,
            Some(&f.agent_id),
            "gate status?",
            "Is the gate run done?",
            None,
            dot_agent_deck::inbox_hub::PostOrigin::Seed,
        ))
        .expect("post the deck message")
    {
        dot_agent_deck::daemon_client::GatedQuery::Answered(id) => id,
        other => panic!("the daemon must take a deck message: {other:?}"),
    };
    let hand_over = format!(
        "{}\n\n[dot-agent-deck message {id} delivery 1.1 from the deck]\n\
         Is the gate run done?\n[end of dot-agent-deck message {id}]",
        dot_agent_deck::inbox_hub::AGENT_FRAMING
    );
    for (event, extra) in [
        (
            "session.prompt",
            json!({"prompt": hand_over, "turn_origin": "deck"}),
        ),
        (
            "session.status",
            json!({"status": "busy", "turn_origin": "deck"}),
        ),
    ] {
        let opened = f.opencode(event, extra);
        assert!(
            opened["metadata"]
                .get(dot_agent_deck::event::DECK_TURN_METADATA_KEY)
                .is_some(),
            "the hook CLI marks the {event} of the turn that takes a deck message: {opened}"
        );
        // Issue #2893: the card shows the deck message as `✉ <subject>`, as
        // it does for Claude Code and Codex, not the hand-over's raw text.
        if event == "session.prompt" {
            assert_eq!(
                opened["user_prompt"],
                json!("✉ gate status?"),
                "the daemon labels the OpenCode prompt as the deck message's: {opened}"
            );
        }
    }
    grid_within(
        "the card shows the deck message as its subject, not the hand-over text",
        &|grid| grid.contains("✉ gate status?") && !grid.contains("This session runs inside"),
    );
    let ended = f.opencode("session.status", idle.clone());
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a turn that takes a deck message keeps the chain's command awaited: {live} (idle \
         broadcast {ended})"
    );
    grid_within(
        "the card still reads Waiting after the deck message's turn",
        &|grid| grid.contains("● Waiting") && grid.contains("Background: 1 command"),
    );

    // Control: the same turn unmarked starts a new chain.
    f.opencode("session.status", json!({"status": "busy"}));
    let ended = f.opencode("session.status", idle);
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Idle"),
        "an unmarked prompt-less turn leaves the command an earlier turn's: {live} (idle \
         broadcast {ended})"
    );
    grid_within(
        "Idle with the carried-over command's Background line",
        &|grid| {
            grid.contains("Idle")
                && !grid.contains("Waiting")
                && grid.contains("Background: 1 command")
        },
    );
    f.command("one", false);
    f.wait_commands(0);
}

/// Scenario: A Claude-shaped stand-in reports a turn that starts a real detached command and ends while the command runs: the attached card reads Waiting with `Background: 1 command`, still reads Waiting after a turn Claude Code opens with a `<task-notification>` prompt ends, and after a turn a deck message opens ends (issue #2888), and when the command exits it reads Idle with no background line. A command started in one turn and still running when a later turn ends leaves the card Idle with its background line.
#[spec("status/waiting/007")]
#[test]
fn status_waiting_007_card_waits_on_this_turns_command() {
    let f = Fixture::new(AgentType::ClaudeCode);
    let grid_within = |what: &str, predicate: &dyn Fn(&str) -> bool| {
        assert!(
            f.deck.wait_for_grid_predicate_within(
                common::load_scaled(Duration::from_secs(10)),
                |grid| predicate(grid)
            ),
            "{what}:\n{}",
            f.deck.snapshot_grid()
        );
    };
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    // Turn 1 ends with nothing running, so the turns below each start after
    // an ended one.
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "turn 1"}),
    );
    f.hook("claude-code", "Stop", json!({}));

    // Turn 2 starts a command and ends while it runs.
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "turn 2"}),
    );
    let before = f.events.snapshot().len();
    f.command("one", true);
    f.wait_sampled_in_turn(before);
    let ended = f.hook("claude-code", "Stop", json!({}));
    f.wait_commands(1);
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a turn that ended while its own command runs is Waiting: {live} (Stop broadcast {ended})"
    );
    assert_eq!(live["background"]["awaited"], json!(1), "{live}");
    grid_within("the card reads Waiting with its Background line", &|grid| {
        grid.contains("● Waiting") && grid.contains("Background: 1 command")
    });

    // Issue #2505: Claude Code opens a turn of its own to report another
    // background job that finished, and ends it while the command still runs.
    // That turn continues the chain that started the command: still Waiting.
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "<task-notification>\n<task-id>b7x2k</task-id>\n\
            <status>completed</status>\n<summary>Background command completed</summary>\n\
            </task-notification>"}),
    );
    let ended = f.hook("claude-code", "Stop", json!({}));
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a task-notification turn keeps the chain's command awaited: {live} (Stop broadcast {ended})"
    );
    assert_eq!(live["background"]["awaited"], json!(1), "{live}");
    grid_within(
        "the card still reads Waiting after a task-notification turn",
        &|grid| grid.contains("● Waiting") && grid.contains("Background: 1 command"),
    );

    // Issue #2888: a deck message, which Claude Code also delivers as a
    // `<task-notification>`, opens a turn the agent ends while the command
    // still runs. That turn continues the chain too: still Waiting.
    let id = match f
        .runtime
        .block_on(f.client.post_message(
            PANE,
            Some(&f.agent_id),
            "gate status?",
            "Is the gate run done?",
            None,
            dot_agent_deck::inbox_hub::PostOrigin::Seed,
        ))
        .expect("post the deck message")
    {
        dot_agent_deck::daemon_client::GatedQuery::Answered(id) => id,
        other => panic!("the daemon must take a deck message: {other:?}"),
    };
    let opened = f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": format!(
            "<task-notification>\n<summary>✉ dot-agent-deck message</summary>\n\
            [dot-agent-deck message {id} delivery 1.1 from the deck]\n\
            Is the gate run done?\n[end of dot-agent-deck message {id}]"
        )}),
    );
    assert_eq!(
        opened["user_prompt"],
        json!("✉ gate status?"),
        "the daemon labels the turn as the deck message's: {opened}"
    );
    let ended = f.hook("claude-code", "Stop", json!({}));
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "a deck message's turn keeps the chain's command awaited: {live} (Stop broadcast {ended})"
    );
    assert_eq!(live["background"]["awaited"], json!(1), "{live}");
    grid_within(
        "the card still reads Waiting after a deck message's turn",
        &|grid| grid.contains("● Waiting") && grid.contains("Background: 1 command"),
    );

    // The command exits: Idle, and the Background line goes.
    f.command("one", false);
    f.wait_commands(0);
    assert_eq!(f.live()["status"], json!("Idle"));
    grid_within("the card returns to Idle", &|grid| {
        grid.contains("Idle") && !grid.contains("Waiting") && !grid.contains("Background:")
    });

    // Turn 3 starts a command and ends while it runs; turn 4 then ends while
    // it still runs, so by then it is an earlier turn's command.
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "turn 3"}),
    );
    let before = f.events.snapshot().len();
    f.command("two", true);
    f.wait_sampled_in_turn(before);
    f.hook("claude-code", "Stop", json!({}));
    f.wait_commands(1);
    assert_eq!(f.live()["status"], json!("Waiting"), "turn 3's own command");
    f.hook(
        "claude-code",
        "UserPromptSubmit",
        json!({"prompt": "turn 4"}),
    );
    let ended = f.hook("claude-code", "Stop", json!({}));
    assert_eq!(
        ended["background"]["commands"],
        json!(1),
        "turn 4's Stop still counts the command: {ended}"
    );
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Idle"),
        "a command carried over from an earlier turn keeps today's Idle: {live}"
    );
    assert_eq!(live["background"]["awaited"].as_u64().unwrap_or(0), 0);
    grid_within(
        "Idle with the carried-over command's Background line",
        &|grid| {
            grid.contains("Idle")
                && !grid.contains("Waiting")
                && grid.contains("Background: 1 command")
        },
    );
}

/// Scenario: A Claude-shaped stand-in reports, through the real hook CLI, a turn that starts a real detached command, schedules a prompt for itself and ends while the command runs: the attached card reads Waiting with `Background: 1 command`. The scheduled prompt then opens a turn that ends while the command still runs, and the card still reads Waiting; when the command exits it reads Idle with no background line. A prompt the user types in the same place leaves the card Idle with its background line (issue #2846).
#[spec("status/waiting/030")]
#[test]
fn status_waiting_030_card_keeps_waiting_through_a_turn_the_agent_scheduled() {
    const WAKE: &str = "Fallback: check the CI run.";
    let f = Fixture::new(AgentType::ClaudeCode);
    let grid_within = |what: &str, predicate: &dyn Fn(&str) -> bool| {
        assert!(
            f.deck.wait_for_grid_predicate_within(
                common::load_scaled(Duration::from_secs(10)),
                |grid| predicate(grid)
            ),
            "{what}:\n{}",
            f.deck.snapshot_grid()
        );
    };
    let waiting = |grid: &str| grid.contains("● Waiting") && grid.contains("Background: 1 command");
    let prompt = |text: &str| f.hook("claude-code", "UserPromptSubmit", json!({"prompt": text}));
    let scheduled = json!({"session_crons": [{"id": "4136fac5", "schedule": "24 14 * * *",
        "recurring": false, "prompt": WAKE, "loop": true}]});
    f.hook("claude-code", "SessionStart", json!({"source": "startup"}));
    // Turn 1 ends with nothing running, so the turns below each start after
    // an ended one.
    prompt("turn 1");
    f.hook("claude-code", "Stop", json!({"session_crons": []}));

    // Turn 2 starts a command and schedules a wake-up, as Claude Code's
    // `Stop` lists it, and ends while the command runs.
    prompt("turn 2");
    let before = f.events.snapshot().len();
    f.command("one", true);
    f.wait_sampled_in_turn(before);
    f.hook("claude-code", "Stop", scheduled.clone());
    f.wait_commands(1);
    assert_eq!(f.live()["status"], json!("Waiting"), "{}", f.live());
    grid_within("the card reads Waiting with its Background line", &waiting);

    // The wake-up fires and its turn ends while the command still runs.
    prompt(WAKE);
    let ended = f.hook("claude-code", "Stop", json!({"session_crons": []}));
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Waiting"),
        "the agent's own scheduled turn keeps the chain's command awaited: {live} (Stop \
         broadcast {ended})"
    );
    assert_eq!(live["background"]["awaited"], json!(1), "{live}");
    grid_within(
        "the card still reads Waiting after the scheduled turn",
        &waiting,
    );

    // The command exits: Idle, and the Background line goes.
    f.command("one", false);
    f.wait_commands(0);
    assert_eq!(f.live()["status"], json!("Idle"));
    grid_within("the card returns to Idle", &|grid| {
        grid.contains("Idle") && !grid.contains("Waiting") && !grid.contains("Background:")
    });

    // Control: a typed prompt while a wake-up is scheduled starts a new chain.
    prompt("turn 3");
    let before = f.events.snapshot().len();
    f.command("two", true);
    f.wait_sampled_in_turn(before);
    f.hook("claude-code", "Stop", scheduled.clone());
    f.wait_commands(1);
    assert_eq!(f.live()["status"], json!("Waiting"), "turn 3's own command");
    prompt("what is left?");
    f.hook("claude-code", "Stop", scheduled);
    assert_eq!(f.live()["status"], json!("Idle"), "{}", f.live());
    grid_within(
        "Idle with the carried-over command's Background line",
        &|grid| {
            grid.contains("Idle")
                && !grid.contains("Waiting")
                && grid.contains("Background: 1 command")
        },
    );
}

/// Scenario: An OpenCode-shaped stand-in starts a real detached long-lived helper (the shape of an MCP server OpenCode starts in a session of its own) before it reports any conversation, and the daemon samples it while the pane has no card. The stand-in then reports a conversation and one turn that starts nothing and ends: the card reads Idle with `Background: 1 command`, never Waiting, because the helper was running before the turn started (issue #2779).
#[spec("status/waiting/029")]
#[test]
fn status_waiting_029_helper_running_before_the_conversation_is_not_awaited() {
    let f = Fixture::new(AgentType::OpenCode);
    // The helper starts with the agent, before any conversation exists, as
    // OpenCode's server starts the MCP servers the user configured.
    f.command("one", true);
    f.wait_started("one");
    // Let the monitor sample it while the pane has no conversation; the
    // `since_ms` check below fails the test, rather than letting it pass by
    // timing, when no sample landed before the conversation.
    f.wait_for_samples_without_a_conversation();

    // A conversation arrives (an orchestration task, say), and its first turn
    // ends with nothing it started still running.
    f.opencode("session.created", json!({}));
    f.opencode("session.status", json!({"status": "busy"}));
    f.opencode("session.prompt", json!({"prompt": "the task"}));
    f.wait_past_the_sampling_grace();
    let ended = f.opencode("session.status", json!({"status": "idle"}));
    f.wait_commands(1);
    // Past the window in which a late sample could still turn the card
    // Waiting.
    f.wait_past_the_sampling_grace();
    f.wait_past_the_sampling_grace();
    let live = f.live();
    assert_eq!(
        live["status"],
        json!("Idle"),
        "a helper running since before the conversation is not this turn's work: {live} (idle \
         broadcast {ended})"
    );
    assert_eq!(
        live["background"]["awaited"].as_u64().unwrap_or(0),
        0,
        "{live}"
    );
    // Premise: the helper is dated from a sample taken before the
    // conversation started. Without it, Idle could come from a first sample
    // that landed past the turn's sampling grace, which proves nothing.
    let since = live["background"]["since_ms"].as_i64();
    let conversation = live["hook_generation"]["established_ms"].as_i64();
    assert!(
        since
            .zip(conversation)
            .is_some_and(|(since, conversation)| since < conversation),
        "premise: the helper must be dated before the conversation started: {live}"
    );
    assert!(
        f.deck.wait_for_grid_predicate_within(
            common::load_scaled(Duration::from_secs(10)),
            |grid| {
                grid.contains("Idle")
                    && !grid.contains("Waiting")
                    && grid.contains("Background: 1 command")
            }
        ),
        "Idle with the helper's Background line:\n{}",
        f.deck.snapshot_grid()
    );
}
