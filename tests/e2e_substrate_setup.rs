#![cfg(all(feature = "e2e", unix))]

//! Synthetic setup entry points against a sandboxed daemon and real TUI.

dot_agent_deck_test_harness::link!();

#[allow(dead_code)]
#[path = "support/substrate_kind.rs"]
mod substrate_kind;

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

/// Scenario: Choose Substrate as the deck's default, then start agents over the daemon's socket. A plain start that names no place still prints the daemon's HOME, as it did before the setting existed; only the New agent form's explicit Substrate choice prints the direct host's HOME, while an explicit Local choice and an orchestration role with no runs_in stay on this machine.
#[spec("substrate/setup/009")]
#[test]
fn setup_009_an_unspecified_start_stays_local_whatever_the_deck_default() {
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
        ("setup-default", None, false),
        (
            "setup-local",
            Some(dot_agent_deck::daemon_protocol::RunsIn::Local),
            false,
        ),
        (
            "setup-substrate",
            Some(dot_agent_deck::daemon_protocol::RunsIn::Substrate),
            true,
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

/// The value `key` holds in the deck's settings, as `substrate show` reads it.
fn saved_value(settings: &Value, key: &str) -> Option<String> {
    settings["entries"]
        .as_array()?
        .iter()
        .find(|e| e["key"] == key && e["source"] == "set")
        .and_then(|e| e["value"].as_str())
        .map(str::to_string)
}

/// Wait until the TUI says `key` is saved, which it does once the daemon
/// answered the save, then read it back: a key pressed while a save is on its
/// way is ignored.
fn wait_saved(deck: &common::TuiDeck, key: &str, value: &str) {
    deck.wait_for_string(&format!("Saved {key}."));
    let shown = settings(deck);
    assert_eq!(
        saved_value(&shown, key).as_deref(),
        Some(value),
        "{shown}\ngrid:\n{}",
        deck.snapshot_grid()
    );
}

const SETUP_IMAGE: &str = "registry.example.test/agent@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// Scenario: On a deck with no Substrate settings, open New agent, choose Set up Substrate and walk the whole guide with the keyboard: type the kubeconfig and context on Cluster, the control API and router on Addresses, keep the atespace's default, type the image, skip the optional credentials, choose Substrate with the right arrow, then test the connection (a synthetic passing check) and press Enter to finish. Each answer is saved as it is given, and New agent comes back with Run in on Substrate, marked as this deck's default, with no agent started.
#[spec("substrate/setup/011")]
#[test]
fn setup_011_the_tui_guide_saves_each_step_and_finishes_back_in_new_agent() {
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
        .with_pty_size(200, 55)
        .with_env(
            "DOT_AGENT_DECK_TEST_SUBSTRATE_REPORT",
            report_path.to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    open_new_agent(&deck);
    deck.wait_for_string("Set up Substrate");
    deck.send_keys(b"\t\t\t\x1b[C\r");
    deck.wait_for_string("Step 1 of 7");

    // Cluster: kubeconfig is the first row, context the second.
    let edit = |deck: &common::TuiDeck, key: &str, value: &str| {
        deck.send_keys(b"\r");
        deck.send_keys(value.as_bytes());
        deck.send_keys(b"\r");
        wait_saved(deck, key, value);
    };
    edit(&deck, "kubeconfig", "/home/dev/.kube/setup-011");
    deck.send_keys(b"\x1b[B");
    edit(&deck, "context", "setup-011");

    deck.send_keys(b"\t");
    deck.wait_for_string("Step 2 of 7");
    // No cluster answers that kubeconfig: the guide says so and the
    // addresses are typed.
    deck.wait_for_string("could not look in the cluster");
    edit(&deck, "control_api", "api.example.test:443");
    deck.send_keys(b"\x1b[B");
    edit(&deck, "router", "router.example.test:443");

    deck.send_keys(b"\t");
    deck.wait_for_string("Step 3 of 7");
    deck.send_keys(b"\t");
    deck.wait_for_string("Step 4 of 7");
    edit(&deck, "image", SETUP_IMAGE);
    deck.send_keys(b"\t");
    deck.wait_for_string("Step 5 of 7");
    deck.send_keys(b"\t");
    deck.wait_for_string("Step 6 of 7");
    deck.wait_for_string("New agent starts them on:");
    deck.send_keys(b"\x1b[C");
    wait_saved(&deck, "default_runs_in", "substrate");

    deck.send_keys(b"\t");
    deck.wait_for_string("Step 7 of 7");
    deck.send_keys(b"\r");
    deck.wait_for_string("The deck can reach Substrate.");
    deck.send_keys(b"\r");
    deck.wait_until_grid(
        "New agent comes back on Substrate, the deck's default",
        |grid| {
            !grid.contains("Step 7 of 7")
                && grid.lines().any(|line| {
                    line.contains("Run in:")
                        && line.contains("[Substrate]")
                        && line.contains("(this deck's default)")
                })
        },
    );
    let shown = settings(&deck);
    assert_eq!(
        saved_value(&shown, "atespace"),
        None,
        "a default is not pinned: {shown}"
    );
    assert!(common::agent_records_on(deck.attach_socket_path()).is_empty());
}

/// Scenario: Run the CLI's setup guide against a sandboxed daemon with answers typed on its input: a kubeconfig and a context, the two addresses, Enter to keep the atespace's default, an image, subscription for how Claude Code signs in and a token Secret's name, Enter past each other credential (the Anthropic key's prompt saying it serves OpenCode only), substrate as the default placement, and Y to test (a synthetic passing check). Every answer is saved, the default is not pinned, and the guide prints the passing check. A second run that ends its input at the first prompt stops and keeps what was saved.
#[spec("substrate/setup/012")]
#[test]
fn setup_012_the_cli_guide_saves_each_answer_and_tests_the_connection() {
    let fixture = common::harness_tempdir().unwrap();
    let report_path = fixture.path().join("connection-report.json");
    let reports: Value =
        serde_json::from_str(include_str!("fixtures/substrate-check-reports.json")).unwrap();
    std::fs::write(
        &report_path,
        serde_json::to_vec(&reports["router-pass"]).unwrap(),
    )
    .unwrap();
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[(
            "DOT_AGENT_DECK_TEST_SUBSTRATE_REPORT",
            &report_path.to_string_lossy(),
        )],
    );
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    // kubeconfig, context, token_file; control_api, router; atespace; image;
    // Claude Code's sign-in first (PRD #2662 MD1), then, on a subscription,
    // its token Secret, then the four other credential keys; default_runs_in;
    // test.
    let answers = format!(
        "/home/dev/.kube/setup-012\nsetup-012\n\napi.example.test:443\nrouter.example.test:443\n\n{SETUP_IMAGE}\nsubscription\ndad-secrets/claude/token\n\n\n\n\nsubstrate\ny\n"
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = rt.block_on(dot_agent_deck::substrate::cli::run_setup(
        &client,
        &mut std::io::Cursor::new(answers.into_bytes()),
        &mut out,
        &mut err,
    ));
    let (out, err) = (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    );
    assert_eq!(code, 0, "stdout:\n{out}\nstderr:\n{err}");
    for step in [
        "Step 1 of 7: Cluster",
        "Step 2 of 7: Addresses",
        "Step 6 of 7: Where agents run",
        "Step 7 of 7: Test connection",
        "The deck can reach Substrate.",
    ] {
        assert!(out.contains(step), "{step:?} missing:\n{out}");
    }
    let shown = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    for (key, value) in [
        ("kubeconfig", "/home/dev/.kube/setup-012"),
        ("context", "setup-012"),
        ("control_api", "api.example.test:443"),
        ("router", "router.example.test:443"),
        ("image", SETUP_IMAGE),
        ("claude_sign_in", "subscription"),
        ("claude_token_secret", "dad-secrets/claude/token"),
        ("default_runs_in", "substrate"),
    ] {
        assert_eq!(saved_value(&shown, key).as_deref(), Some(value), "{shown}");
    }
    assert!(
        out.contains("Claude Code signs in with, claude_sign_in (api_key or subscription) [api_key, default]:"),
        "the sign-in is asked first on Credentials:\n{out}"
    );
    // MD1 fix round 1 (L1): the note the TUI and the desktop show on a subscription.
    assert!(
        out.contains("  anthropic_key_secret (with Subscription, for OpenCode only):"),
        "the Anthropic key is asked for OpenCode only on a subscription:\n{out}"
    );
    assert_eq!(saved_value(&shown, "atespace"), None, "{shown}");

    // End of input at the first prompt: stopped, nothing lost.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = rt.block_on(dot_agent_deck::substrate::cli::run_setup(
        &client,
        &mut std::io::Cursor::new(Vec::new()),
        &mut out,
        &mut err,
    ));
    let out = String::from_utf8_lossy(&out);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("Stopped. What was saved stays"), "{out}");
    let again = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&again.stdout).unwrap(),
        shown
    );
}

