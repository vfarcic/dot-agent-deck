//! The New agent offer carries where the deck starts its agents.

use dot_agent_deck::new_agent_options::NewAgentOptions;
use dot_agent_deck::substrate::{placement, settings};
use serde_json::json;
use spec::spec;

dot_agent_deck_test_harness::link!();

const IMAGE: &str = "registry.example.test/agent@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Scenario: Read a complete deck's New agent offer before and after choosing Substrate as the default. The offer tells both clients the saved choice, while a reply from an older daemon still reads without the new fields.
#[spec("substrate/setup/003")]
#[test]
fn setup_003_the_offer_carries_the_decks_default_placement() {
    let mut settings = settings::SubstrateSettings::default();
    for (key, value) in [
        ("control_api", "api.test:443"),
        ("router", "router.test:443"),
        ("image", IMAGE),
    ] {
        settings.apply(key, value).unwrap();
    }
    let offer = serde_json::to_value(placement::offer_for(&settings).unwrap()).unwrap();
    assert_eq!(
        offer["default_runs_in"], "local",
        "the offer must tell clients the initial placement: {offer}"
    );
    settings
        .apply("default_runs_in", "substrate")
        .expect("a person can choose Substrate");
    let offer = serde_json::to_value(placement::offer_for(&settings).unwrap()).unwrap();
    assert_eq!(offer["default_runs_in"], "substrate", "{offer}");
    let older: NewAgentOptions =
        serde_json::from_value(json!({"agents":[], "authoring_kinds":[]})).unwrap();
    let older = serde_json::to_value(older).unwrap();
    assert!(older.get("substrate").is_none(), "{older}");
}
