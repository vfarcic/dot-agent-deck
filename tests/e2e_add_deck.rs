#![cfg(feature = "e2e")]
#![cfg(unix)]

//! Synthetic add-deck entry points; every daemon and agent is sandboxed.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_view.rs"]
mod inbox_view;
#[path = "support/inbox_route.rs"]
mod route;

use std::time::Duration;

use serde_json::json;
use spec::spec;

/// Scenario: Open New Agent in the real TUI, cycle Mode to add a deck, and submit a synthetic agent command. Its dashboard card appears and its attached pane fetches and renders the briefing for installing a remote deck.
#[spec("prompt/new-pane/021")]
#[test]
fn new_pane_021_add_deck_starts_a_briefed_dashboard_agent() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_DOORBELL_TICK_MS", "25")
        .with_env("PATH", "/usr/bin:/bin")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let command = route::command(deck.workdir());
    deck.send_keys(b"\x0e ");
    deck.wait_for_string("No mode");
    assert!(
        deck.wait_for_grid_string_within("[add a deck]", Duration::from_secs(5)),
        "New Agent must offer add a deck beside schedule and dispatcher; grid:\n{}",
        deck.snapshot_grid()
    );
    // The Mode field is focused when this dialog opens; right saturates at
    // the final built-in mode, following dispatcher.
    deck.send_keys(b"\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C");
    deck.send_keys(b"\r\r");
    deck.send_keys(&[0x7f; 128]);
    deck.send_keys(command.as_bytes());
    deck.send_keys(b"\r");

    assert!(
        deck.wait_for_grid_string_within("dot-agent-deck —", common::load_scaled(inbox::WAIT)),
        "add a deck must open as a dashboard card; grid:\n{}",
        deck.snapshot_grid()
    );
    let pane = route::first_pane(&deck);
    let messages = route::count(&deck, &pane, 1);
    let id = messages[0]["id"].as_str().expect("seed message id");
    assert!(
        inbox_view::text(deck.attach_socket_path(), &pane.id).contains(" remote add "),
        "the add-deck pane must receive the remote add briefing"
    );
    route::fetch_enable(&pane);
    route::client_event(&deck, &pane, "idle", "live");
    let fetches = pane.capture.with_extension("fetches");
    assert!(
        common::wait_until(common::load_scaled(inbox::WAIT), || {
            std::fs::read_to_string(&fetches).is_ok_and(|text| text.contains(" remote add "))
        }),
        "the stand-in must fetch the add-deck briefing in its pane; grid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        deck.wait_for_grid_string_within(
            &format!("[end of dot-agent-deck message {id}]"),
            common::load_scaled(inbox::WAIT)
        ),
        "the fetched briefing must render in the attached dashboard pane; grid:\n{}",
        deck.snapshot_grid()
    );
    route::count(&deck, &pane, 1);
}

/// Scenario: With a sandbox daemon running, run remote setup with an explicit stand-in command from a directory outside HOME. A single add-deck pane starts in HOME, receives its briefing, and the CLI tells the user where the agent is.
#[spec("remote/setup/001")]
#[test]
fn remote_setup_001_starts_a_local_briefed_agent_in_home() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let outside = common::harness_tempdir().expect("setup invocation directory");
    let command = route::command(&daemon.home);
    let output = daemon.run_deck_cli(outside.path(), &["remote", "setup", "--command", &command]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "remote setup must start a local agent; status={} stdout={stdout} stderr={stderr}",
        output.status
    );
    assert!(
        stdout.to_lowercase().contains("agent")
            && stdout.to_lowercase().contains("start")
            && (stdout.to_lowercase().contains("pane")
                || stdout.to_lowercase().contains("dashboard")),
        "remote setup must tell the user the agent started and where to find it: {stdout}"
    );
    let records = daemon.agent_records();
    assert_eq!(records.len(), 1, "setup must create one local pane");
    let record = &records[0];
    let value = serde_json::to_value(record).expect("serialize agent record");
    assert_eq!(
        value["authoring_kind"], "add-deck",
        "setup must create an add-deck agent: {value}"
    );
    assert_eq!(
        record.cwd.as_deref(),
        daemon.home.to_str(),
        "setup runs where the user's ssh configuration lives"
    );
    let pane_id = record.pane_id_env.as_deref().expect("setup pane identity");
    assert!(
        inbox_view::wait_for(
            &daemon.attach_socket,
            pane_id,
            " remote add ",
            common::load_scaled(inbox::WAIT)
        ),
        "setup pane must receive the remote add briefing"
    );
    assert_eq!(
        inbox_view::messages(&daemon.attach_socket, pane_id).len(),
        1
    );
}

