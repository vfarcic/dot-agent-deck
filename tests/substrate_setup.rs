//! Settings and additive wire contracts for setting a deck up for Substrate.

use dot_agent_deck::daemon_protocol::PROTOCOL_VERSION;
#[cfg(unix)]
use dot_agent_deck::daemon_protocol::{AttachRequest, DAEMON_CAPABILITIES};
use dot_agent_deck::new_agent_options::NewAgentOptions;
use dot_agent_deck::substrate::{placement, settings};
use serde_json::{Value, json};
use spec::spec;
use std::path::Path;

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
    assert!(older.get("substrate_setup").is_none(), "{older}");
    assert!(older.get("substrate").is_none(), "{older}");
}

/// Scenario: Read the daemon's settings view for an empty deck. Settings are assigned to shared setup steps, with cluster before addresses, atespace, image, credentials and the default placement, so neither client has to invent that grouping.
#[spec("substrate/setup/004")]
#[test]
fn setup_004_the_daemon_serves_the_guides_step_order() {
    let view = settings::view(
        &settings::SubstrateSettings::default(),
        Path::new("/config/substrate.toml"),
        "setup-deck",
        Vec::new(),
    );
    let view = serde_json::to_value(view).unwrap();
    let entries = view["entries"].as_array().unwrap();
    let step = |key: &str| -> &Value {
        let entry = entries
            .iter()
            .find(|e| e["key"] == key)
            .unwrap_or_else(|| panic!("missing {key}: {view}"));
        assert!(
            !entry["step"].is_null(),
            "the daemon must assign {key} to a setup step: {entry}"
        );
        &entry["step"]
    };
    assert_eq!(step("kubeconfig"), step("context"));
    assert_eq!(step("control_api"), step("router"));
    assert_eq!(step("anthropic_key_secret"), step("openai_key_secret"));
    assert_eq!(step("anthropic_key_secret"), step("git_token_secret"));
    let steps: Vec<_> = [
        "kubeconfig",
        "control_api",
        "atespace",
        "image",
        "anthropic_key_secret",
        "default_runs_in",
    ]
    .map(step)
    .into_iter()
    .collect();
    for (index, step) in steps.iter().enumerate() {
        assert!(
            !steps[..index].contains(step),
            "each stage has its own identity: {steps:?}"
        );
    }
}

/// Scenario: Receive new setup-state and default-placement fields on New agent options, then send the decoded options on to a client. The additive information survives the round trip, while the protocol version stays at the accepted base version.
#[spec("substrate/setup/005")]
#[test]
fn setup_005_setup_state_is_additive_and_survives_the_wire() {
    for state in [
        json!({"state":"not-set-up"}),
        json!({"state":"incomplete", "missing":["image"]}),
    ] {
        let options: NewAgentOptions = serde_json::from_value(
            json!({"agents":[], "authoring_kinds":[], "substrate_setup": state}),
        )
        .unwrap();
        let shown = serde_json::to_value(options).unwrap();
        assert_eq!(
            shown["substrate_setup"], state,
            "the client must receive the daemon's setup state: {shown}"
        );
    }
    assert_eq!(
        PROTOCOL_VERSION, 12,
        "setup adds optional fields and capability-gated requests"
    );
}

/// Scenario: A daemon advertises setup discovery and accepts the two discovery requests without a protocol bump. An older daemon's capability list remains a valid list with no setup discovery advertised.
#[spec("substrate/setup/006")]
#[test]
#[cfg(unix)]
fn setup_006_discovery_has_its_own_capability_and_requests() {
    assert!(
        DAEMON_CAPABILITIES.contains(&"substrate-setup"),
        "setup discovery must advertise substrate-setup before clients send it"
    );
    for op in ["list-kube-contexts", "discover-substrate"] {
        let request = serde_json::from_value::<AttachRequest>(json!({"op":op}));
        assert!(
            request.is_ok(),
            "the advertised daemon must accept {op}: {request:?}"
        );
    }
}

/// Scenario: Read the briefing given to any supported add-deck agent. It tells the person about Set up Substrate after connecting the new deck, without instructing the agent to edit the person's Substrate settings.
#[spec("substrate/setup/010")]
#[test]
fn setup_010_the_add_deck_brief_tells_the_person_about_setup() {
    let brief = dot_agent_deck::authoring_seeds::add_deck_seed_prompt();
    assert!(
        brief.contains("Set up Substrate"),
        "the brief must tell the person where to finish setting up their new deck: {brief}"
    );
    assert!(
        !brief.contains("substrate set "),
        "the add-deck agent must not configure Substrate itself"
    );
}
