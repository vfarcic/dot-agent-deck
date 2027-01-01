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

/// The deletes of a line the deck took back late are left out of what it
/// typed; a delete that is not exactly that stays and is refused.
#[test]
fn only_a_late_withdrawals_own_deletes_are_left_out() {
    let ring = "(fzggfm) dot-agent-deck: message m-1 waiting, run: deck inbox fetch";
    let deletes = |n| "\u{7f}".repeat(n);
    let n = ring.chars().count();
    assert_eq!(
        inbox::without_late_withdrawals(&format!("{ring}\r{}{ring}\r", deletes(n))),
        format!("{ring}\r{ring}\r")
    );
    // The deck quotes its own path when that has a space in it.
    let quoted = "(fzggfm) dot-agent-deck: message m-1 waiting, run: '/opt/my deck/dot-agent-deck' inbox fetch";
    assert_eq!(
        inbox::without_late_withdrawals(&format!("{quoted}\r{}", deletes(quoted.chars().count()))),
        format!("{quoted}\r")
    );
    for unexpected in [
        format!("{ring}\r{}", deletes(n - 1)),
        format!("{ring}\r{}", deletes(n + 1)),
        format!("typed by nobody\r{}", deletes(15)),
        format!("{ring}\r{}\r{}", deletes(n), deletes(n)),
        deletes(n),
    ] {
        assert!(
            inbox::without_late_withdrawals(&unexpected).contains('\u{7f}'),
            "{unexpected:?}"
        );
    }
    // Led by a token like a doorbell line, and not one.
    for malformed in [
        "(fzggfm) dot-agent-deck: message m-1 waiting",
        "(fzggfm) dot-agent-deck: message m-1 waiting, run: deck inbox",
        "(fzggfm) dot-agent-deck: message m-1 waiting, run: deck inbox fetch and more",
        "(fzggfm) dot-agent-deck: message m-1 waiting, run: deck and more inbox fetch",
        "(fzggfm) dot-agent-deck: message m-1 waiting, run: '/opt/my deck inbox fetch",
        "(fzggfm) dot-agent-deck: message  waiting, run: deck inbox fetch",
        "(fzggfm) dot-agent-deck: message typed by nobody waiting, run: deck inbox fetch",
    ] {
        let input = format!("{malformed}\r{}", deletes(malformed.chars().count()));
        assert_eq!(
            inbox::without_late_withdrawals(&input),
            input,
            "{malformed:?}"
        );
    }
}