/// Scenario: Run remote setup in an isolated HOME with no daemon listening. The CLI fails and explains that a daemon must be running instead of reporting that an agent started.
#[spec("remote/setup/002")]
#[test]
fn remote_setup_002_explains_that_the_local_daemon_is_missing() {
    let fixture = common::harness_tempdir().expect("no-daemon setup fixture");
    let output = std::process::Command::new(common::contained_deck_binary())
        .args(["remote", "setup", "--command", "/bin/cat"])
        .env_clear()
        .env("HOME", fixture.path())
        .env("PATH", "/usr/bin:/bin")
        .env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            fixture.path().join("absent.sock"),
        )
        .env(
            "DOT_AGENT_DECK_SOCKET",
            fixture.path().join("absent-hook.sock"),
        )
        .env("DOT_AGENT_DECK_STATE_DIR", fixture.path().join("state"))
        .env("DOT_AGENT_DECK_CONFIG", fixture.path().join("absent.toml"))
        .envs(common::config_containment_env())
        .current_dir(fixture.path())
        .output()
        .expect("run setup without a daemon");
    assert!(
        !output.status.success(),
        "setup cannot start without the local daemon"
    );
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .to_lowercase();
    assert!(
        message.contains("daemon")
            && (message.contains("not running")
                || message.contains("no daemon")
                || message.contains("start")
                || message.contains("connect")),
        "missing-daemon setup must explain how to reach a running daemon: {message}"
    );
}

/// Scenario: Query New Agent options with a stubbed HOME containing Claude configuration and a PATH holding fake Codex and Pi executables. The reply lists those installed agents by registry name; a clean HOME and empty agent PATH omit the optional field.
#[spec("newagent/installed/001")]
#[test]
fn newagent_installed_001_reports_detected_agents_and_omits_an_empty_list() {
    use std::os::unix::fs::PermissionsExt;
    for installed in [true, false] {
        let fixture = common::harness_tempdir().expect("installed-agent fixture");
        let home = fixture.path().join("home");
        let bin = fixture.path().join("bin");
        let xdg = home.join(".config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        if installed {
            std::fs::create_dir(home.join(".claude")).unwrap();
            for name in ["codex", "pi"] {
                let path = bin.join(name);
                std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let home_text = home.to_str().unwrap();
        let bin_text = bin.to_str().unwrap();
        let xdg_text = xdg.to_str().unwrap();
        let daemon = common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[
                ("HOME", home_text),
                ("PATH", bin_text),
                ("XDG_CONFIG_HOME", xdg_text),
                // Keep the stub PATH: a real login shell could replace it
                // from the host's system-wide startup files.
                ("SHELL", ""),
            ],
        );
        let reply = inbox::attach(&daemon, json!({"op":"new-agent-options"}));
        assert_eq!(reply["ok"], true, "options query: {reply}");
        let options = &reply["new_agent_options"];
        if installed {
            let mut actual: Vec<String> = options["installed_agents"]
                .as_array()
                .unwrap_or_else(|| {
                    panic!(
                        "NewAgentOptions must carry installed_agents for detected agents: {reply}"
                    )
                })
                .iter()
                .map(|name| name.as_str().expect("registry name").to_string())
                .collect();
            actual.sort();
            assert_eq!(
                actual,
                ["claude", "codex", "pi"],
                "installed agents must match the stub HOME and PATH"
            );
        } else {
            assert!(
                options.get("installed_agents").is_none(),
                "empty installed_agents must be omitted for additive compatibility: {reply}"
            );
        }
    }
}