/// Scenario: Run the CLI's setup guide against a sandboxed daemon whose saved kubeconfig names a context carrying a synthetic OSC 52 clipboard sequence, pressing Enter to keep it and then typing a second kubeconfig on a second run. The hostile context never reaches the terminal, raw or escaped: the guide says one context is not shown, and the contexts are listed again, from the kubeconfig typed at the first prompt, before the context prompt. A third run puts the hostile kubeconfig back and presses Enter through every prompt and the connection check, whose report refuses the current-context without naming it. A last run types a kubeconfig whose two contexts differ only by a direction character, the odd one current: the guide does not offer it, says one context is not shown, and saves no context.
#[spec("substrate/setup/019")]
#[test]
fn setup_019_the_cli_guide_never_shows_an_unusable_context_and_rereads_a_typed_kubeconfig() {
    let fixture = common::harness_tempdir().unwrap();
    // `name` is a YAML double-quoted scalar's body.
    let kubeconfig = |name: &str| {
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: \"{name}\"\ncontexts:\n- name: \"{name}\"\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster: {{server: 'https://127.0.0.1:1'}}\nusers:\n- name: u\n  user: {{token: t}}\n",
        )
    };
    // A harmless clipboard sentinel: OSC 52 writing base64 "DEADBEEF-ONLY",
    // as YAML's `\e` (ESC) and `\a` (BEL) escapes.
    let hostile = fixture.path().join("hostile.yaml");
    std::fs::write(
        &hostile,
        kubeconfig("evil\\e]52;c;REVBREJFRUYtT05MWQ==\\actx"),
    )
    .unwrap();
    let typed = fixture.path().join("typed.yaml");
    std::fs::write(&typed, kubeconfig("typed-ctx")).unwrap();
    let daemon = common::spawn_daemon_serve(None, "0");
    let saved = daemon.run_deck_cli(
        &daemon.home,
        &["substrate", "set", "kubeconfig", &hostile.to_string_lossy()],
    );
    assert!(saved.status.success(), "{saved:?}");
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let run = |answers: String| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = rt.block_on(dot_agent_deck::substrate::cli::run_setup(
            &client,
            &mut std::io::Cursor::new(answers.into_bytes()),
            &mut out,
            &mut err,
        ));
        (
            code,
            String::from_utf8_lossy(&out).into_owned(),
            String::from_utf8_lossy(&err).into_owned(),
        )
    };
    // Enter keeps the saved kubeconfig; the input ends at the context prompt.
    let (code, out, err) = run("\n".into());
    assert_eq!(code, 0, "stdout:\n{out:?}\nstderr:\n{err:?}");
    assert!(
        !out.contains('\u{1b}') && !out.contains('\u{7}') && !err.contains('\u{1b}'),
        "a context name reached the terminal as raw control bytes:\n{out:?}"
    );
    // MD1 fix round 4 (audit A4-1): a context the deck cannot use is
    // counted, never named, not even escaped.
    assert!(
        out.contains("1 context in the kubeconfig cannot be used"),
        "the guide says a context is not shown:\n{out:?}"
    );
    assert!(
        !out.contains("evil") && !out.contains("REVBREJF"),
        "the context is named:\n{out:?}"
    );

    // A kubeconfig typed at the first prompt is the one the context
    // prompt proposes from.
    let (code, out, err) = run(format!("{}\n", typed.display()));
    assert_eq!(code, 0, "stdout:\n{out:?}\nstderr:\n{err:?}");
    let after = out
        .split_once("Saved kubeconfig.")
        .map(|(_, after)| after)
        .unwrap_or_else(|| panic!("the typed kubeconfig was saved:\n{out:?}"));
    let listed = after
        .split_once("  context ")
        .map(|(listed, _)| listed)
        .unwrap_or_else(|| panic!("the context prompt follows:\n{out:?}"));
    assert!(
        listed.contains("typed.yaml: typed-ctx") && !listed.contains("evil"),
        "the context prompt did not list the typed kubeconfig's contexts:\n{out:?}"
    );

    // Back on the hostile kubeconfig, Enter through every prompt and the
    // connection check: the check's Kubeconfig line refuses the context the
    // kubeconfig makes current, without naming it (fix round 2, A2; MD1 fix
    // round 4, audit A4-1).
    let (_, out, err) = run(format!("{}\n", hostile.display()));
    assert!(out.contains("Saved kubeconfig."), "{out:?}\n{err:?}");
    let (code, out, err) = run("\n".repeat(64));
    assert!(
        out.contains("Kubeconfig:"),
        "the guide did not run the connection check:\nstdout:\n{out:?}\nstderr:\n{err:?}"
    );
    assert_ne!(
        code, 0,
        "the check cannot reach 127.0.0.1:1, so it does not pass:\n{out:?}"
    );
    assert!(
        !out.contains('\u{1b}')
            && !out.contains('\u{7}')
            && !err.contains('\u{1b}')
            && !err.contains('\u{7}'),
        "the connection check printed a context name as raw control bytes:\n{out:?}\n{err:?}"
    );
    assert!(
        out.contains("the context its current-context names is not used"),
        "the check refuses the current-context:\n{out:?}"
    );
    assert!(
        !out.contains("evil") && !out.contains("REVBREJF") && !err.contains("evil"),
        "the check names the context:\n{out:?}\n{err:?}"
    );

    // Two contexts whose names differ by a direction character, the
    // kubeconfig's current one being the odd one (fix round 3, A3-1): the
    // guide does not offer it, says one context is not shown without naming
    // it, and never saves either spelling for the person.
    let twins = fixture.path().join("twins.yaml");
    std::fs::write(
        &twins,
        "apiVersion: v1\nkind: Config\ncurrent-context: \"pr\\u202Eod\"\ncontexts:\n- name: prod\n  context: {cluster: c, user: u}\n- name: \"pr\\u202Eod\"\n  context: {cluster: c, user: u}\nclusters:\n- name: c\n  cluster: {server: 'https://127.0.0.1:1'}\nusers:\n- name: u\n  user: {token: t}\n",
    )
    .unwrap();
    let (code, out, err) = run(format!("{}\n\n", twins.display()));
    assert_eq!(code, 0, "stdout:\n{out:?}\nstderr:\n{err:?}");
    assert!(
        out.contains("1 context in the kubeconfig cannot be used"),
        "the guide says the current context is not offered:\n{out:?}"
    );
    assert!(
        !out.contains('\u{202e}') && !out.contains("pr\\u{202e}od"),
        "{out:?}"
    );
    let shown = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    let context = shown["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["key"] == "context")
        .unwrap();
    assert_ne!(context["source"], "set", "nothing was chosen: {context}");
}

