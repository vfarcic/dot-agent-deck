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
    // PRD #2662 MD1: Claude Code's sign-in is asked with the credentials.
    assert_eq!(step("anthropic_key_secret"), step("claude_sign_in"));
    assert_eq!(step("anthropic_key_secret"), step("claude_token_secret"));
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

/// Two contexts that look alike, `prod` and a twin whose name holds a line
/// break or a direction character, on two clusters; the twin is current.
/// Fabricated, on the reserved `.invalid` domain: nothing is contacted.
fn twin_kubeconfig(twin_yaml: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Config\ncurrent-context: {twin_yaml}\ncontexts:\n- name: prod\n  context: {{cluster: clean}}\n- name: {twin_yaml}\n  context: {{cluster: odd}}\nclusters:\n- name: clean\n  cluster: {{server: 'https://clean.invalid'}}\n- name: odd\n  cluster: {{server: 'https://odd.invalid'}}\n"
    )
}

/// Scenario: Read a kubeconfig whose current context is a twin of `prod` with a line break or a direction character in its name, save such values as settings, and print the settings. The guide proposes no current context and says how many contexts it does not show, never naming the twin, also when only `current-context` names it; the twin is not turned into `prod` anywhere; the deck refuses to save a hidden character and, finding one in its file, neither uses that value nor connects through the twin as the kubeconfig's current context, and says so with the value escaped; `substrate show` prints every value and problem escaped (PRD #2662 M5c fix round 4: A4-1, A4-2, A4-4, R4-2).
#[spec("substrate/setup/023")]
#[test]
fn setup_023_a_value_the_guide_does_not_offer_is_neither_proposed_saved_nor_used() {
    use dot_agent_deck::substrate::{cli, discovery, kube};
    for (twin_yaml, twin) in [
        ("\"prod\\n\"", "prod\n"),
        ("\"pr\\u202eod\"", "pr\u{202e}od"),
    ] {
        let config = twin_kubeconfig(twin_yaml);
        // A4-1: the current context is read as it is written, not trimmed.
        let (names, current) = discovery::contexts_in(&config).unwrap();
        assert_eq!(names, ["prod", twin]);
        assert_eq!(current.as_deref(), Some(twin), "the current context, raw");
        let found = discovery::KubeContexts {
            files: vec!["/synthetic/config".into()],
            contexts: names,
            current,
            problems: vec![],
            withheld: 0,
        };
        let offer = found.offer();
        assert_eq!(offer.contexts, ["prod"]);
        assert_eq!(offer.current, None, "the twin is not proposed");
        // MD1 fix round 4 (audit A4-1): counted, never named.
        assert_eq!(offer.not_offered, [discovery::contexts_not_offered(1)]);
        // With no context saved, the deck does not connect through the twin.
        let unset = kube::parse_kubeconfig(&config, Path::new("/synthetic/config"), None);
        let why = unset
            .expect_err("a hidden current context is refused")
            .to_string();
        assert!(why.contains("current-context"), "{why}");
        assert!(!why.contains(twin), "the twin is not named: {why}");
        let escaped = dot_agent_deck::untrusted_text::escape_control_and_bidi(twin);
        assert!(!why.contains(escaped.as_str()), "nor escaped: {why}");
        assert_eq!(
            kube::parse_kubeconfig(&config, Path::new("/synthetic/config"), Some("prod"))
                .unwrap()
                .server,
            "https://clean.invalid"
        );
        // A4-1, A4-2: a hidden character is refused before any trimming.
        let mut typed = settings::SubstrateSettings::default();
        for key in ["context", "control_api", "router"] {
            let value = if key == "context" {
                twin.to_string()
            } else {
                format!("{twin}.invalid:443")
            };
            assert!(typed.apply(key, &value).is_err(), "{key} = {value:?}");
            assert_eq!(typed.get(key), None);
        }
    }

    // R4-2: a current context that no listed context names is still said.
    let dangling = discovery::KubeContexts {
        files: vec![],
        contexts: vec!["prod".into()],
        current: Some("pr\u{202e}od".into()),
        problems: vec![],
        withheld: 0,
    }
    .offer();
    assert_eq!(dangling.current, None);
    assert_eq!(dangling.not_offered, [discovery::contexts_not_offered(1)]);

    // A4-2, A4-4: a value already in the file is not used; since MD1 fix
    // round 3 it is not shown either, and its problem names the setting and
    // why, never the value.
    let stored = settings::parse(
        "context = \"pr\\u202eod\"\nrouter = \"legacy\\u001b[2J:443\"\nkubeconfig = \"/home/dev/.kube/con\\u202efig\"\n",
    )
    .unwrap();
    let resolved = settings::resolve(&stored, "k7m2q4xa", None);
    assert_eq!(resolved.context, None);
    assert_eq!(resolved.router, None);
    assert_eq!(resolved.kubeconfig, None);
    let problems = stored.problems();
    assert!(
        problems
            .iter()
            .any(|p| p.starts_with("context: ") && p.contains("direction of text")),
        "{problems:?}"
    );
    assert!(
        !problems
            .iter()
            .any(|p| p.contains("pr\u{202e}od") || p.contains("legacy") || p.contains("/home/dev")),
        "{problems:?}"
    );
    let view = settings::view(
        &stored,
        Path::new("/synthetic/sub\u{202e}strate.toml"),
        "k7m2q4xa",
        vec!["kubeconfig /synthetic/pr\u{202e}od: failed".into()],
    );
    let shown = cli::render_settings(&view);
    for hidden in ['\u{202e}', '\u{1b}'] {
        assert!(!shown.contains(hidden), "{hidden:?} in {shown}");
    }
    assert!(shown.contains("pr\\u{202e}od"), "{shown}");
}
