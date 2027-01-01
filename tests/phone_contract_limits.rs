//! The phone contract does not know the daemon's limits, because the phone app
//! links it too. This compares them.

use dot_agent_deck::{daemon_protocol, fleet_view, fleet_view_store, question};
use dot_agent_deck_phone_contract::message;
use dot_agent_deck_phone_contract::value::{Instance, QuestionId};
use dot_agent_deck_phone_contract::wire;
use spec::spec;

/// Scenario: compares each limit of the phone contract with the daemon's own limit for the same value. They are equal, so a phone can send and show whole what the daemon accepts, and a change on one side alone fails here.
#[spec("phone/contract/013")]
#[test]
fn contract_013_the_contract_has_the_daemons_limits() {
    for (what, contract, daemon) in [
        (
            "a text for an agent",
            message::MAX_TEXT_CHARS,
            fleet_view::MAX_SENT_TEXT_CHARS,
        ),
        (
            "a component's id",
            message::MAX_COMPONENT_CHARS,
            fleet_view::MAX_ID_CHARS,
        ),
        (
            "the path of a value",
            message::MAX_PATH_CHARS,
            fleet_view::MAX_PATH_CHARS,
        ),
        (
            "a decision",
            message::MAX_DECISION_CHARS,
            fleet_view::MAX_BUTTON_NAME_CHARS,
        ),
        (
            "a question's prompt",
            message::MAX_PROMPT_BYTES,
            question::MAX_PROMPT_BYTES,
        ),
        (
            "a label",
            message::MAX_LABEL_BYTES,
            question::MAX_LABEL_BYTES,
        ),
        (
            "a description",
            message::MAX_DESCRIPTION_BYTES,
            question::MAX_DESCRIPTION_BYTES,
        ),
        (
            "the questions of a form",
            message::MAX_QUESTIONS,
            question::MAX_QUESTIONS,
        ),
        (
            "the options of a question, with those the deck adds",
            message::MAX_OPTIONS,
            question::MAX_OPTIONS + question::MAX_APPENDED_OPTIONS,
        ),
    ] {
        assert_eq!(contract, daemon, "{what}");
    }
    let id = |length| QuestionId::new("q".repeat(length));
    assert!(id(question::MAX_ID_CHARS).is_ok());
    assert!(id(question::MAX_ID_CHARS + 1).is_err());

    // Not the same value, but the larger has to hold the smaller. An answer
    // with the largest of everything may still be too long for one frame.
    const { assert!(wire::MAX_FROM_DECK > fleet_view::MAX_VIEW_BYTES) };
    const { assert!(message::MAX_DELIVERIES >= fleet_view_store::MAX_DELIVERIES) };
    assert!(Instance::new(daemon_protocol::daemon_instance_id()).is_ok());
}
