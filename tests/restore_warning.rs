//! Synthetic launch-boundary reports, using the same public reducer as the daemon.

use dot_agent_deck::agent_registry::without_resume_for_test;
use dot_agent_deck::event::{
    AgentEvent, AgentType, EventType, SESSION_START_ORIGIN_METADATA_KEY,
    WRAPPER_FORK_SESSION_START_ORIGIN, WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN,
    WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN,
};
use dot_agent_deck::launch_mark::{
    LaunchBoundary, LaunchCheck, OUTSIDE_LAUNCHER_REASON, card_warning,
};
use spec::spec;

fn report(agent: &str, session: &str, event_type: &str) -> AgentEvent {
    serde_json::from_value(serde_json::json!({
        "agent_type": agent, "session_id": session, "event_type": event_type,
        "timestamp": "2026-12-03T00:00:00Z"
    }))
    .unwrap()
}

fn successive_pi_launches(first_shimmed: bool) {
    let _cannot_resume = without_resume_for_test::stand_in(AgentType::OpenCode);
    let mut check = LaunchCheck::Awaiting;
    // piEventReport maps session_start, agent_settled and session_shutdown
    // to `agent-event --type finished`, which is an Idle AgentEvent. None
    // carries a lifecycle marker in the extension's current wire shape.
    for (session, shimmed) in [("pi-first", first_shimmed), ("pi-second", !first_shimmed)] {
        let pi_report = || {
            dot_agent_deck::hook::build_agent_event_cli(
                "pi-shell".into(),
                Some("agent-pi-shell".into()),
                EventType::Idle,
                dot_agent_deck::hook::AgentEventDetail {
                    agent_session: Some(session.into()),
                    ..Default::default()
                },
            )
        };
        let start = pi_report();
        assert_eq!(
            start.event_type,
            EventType::Idle,
            "the extension's actual report shape"
        );
        check.observe(
            None,
            &AgentType::Pi,
            Some(shimmed),
            LaunchBoundary::of(&start),
        );
        assert_eq!(
            check.warning(),
            (!shimmed).then_some(OUTSIDE_LAUNCHER_REASON),
            "{session}: this Pi launch must have its own warning decision"
        );
        if session == "pi-first" {
            let shutdown = pi_report();
            check.observe(
                None,
                &AgentType::Pi,
                Some(shimmed),
                LaunchBoundary::of(&shutdown),
            );
            assert_eq!(
                check.warning(),
                (!shimmed).then_some(OUTSIDE_LAUNCHER_REASON),
                "Pi's shutdown report does not end its warning"
            );
            // This agent has no resumable conversation. It is the next
            // agent in the same untyped launcher pane, not a Pi SessionEnd.
            let other = report("open_code", "launcher-pane", "idle");
            check.observe(None, &AgentType::OpenCode, None, LaunchBoundary::of(&other));
            assert_eq!(
                card_warning(Some(&AgentType::OpenCode), check.warning()),
                None,
                "the agent cannot resume, so Pi's previous-launch warning must leave its card"
            );
        }
    }
}

/// Scenario: A shell runs Pi by name, Pi reports its start and shutdown as finished/Idle, then an agent the deck cannot resume reports in that pane before Pi runs by absolute path with a new session. That agent's card shows no warning, and the final Pi launch must show its own launcher warning.
#[spec("journal/restore/138")]
#[test]
fn journal_restore_138_pi_by_name_then_absolute_path_warns() {
    successive_pi_launches(true);
}

/// Scenario: A shell runs Pi by absolute path, Pi reports its start and shutdown as finished/Idle, then an agent the deck cannot resume reports in that pane before Pi runs by name with a new session. That agent's card must not show the previous launch's warning, and the final Pi stays unwarned.
#[spec("journal/restore/138")]
#[test]
fn journal_restore_138_pi_absolute_path_then_by_name_clears_the_warning() {
    successive_pi_launches(false);
}

