//! Config and compatibility decisions for on-demand orchestration workers.

dot_agent_deck_test_harness::link!();

use dot_agent_deck::daemon_client::DaemonCapabilities;
use dot_agent_deck::daemon_protocol::{
    AttachResponse, CAP_ON_DEMAND_ORCHESTRATION, DAEMON_CAPABILITIES, PROTOCOL_VERSION,
};
use dot_agent_deck::project_config::load_project_config;
use spec::spec;

/// Scenario: Load orchestrations with on_demand enabled, explicitly disabled, and omitted. The resulting config preserves true and defaults the omitted setting to false.
#[test]
#[spec("orchestration/on-demand/001")]
fn on_demand_001_config_is_opt_in() {
    let dir = common::race_safe_tempdir();
    std::fs::write(
        dir.path().join(".dot-agent-deck.toml"),
        r#"
[[orchestrations]]
name = "enabled"
on_demand = true
[[orchestrations.roles]]
name = "orchestrator"
command = "cat"
start = true

[[orchestrations]]
name = "disabled"
on_demand = false
[[orchestrations.roles]]
name = "orchestrator"
command = "cat"
start = true

[[orchestrations]]
name = "default"
[[orchestrations.roles]]
name = "orchestrator"
command = "cat"
start = true
"#,
    )
    .expect("write orchestration configs");
    let config = load_project_config(dir.path())
        .expect("parse orchestration configs")
        .expect("project config exists");
    let modes: Vec<_> = config
        .orchestrations
        .iter()
        .map(|orchestration| (orchestration.name.as_str(), orchestration.on_demand))
        .collect();
    assert_eq!(
        modes,
        [("enabled", true), ("disabled", false), ("default", false)],
        "on_demand must preserve the explicit choice and remain opt-in"
    );
}

fn capabilities(names: Option<Vec<String>>) -> DaemonCapabilities {
    let mut hello = AttachResponse::hello(PROTOCOL_VERSION);
    hello.capabilities = names;
    DaemonCapabilities::from_hello(&hello)
}

/// Scenario: Check an on-demand open against Hello replies with absent, empty, unrelated, and matching capabilities. Unsupported daemons must be refused with an upgrade instruction; ordinary orchestrations remain allowed for each reply.
#[test]
#[spec("orchestration/on-demand/002")]
fn on_demand_002_open_requires_an_advertising_daemon() {
    assert!(
        DAEMON_CAPABILITIES.contains(&CAP_ON_DEMAND_ORCHESTRATION),
        "this build's daemon must advertise on-demand orchestration support"
    );
    for advertised in [None, Some(vec![]), Some(vec!["list-projects".to_string()])] {
        let caps = capabilities(advertised);
        let error = caps
            .require_on_demand_orchestration(true)
            .expect_err("an unsupported daemon must refuse an on-demand open")
            .to_string()
            .to_lowercase();
        assert!(
            error.contains("upgrade") && error.contains("daemon"),
            "the refusal must tell the user to upgrade the daemon: {error}"
        );
        assert!(
            caps.require_on_demand_orchestration(false).is_ok(),
            "ordinary orchestrations must remain allowed against older daemons"
        );
    }
    let supported = capabilities(Some(vec![CAP_ON_DEMAND_ORCHESTRATION.to_string()]));
    assert!(supported.require_on_demand_orchestration(true).is_ok());
    assert!(supported.require_on_demand_orchestration(false).is_ok());
}