/// Scenario: Give a sandboxed daemon two synthetic kubeconfigs, A offering a1 and B offering b1, and its own kubeconfig in its HOME offering f1, with A and a1 saved. Ask it to save b1 with A, and a1 with B: it refuses both and saves nothing. Saved as a pair, B and b1 land together; an emptied kubeconfig field lists the daemon's own kubeconfig, not the one still saved. Then the CLI guide is given A at its first prompt while B and b1 are saved: it says the saved context was cleared with the new kubeconfig, lists A's a1, and Enter leaves the context following A's current-context, a1. A kubeconfig the daemon cannot read lists no contexts, so a context saved with it is not refused. Last, a kubeconfig saved with no context keeps the saved context only when it is the saved path as stored, not a shorter path that reads the same in the desktop app.
#[spec("substrate/setup/024")]
#[test]
fn setup_024_the_daemon_saves_a_kubeconfig_and_its_context_as_one_choice() {
    use dot_agent_deck::substrate::{SaveFailure, save_cluster_within};
    let fixture = common::harness_tempdir().unwrap();
    let kubeconfig = |name: &str| {
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: {name}\ncontexts:\n- name: {name}\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster: {{server: 'https://127.0.0.1:1'}}\nusers:\n- name: u\n  user: {{token: t}}\n",
        )
    };
    let a = fixture.path().join("a.yaml");
    std::fs::write(&a, kubeconfig("a1")).unwrap();
    let b = fixture.path().join("b.yaml");
    std::fs::write(&b, kubeconfig("b1")).unwrap();
    let (a, b) = (
        a.to_string_lossy().into_owned(),
        b.to_string_lossy().into_owned(),
    );
    let daemon = common::spawn_daemon_serve(None, "0");
    std::fs::create_dir_all(daemon.home.join(".kube")).unwrap();
    std::fs::write(daemon.home.join(".kube/config"), kubeconfig("f1")).unwrap();
    for (key, value) in [("kubeconfig", a.as_str()), ("context", "a1")] {
        let set = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, value]);
        assert!(set.status.success(), "set {key}: {set:?}");
    }
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let limit = std::time::Duration::from_secs(15);
    let saved = |key: &str| {
        let GatedQuery::Answered(view) = rt.block_on(client.substrate_settings()).unwrap() else {
            panic!("the current daemon answers its settings")
        };
        view.entry(key).and_then(|entry| entry.value.clone())
    };
    for (kubeconfig, context) in [(None, "b1"), (Some(b.as_str()), "a1")] {
        match rt.block_on(save_cluster_within(&client, kubeconfig, context, limit)) {
            Err(SaveFailure::Refused(why)) => assert!(why.contains("is not one"), "{why}"),
            other => panic!("{kubeconfig:?} with {context} must be refused: {other:?}"),
        }
        assert_eq!(saved("kubeconfig").as_deref(), Some(a.as_str()));
        assert_eq!(saved("context").as_deref(), Some("a1"));
    }
    let GatedQuery::Answered(view) = rt
        .block_on(save_cluster_within(&client, Some(&b), "b1", limit))
        .unwrap()
    else {
        panic!("the current daemon saves the pair")
    };
    assert_eq!(
        view.entry("kubeconfig").and_then(|e| e.value.as_deref()),
        Some(b.as_str())
    );
    assert_eq!(
        view.entry("context").and_then(|e| e.value.as_deref()),
        Some("b1")
    );
    // An emptied field: the daemon's own kubeconfig, not the one still saved.
    let GatedQuery::Answered(own) = rt.block_on(client.list_kube_contexts(Some(""))).unwrap()
    else {
        panic!("the current daemon lists contexts")
    };
    assert_eq!(own.contexts, ["f1"], "{own:?}");
    let GatedQuery::Answered(kept) = rt.block_on(client.list_kube_contexts(None)).unwrap() else {
        panic!("the current daemon lists contexts")
    };
    assert_eq!(kept.contexts, ["b1"], "{kept:?}");

    // The CLI guide: another kubeconfig clears the saved context with it.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = rt.block_on(dot_agent_deck::substrate::cli::run_setup(
        &client,
        &mut std::io::Cursor::new(format!("{a}\n\n").into_bytes()),
        &mut out,
        &mut err,
    ));
    let (out, err) = (String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
    assert_eq!(code, 0, "stdout:\n{out}\nstderr:\n{err}");
    assert!(
        out.contains(dot_agent_deck::substrate::CONTEXT_CLEARED),
        "{out}"
    );
    // Cleared, the context follows A's current-context, a1: Enter keeps that.
    assert!(out.contains("a.yaml: a1 (current: a1)"), "{out}");
    assert!(out.contains("context [decided when connecting]"), "{out}");
    assert_eq!(saved("kubeconfig").as_deref(), Some(a.as_str()));
    assert_eq!(saved("context"), None);
    // A kubeconfig the daemon cannot read lists no contexts to judge one
    // against: the pair is saved, and the connection check names the file.
    let missing = fixture.path().join("missing.yaml");
    let missing = missing.to_string_lossy();
    let GatedQuery::Answered(view) = rt
        .block_on(save_cluster_within(&client, Some(&missing), "m1", limit))
        .unwrap()
    else {
        panic!("the current daemon saves the pair")
    };
    assert_eq!(
        view.entry("context").and_then(|e| e.value.as_deref()),
        Some("m1")
    );

    // A kubeconfig typed with no context (fix round 7, A7-1): the saved
    // context goes with it only when it is the saved kubeconfig as stored.
    // The desktop shows a value cut to 2,048 characters, so a saved path
    // longer than that and its first 2,048 characters read the same there.
    let long = format!("{}{}/k.yaml", fixture.path().display(), "/d".repeat(1150));
    let shown: String = long.chars().take(2048).collect();
    assert_ne!(shown, long);
    for typed in [shown.as_str(), long.as_str()] {
        rt.block_on(save_cluster_within(&client, Some(&long), "l1", limit))
            .unwrap();
        let GatedQuery::Answered(view) = rt
            .block_on(dot_agent_deck::substrate::save_kubeconfig_keeping_context(
                &client, typed, limit,
            ))
            .unwrap()
        else {
            panic!("the current daemon saves the pair")
        };
        let context = view.entry("context").and_then(|e| e.value.clone());
        if typed == long {
            assert_eq!(
                context.as_deref(),
                Some("l1"),
                "the saved kubeconfig keeps it"
            );
        } else {
            assert_eq!(context, None, "another kubeconfig, shown alike, clears it");
        }
    }
}