/// Scenario: An untyped launcher runs Pi or Claude by absolute path, and that still-running parent invokes an agent the deck cannot resume as a child in the same pane. That agent's ordinary report or subagent-marked start must leave the parent's launcher warning visible.
#[spec("journal/restore/166")]
#[test]
fn journal_restore_166_a_nested_agent_keeps_the_running_parents_warning() {
    let _cannot_resume = without_resume_for_test::stand_in(AgentType::OpenCode);
    let mut outcomes = Vec::new();
    let mut expected = Vec::new();
    for (parent, agent_type, event_type) in [
        ("pi", AgentType::Pi, "idle"),
        ("claude_code", AgentType::ClaudeCode, "session_start"),
    ] {
        for marked_subagent in [false, true] {
            let mut check = LaunchCheck::Awaiting;
            let parent_report = report(parent, "parent-conversation", event_type);
            check.observe(
                None,
                &agent_type,
                Some(false),
                LaunchBoundary::of(&parent_report),
            );
            assert_eq!(
                check.warning(),
                Some(OUTSIDE_LAUNCHER_REASON),
                "control: the absolute-path parent is warned"
            );
            let mut child = report(
                "open_code",
                "launcher-pane",
                if marked_subagent {
                    "session_start"
                } else {
                    "idle"
                },
            );
            if marked_subagent {
                child.metadata.insert(
                    dot_agent_deck::event::SUBAGENT_ID_METADATA_KEY.into(),
                    "nested-agent".into(),
                );
            }
            // Both the unmarked native Idle and marked SessionStart reach
            // observe as Within. These are also exactly test 138's sequential
            // inputs: no parent end/top-level ownership survives here.
            // This regression deliberately exposes that missing distinction;
            // changing the expected boundary would invent evidence we lack.
            assert_eq!(LaunchBoundary::of(&child), LaunchBoundary::Within);
            check.observe(None, &AgentType::OpenCode, None, LaunchBoundary::of(&child));
            let case = format!("parent={parent}, marked_subagent={marked_subagent}");
            outcomes.push((case.clone(), check.warning().map(str::to_string)));
            expected.push((case, Some(OUTSIDE_LAUNCHER_REASON.to_string())));
        }
    }
    assert_eq!(
        outcomes, expected,
        "a nested agent's report must not erase its still-running parent's launcher warning"
    );
}

/// Scenario: A native hook reports that a Claude launch bypassed the launcher, then a delayed unstamped wrapper start arrives. The warning remains visible for fork, interface-ready and interface-settled wrapper reports; a genuine next launch still clears it.
#[spec("journal/restore/142")]
#[test]
fn journal_restore_142_delayed_wrapper_starts_keep_the_native_launch_warning() {
    for origin in [
        WRAPPER_INTERFACE_READY_SESSION_START_ORIGIN,
        WRAPPER_INTERFACE_SETTLED_SESSION_START_ORIGIN,
        WRAPPER_FORK_SESSION_START_ORIGIN,
    ] {
        let mut check = LaunchCheck::Awaiting;
        let native = report("claude_code", "native-conversation", "session_start");
        check.observe(
            None,
            &AgentType::ClaudeCode,
            Some(false),
            LaunchBoundary::of(&native),
        );
        assert_eq!(
            check.warning(),
            Some(OUTSIDE_LAUNCHER_REASON),
            "native hook control"
        );
        let mut wrapper = report("claude_code", "pane-session", "session_start");
        wrapper
            .metadata
            .insert(SESSION_START_ORIGIN_METADATA_KEY.into(), origin.into());
        assert!(
            wrapper.is_wrapper_session_start(),
            "fixture is a wrapper start"
        );
        check.observe(
            None,
            &AgentType::ClaudeCode,
            None,
            LaunchBoundary::of(&wrapper),
        );
        assert_eq!(
            check.warning(),
            Some(OUTSIDE_LAUNCHER_REASON),
            "{origin}: an unstamped wrapper report must not erase the native launch warning"
        );
        check.observe(
            None,
            &AgentType::ClaudeCode,
            Some(true),
            LaunchBoundary::Started,
        );
        assert_eq!(
            check.warning(),
            None,
            "a genuine next launch still decides afresh"
        );
    }
}
