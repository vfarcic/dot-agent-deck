#![cfg(all(feature = "e2e", unix))]

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_route.rs"]
mod route;

use spec::spec;

/// Scenario: Dispatch a single stand-in from an attached caller, then make the unit wait for the user: a prompt answered within the debounce and an ended turn send nothing; a prompt its hook reports and that stays sends the caller one `unit waiting for the user` notice, which renders in the caller's pane; the same wait reported again sends nothing; a question sent without the unit's own pane token is refused and sends nothing; a question the unit reports with `dot-agent-deck waiting` sends one notice quoting it; and after the unit's report a wait sends nothing.
#[spec("dispatch/waiting/001")]
#[test]
fn dispatch_waiting_001_single_unit_waiting_for_the_user_tells_its_dispatcher_once() {
    route::dispatch_waiting(1);
}

/// Scenario: The same as `dispatch/waiting/001` for a dispatched one-role orchestration: its role waiting for the user tells the dispatcher once per wait, and the notice names the waiting role as untrusted metadata.
#[spec("dispatch/waiting/002")]
#[test]
fn dispatch_waiting_002_orchestration_unit_waiting_for_the_user_tells_its_dispatcher_once() {
    route::dispatch_waiting(2);
}

/// The capture check these tests share takes a ring line the deck deleted
/// again, and still refuses typed prose and deletes that match no ring line.
#[test]
fn only_a_ring_line_the_deck_took_back_whole_is_let_through() {
    let line = format!("(abcdef) {} m-1 waiting", inbox::PREFIX.trim());
    let back = "\u{7f}".repeat(line.chars().count());
    let half = &back[1..];
    for fine in [
        format!("{line}\r"),
        format!("{line}{back}{line}\r"),
        format!("{line}\r{back}{line}\r"),
    ] {
        assert!(route::only_ring_lines(&fine), "{fine:?}");
    }
    assert!(!route::without_lines_taken_back(&format!("{line}\r")).1);
    for wrong in [
        "do this task\r".to_string(),
        format!("{line}\r{half}{line}\r"),
        format!("do this task{}\r", "\u{7f}".repeat(12)),
        format!("{line}{back}do this task\r"),
    ] {
        assert!(!route::only_ring_lines(&wrong), "{wrong:?}");
    }
}