/// Scenario: Point a sandboxed daemon's kubeconfig at a user whose exec credential plugin sleeps for a few seconds, then ask the daemon for Substrate's addresses three times at once. The daemon looks up at most two at a time and refuses the third at once, saying a lookup is already running, instead of starting another plugin and another set of blocking reads.
#[spec("substrate/setup/020")]
#[test]
fn setup_020_the_daemon_runs_at_most_two_address_lookups_at_once() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = common::harness_tempdir().unwrap();
    let plugin = fixture.path().join("slow-token.sh");
    std::fs::write(&plugin, "#!/bin/sh\nsleep 6\nexit 1\n").unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let kubeconfig = fixture.path().join("slow.yaml");
    std::fs::write(
        &kubeconfig,
        format!(
            "apiVersion: v1\nkind: Config\ncurrent-context: slow\ncontexts:\n- name: slow\n  context: {{cluster: c, user: u}}\nclusters:\n- name: c\n  cluster: {{server: 'https://127.0.0.1:1'}}\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1beta1\n      command: {}\n",
            plugin.display()
        ),
    )
    .unwrap();
    let daemon = common::spawn_daemon_serve(None, "0");
    for (key, value) in [
        ("kubeconfig", kubeconfig.to_string_lossy().into_owned()),
        ("context", "slow".to_string()),
    ] {
        let saved = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, &value]);
        assert!(saved.status.success(), "{saved:?}");
    }
    let rt = runtime();
    let socket = daemon.attach_socket.clone();
    let answers = rt.block_on(async move {
        let ask = |socket: std::path::PathBuf| async move {
            DaemonClient::new(socket).discover_substrate().await
        };
        tokio::join!(ask(socket.clone()), ask(socket.clone()), ask(socket))
    });
    let answers = [answers.0, answers.1, answers.2];
    let refused: Vec<String> = answers
        .iter()
        .filter_map(|a| a.as_ref().err().map(|e| e.to_string()))
        .collect();
    let answered = answers
        .iter()
        .filter(|a| matches!(a, Ok(GatedQuery::Answered(_))))
        .count();
    assert_eq!(
        (answered, refused.len()),
        (2, 1),
        "two lookups run and the third is refused: {answers:?}"
    );
    assert!(
        refused[0].contains("already looking"),
        "the refusal says why: {refused:?}"
    );
}

