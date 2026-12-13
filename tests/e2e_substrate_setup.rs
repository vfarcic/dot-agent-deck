#![cfg(all(feature = "e2e", unix))]

//! Synthetic setup entry points against a sandboxed daemon and real TUI.

dot_agent_deck_test_harness::link!();

use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, StartAgentOptions};
use serde_json::{Value, json};
use spec::spec;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn settings(deck: &common::TuiDeck) -> Value {
    let output = deck.run_deck_cli(deck.workdir(), &["substrate", "show", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn open_new_agent(deck: &common::TuiDeck) {
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
}

/// Scenario: On a deck with no Substrate settings, open New agent and choose Set up Substrate. The real TUI offers the guide and opens its Cluster step without starting any agent.
#[spec("substrate/setup/001")]
#[test]
fn setup_001_new_agent_opens_the_substrate_guide_on_an_empty_deck() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 55)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let initial = settings(&deck);
    assert!(
        initial["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["required"] == true)
            .all(|e| e["source"] == "unset"),
        "control: this deck has no required settings: {initial}"
    );
    open_new_agent(&deck);
    deck.wait_for_string("Set up Substrate");
    // Mode -> Name -> Command -> Run in; the form's existing tab order.
    deck.send_keys(b"\t\t\t\x1b[C\r");
    deck.wait_until_grid("the guide opens at Cluster", |grid| {
        grid.contains("Set up Substrate") && grid.contains("Cluster") && grid.contains("kubeconfig")
    });
    assert!(common::agent_records_on(deck.attach_socket_path()).is_empty());
}

/// Scenario: Read New agent options from an unconfigured daemon, save an address, then complete the required settings one at a time. The daemon reports setup as unfinished until it can offer Substrate, and reports the saved default in that offer.
#[spec("substrate/setup/007")]
#[test]
fn setup_007_the_daemon_reports_progress_and_keeps_each_saved_step() {
    let fixture = common::harness_tempdir().unwrap();
    let report_path = fixture.path().join("connection-report.json");
    let reports: Value =
        serde_json::from_str(include_str!("fixtures/substrate-check-reports.json")).unwrap();
    std::fs::write(
        &report_path,
        serde_json::to_vec(&reports["router-pass"]).unwrap(),
    )
    .unwrap();
    let deck = common::TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_TEST_SUBSTRATE_REPORT",
            report_path.to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let rt = runtime();
    let client = DaemonClient::new(deck.attach_socket_path().into());
    let options = || {
        let GatedQuery::Answered(options) = rt.block_on(client.new_agent_options()).unwrap() else {
            panic!("the current daemon must serve New agent options")
        };
        serde_json::to_value(options).unwrap()
    };
    let empty = options();
    assert!(
        !empty["substrate_setup"].is_null(),
        "an unconfigured capable daemon must offer setup: {empty}"
    );
    assert!(empty["substrate"].is_null(), "{empty}");
    for (key, value) in [
        ("control_api", "api.example.test:443"),
        ("router", "router.example.test:443"),
        (
            "image",
            "registry.example.test/agent@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ),
        ("default_runs_in", "substrate"),
    ] {
        let saved = deck.run_deck_cli(deck.workdir(), &["substrate", "set", key, value]);
        assert!(saved.status.success(), "save {key}: {saved:?}");
        let shown = settings(&deck);
        assert!(
            shown["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["key"] == key && e["value"] == value),
            "each completed step is already saved: {shown}"
        );
        if key == "control_api" {
            assert!(
                !options()["substrate_setup"].is_null(),
                "partial setup still offers the guide"
            );
        }
    }
    let complete = options();
    assert!(
        complete["substrate_setup"].is_null(),
        "complete settings need no setup offer: {complete}"
    );
    assert_eq!(
        complete["substrate"]["default_runs_in"], "substrate",
        "{complete}"
    );
    let checked = deck.run_deck_cli(deck.workdir(), &["substrate", "test", "--json"]);
    assert!(
        checked.status.success(),
        "the synthetic cluster check passes: {checked:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&checked.stdout).unwrap()["ok"],
        true
    );
    open_new_agent(&deck);
    deck.wait_until_grid("New agent preselects the saved deck default", |grid| {
        grid.lines().any(|line| {
            line.contains("Run in:")
                && line.contains("Substrate")
                && line.contains("(this deck's default)")
        })
    });
}

/// Scenario: A shell stand-in runs substrate setup from a real sandboxed agent pane. It refuses with the same person-only explanation as substrate set and leaves the daemon's settings unchanged.
#[spec("substrate/setup/008")]
#[test]
fn setup_008_an_agent_cannot_run_the_persons_setup_guide() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let before = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    assert!(before.status.success(), "control: {before:?}");
    let transcript = daemon.home.join("setup-refusals.txt");
    let done = daemon.home.join("setup-refusals.done");
    let script = format!(
        "{{ \"$DOT_AGENT_DECK_EXE\" substrate set router router.test:443; printf '\\nSET_EXIT=%s\\n' \"$?\"; \"$DOT_AGENT_DECK_EXE\" substrate setup; printf '\\nSETUP_EXIT=%s\\n' \"$?\"; }} > {} 2>&1; touch {}; exec cat",
        shlex::try_quote(&transcript.to_string_lossy()).unwrap(),
        shlex::try_quote(&done.to_string_lossy()).unwrap()
    );
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let agent = rt
        .block_on(client.start_agent(StartAgentOptions {
            command: Some(script),
            cwd: Some(daemon.home.to_string_lossy().into()),
            agent_type: Some(dot_agent_deck::event::AgentType::Pi),
            env: vec![(
                "DOT_AGENT_DECK_PANE_ID".into(),
                "setup-refusal-agent".into(),
            )],
            ..Default::default()
        }))
        .unwrap();
    assert!(common::wait_for_path(
        &done,
        std::time::Duration::from_secs(30)
    ));
    let output = std::fs::read_to_string(transcript).unwrap();
    let (control_message, message) = output
        .split_once("SET_EXIT=")
        .expect("the control command ran");
    assert!(
        control_message.contains("left to the person"),
        "control: substrate set must use the person-only gate: {output}"
    );
    assert!(
        !message.contains("SETUP_EXIT=0"),
        "an agent cannot run setup: {output}"
    );
    assert!(
        message.contains("person") && !message.contains("unrecognized subcommand"),
        "setup must enforce the existing person-only refusal, not fail argument parsing: {message}; set says: {control_message}"
    );
    let after = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&before.stdout).unwrap(),
        serde_json::from_slice::<Value>(&after.stdout).unwrap()
    );
    rt.block_on(client.stop_agent(&agent)).unwrap();
}

/// Scenario: Choose Substrate as the deck's default, then start a plain agent without specifying a placement. It prints from the direct host's HOME rather than the daemon's HOME; explicitly choosing Local and starting an orchestration role with no runs_in each keep their agents on this machine.
#[spec("substrate/setup/009")]
#[test]
fn setup_009_an_unspecified_start_uses_the_deck_default() {
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")],
    );
    let saved = daemon.run_deck_cli(
        &daemon.home,
        &["substrate", "set", "default_runs_in", "substrate"],
    );
    assert!(
        saved.status.success(),
        "the person can set default_runs_in: {saved:?}"
    );
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    for (pane, runs_in, remote) in [
        ("setup-default", None, true),
        (
            "setup-local",
            Some(dot_agent_deck::daemon_protocol::RunsIn::Local),
            false,
        ),
    ] {
        let output = daemon.home.join(format!("{pane}.seen"));
        let command = format!(
            "printf '%s' \"$HOME\" > {}; exec cat",
            shlex::try_quote(&output.to_string_lossy()).unwrap()
        );
        let options = StartAgentOptions {
            command: Some(command),
            cwd: Some(daemon.home.to_string_lossy().into()),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.into())],
            ..Default::default()
        };
        let agent = match runs_in {
            None => rt.block_on(client.start_agent(options)).unwrap(),
            Some(place) => match rt
                .block_on(client.start_placed_form_agent(options, place))
                .unwrap()
            {
                GatedQuery::Answered(start) => start.agent_id,
                GatedQuery::Unsupported => panic!("the current daemon supports placement"),
            },
        };
        assert!(
            common::wait_for_path(&output, std::time::Duration::from_secs(30)),
            "the shell started and reported its HOME"
        );
        let home = std::fs::read_to_string(&output).unwrap();
        assert_eq!(
            home != daemon.home.to_string_lossy(),
            remote,
            "{pane} ran in {home}"
        );
        rt.block_on(client.stop_agent(&agent)).unwrap();
    }
    let output = daemon.home.join("setup-role.seen");
    let command = format!(
        "printf '%s' \"$HOME\" > {}; exec cat",
        shlex::try_quote(&output.to_string_lossy()).unwrap()
    );
    std::fs::write(
        daemon.home.join(".dot-agent-deck.toml"),
        format!(
            "[[orchestrations]]\nname='setup-team'\n[[orchestrations.roles]]\nname='orchestrator'\nstart=true\ncommand={}\n",
            toml::Value::String(command.clone())
        ),
    ).unwrap();
    daemon.approve_project_trust(&daemon.home);
    let membership = serde_json::from_value(json!({
        "kind":"orchestration", "name":"setup-team", "role_index":0,
        "role_name":"orchestrator", "is_start_role":true,
        "orchestration_id":"setup-role-instance", "orchestration_cwd":daemon.home
    }))
    .unwrap();
    let agent = rt
        .block_on(client.start_agent(StartAgentOptions {
            command: Some(command),
            cwd: Some(daemon.home.to_string_lossy().into()),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "setup-role".into())],
            tab_membership: Some(membership),
            ..Default::default()
        }))
        .unwrap();
    assert!(common::wait_for_path(
        &output,
        std::time::Duration::from_secs(30)
    ));
    assert_eq!(
        std::fs::read_to_string(output).unwrap(),
        daemon.home.to_string_lossy(),
        "the deck default must not move an orchestration role with no runs_in"
    );
    rt.block_on(client.stop_agent(&agent)).unwrap();
}
