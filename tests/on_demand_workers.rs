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

/// Scenario: Compose the instructions for an on-demand orchestration and read the naming, follow-up, closing and shared-worktree guidance its orchestrator receives. Composing the same orchestration with the flag disabled retains ordinary role delegation without instance instructions.
#[test]
#[spec("orchestration/on-demand/009")]
fn on_demand_009_context_explains_instances_and_shared_worktrees() {
    let config: dot_agent_deck::project_config::ProjectConfig = toml::from_str(include_str!(
        "fixtures/on-demand-workers/.dot-agent-deck.toml"
    ))
    .expect("parse the on-demand fixture");
    let mut orchestration = config.orchestrations[0].clone();
    orchestration.on_demand = false;
    let ordinary =
        dot_agent_deck::orchestrator_context::build_orchestrator_context(&orchestration, false);
    for absent in [
        "<role>-N",
        "instance list",
        "instance close",
        "separate worktrees",
    ] {
        assert!(
            !ordinary.contains(absent),
            "flag-off instructions must not contain instance guidance {absent:?}:\n{ordinary}"
        );
    }
    assert!(ordinary.contains("delegate --to <role-name>"));
    assert!(ordinary.contains("starts fresh for every task"));

    orchestration.on_demand = true;
    let context =
        dot_agent_deck::orchestrator_context::build_orchestrator_context(&orchestration, false);
    let lower = context.to_lowercase();
    let bin = dot_agent_deck::platform::paths::binary_name();
    let checks = [
        (
            "new instance names",
            context.contains("<role>-N") && lower.contains("new instance"),
        ),
        (
            "named follow-up",
            context.contains("delegate --to <role>-N"),
        ),
        (
            "list command",
            context.contains(&format!("{bin} instance list")),
        ),
        (
            "close command",
            context.contains(&format!("{bin} instance close <name>")),
        ),
        (
            "orchestrator owns closing",
            lower.lines().any(|line| {
                line.contains("only") && line.contains("orchestrator") && line.contains("close")
            }) && lower.contains("no longer need"),
        ),
        (
            "shared worktree",
            lower.lines().any(|line| {
                line.contains("share")
                    && line.contains("orchestration")
                    && line.contains("worktree")
            }),
        ),
        (
            "separate worktrees for overlapping edits",
            lower.contains("separate worktrees") && lower.contains("same files"),
        ),
    ];
    let missing: Vec<_> = checks
        .into_iter()
        .filter_map(|(name, present)| (!present).then_some(name))
        .collect();
    assert!(
        missing.is_empty(),
        "on-demand orchestrator instructions are missing {missing:?}:\n{context}"
    );
    assert!(
        !context.contains("starts fresh for every task"),
        "on-demand instructions must not promise that named follow-ups replace the agent:\n{context}"
    );
}