/// Scenario: Point an isolated daemon's kubeconfig and context at the developer KinD cluster, then run the CLI's setup guide pressing Enter at both addresses. The deck lists the cluster's context, proposes the control API and router the cluster exposes, saves them when Enter accepts them, and the guide's connection check against the real cluster passes. Prints SKIP without the cluster.
#[spec("substrate/setup/013")]
#[test]
fn setup_013_the_guide_proposes_the_kind_clusters_addresses_and_its_check_passes() {
    let Some(cluster) = substrate_kind::kind_cluster() else {
        assert!(
            !common::require_real_e2e(),
            "UNVERIFIED: no KinD Substrate cluster is configured"
        );
        eprintln!(
            "SKIP: [e2e] no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)"
        );
        return;
    };
    let daemon = common::spawn_daemon_serve(None, "0");
    let kubeconfig = cluster.kubeconfig.to_string_lossy().into_owned();
    for (key, value) in [
        ("kubeconfig", kubeconfig.as_str()),
        ("context", cluster.context.as_str()),
    ] {
        let set = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, value]);
        assert!(set.status.success(), "set {key}: {set:?}");
    }
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let GatedQuery::Answered(contexts) = rt.block_on(client.list_kube_contexts(None)).unwrap()
    else {
        panic!("the current daemon lists contexts")
    };
    assert!(contexts.contexts.contains(&cluster.context), "{contexts:?}");
    let GatedQuery::Answered(found) = rt.block_on(client.discover_substrate()).unwrap() else {
        panic!("the current daemon discovers")
    };
    assert_eq!(
        found.control_api.as_deref(),
        Some(cluster.control_api.as_str()),
        "{found:?}"
    );
    assert_eq!(
        found.router.as_deref(),
        Some(cluster.router.as_str()),
        "{found:?}"
    );

    // Enter keeps the saved kubeconfig and context, takes both proposed
    // addresses; the atespace is the cluster's; the check pulls no image, so
    // a digest-pinned stand-in serves when the cluster has none recorded.
    // Enter keeps Claude Code's sign-in (PRD #2662 MD1) and each credential.
    let image = cluster
        .image
        .clone()
        .unwrap_or_else(|| SETUP_IMAGE.to_string());
    let answers = format!(
        "\n\n\n\n\n{}\n{image}\n\n\n\n\n\nlocal\ny\n",
        cluster.atespace
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = rt.block_on(dot_agent_deck::substrate::cli::run_setup(
        &client,
        &mut std::io::Cursor::new(answers.into_bytes()),
        &mut out,
        &mut err,
    ));
    let (out, err) = (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    );
    assert_eq!(code, 0, "stdout:\n{out}\nstderr:\n{err}");
    assert!(out.contains("The deck can reach Substrate."), "{out}");
    let shown = daemon.run_deck_cli(&daemon.home, &["substrate", "show", "--json"]);
    let shown: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(
        saved_value(&shown, "control_api").as_deref(),
        Some(cluster.control_api.as_str())
    );
    assert_eq!(
        saved_value(&shown, "router").as_deref(),
        Some(cluster.router.as_str())
    );
    assert_eq!(
        saved_value(&shown, "default_runs_in").as_deref(),
        Some("local")
    );
}

