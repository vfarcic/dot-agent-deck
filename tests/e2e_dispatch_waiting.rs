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