/// Scenario: Start the TUI against a daemon that withholds every Substrate capability, standing in for one from before Substrate, and open New agent. Where Run in would be, the form says the daemon is too old for Substrate and should be upgraded, and it offers no Run in.
#[spec("substrate/setup/018")]
#[test]
fn setup_018_new_agent_says_an_old_daemon_is_too_old_for_substrate() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 55)
        .with_env(
            "DOT_AGENT_DECK_E2E_WITHHOLD_CAPABILITIES",
            "substrate-settings,substrate-agents,substrate-role-placement,substrate-network,substrate-work,substrate-setup",
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    open_new_agent(&deck);
    deck.wait_for_string("This deck's daemon is too old for Substrate.");
    deck.wait_for_string("Upgrade it to run agents in Substrate.");
    let grid = deck.snapshot_grid();
    assert!(!grid.contains("Run in:"), "{grid}");
}

/// Scenario: On a deck with no Substrate settings, open the TUI's Substrate connection form with `,`, open its guide with `s` and go to the Credentials step. It asks how Claude Code signs in, with API key chosen and no token row; pressing Right chooses Subscription, which is saved and brings the `claude_token_secret` row, where a Secret's name is typed and saved. Leaving the guide and pressing `t` runs the real connection check, whose Credentials line says the token serves Claude Code on a subscription; going back to API key and testing again says the token is not used.
#[spec("substrate/setup/022")]
#[test]
fn setup_022_the_tui_guide_signs_claude_code_in_with_a_subscription() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(200, 55)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b",");
    deck.wait_for_string("Substrate connection");
    deck.wait_for_string("claude_sign_in");
    deck.send_keys(b"s");
    deck.wait_for_string("Step 1 of 7");
    deck.send_keys(b"\t\t\t\t");
    deck.wait_for_string("Step 5 of 7");
    deck.wait_for_string("Claude Code signs in with:");
    // A row: the key padded into its column (the sign-in's help names it in prose).
    assert!(
        !deck.snapshot_grid().contains("claude_token_secret  "),
        "no token row while Claude Code signs in with an API key:\n{}",
        deck.snapshot_grid()
    );

    deck.send_keys(b"\x1b[C");
    wait_saved(&deck, "claude_sign_in", "subscription");
    deck.wait_for_string("claude_token_secret  ");
    deck.wait_for_string("anthropic_key_secret serves OpenCode only");
    // anthropic_key_secret is the step's first row, the token's the second.
    deck.send_keys(b"\x1b[B\r");
    deck.send_keys(b"dad-secrets/claude/token\r");
    wait_saved(&deck, "claude_token_secret", "dad-secrets/claude/token");

    // Back in the settings form, the real check: no cluster, but its
    // Credentials line is built from the settings alone.
    deck.send_keys(b"\x1b");
    deck.wait_until_grid("the settings form is back", |grid| {
        grid.contains("Substrate connection") && !grid.contains("Step 5 of 7")
    });
    deck.send_keys(b"t");
    deck.wait_until_grid("the check's Credentials line", |grid| {
        grid.contains("serves Claude Code (subscription")
    });

    let out = deck.run_deck_cli(
        deck.workdir(),
        &["substrate", "set", "claude_sign_in", "api_key"],
    );
    assert!(out.status.success(), "{out:?}");
    let out = deck.run_deck_cli(deck.workdir(), &["substrate", "test"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("claude_token_secret (dad-secrets/claude/token) is not used"),
        "{text}"
    );
}
