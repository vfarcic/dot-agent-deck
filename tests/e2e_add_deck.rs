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

use std::io::{Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::json;
use spec::spec;

#[derive(Clone)]
enum SetupPeerMode {
    BusyOptions,
    DropStartReply,
    OlderDaemon(PathBuf),
}

/// A test-owned socket peer. The older-daemon mode transparently relays all
/// traffic except the advertised kinds and rejects the unknown enum variant.
struct SetupPeer {
    fixture: tempfile::TempDir,
    socket: PathBuf,
    requests: Arc<Mutex<Vec<serde_json::Value>>>,
    stopping: Arc<AtomicBool>,
    streams: Arc<Mutex<Vec<UnixStream>>>,
    thread: Option<JoinHandle<()>>,
}

fn read_setup_frame(stream: &mut UnixStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0; 5];
    stream.read_exact(&mut header)?;
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    if length > 16 * 1024 * 1024 {
        return Err(std::io::Error::other("unbounded setup peer frame"));
    }
    let mut payload = vec![0; length];
    stream.read_exact(&mut payload)?;
    Ok((header[0], payload))
}

fn write_setup_frame(stream: &mut UnixStream, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    stream.write_all(&[kind])?;
    stream.write_all(&(payload.len() as u32).to_be_bytes())?;
    stream.write_all(payload)
}

impl SetupPeer {
    fn new(mode: SetupPeerMode) -> Self {
        let fixture = common::harness_tempdir().expect("setup protocol peer fixture");
        let socket = fixture.path().join("peer.sock");
        let listener = UnixListener::bind(&socket).expect("bind setup protocol peer");
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .expect("owner-only setup socket");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&requests);
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopping);
        let streams = Arc::new(Mutex::new(Vec::new()));
        let sockets = Arc::clone(&streams);
        let thread = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            while let Ok((mut client, _)) = listener.accept() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                sockets.lock().unwrap().push(client.try_clone().unwrap());
                let mode = mode.clone();
                let log = Arc::clone(&log);
                let sockets = Arc::clone(&sockets);
                handlers.push(std::thread::spawn(move || {
                    use dot_agent_deck::daemon_protocol::{AttachResponse, KIND_REQ, KIND_RESP, PROTOCOL_VERSION};
                    if let SetupPeerMode::OlderDaemon(upstream) = &mode {
                        let mut server = UnixStream::connect(upstream).expect("connect isolated upstream daemon");
                        sockets.lock().unwrap().push(server.try_clone().unwrap());
                        let mut response_reader = server.try_clone().unwrap();
                        let mut response_writer = client.try_clone().unwrap();
                        let responses = std::thread::spawn(move || {
                            while let Ok((kind, mut payload)) = read_setup_frame(&mut response_reader) {
                                if kind == KIND_RESP {
                                    let mut value: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                                    if let Some(options) = value.get_mut("new_agent_options") {
                                        options["authoring_kinds"] = json!(["schedule", "dispatcher"]);
                                        payload = serde_json::to_vec(&value).unwrap();
                                    }
                                }
                                if write_setup_frame(&mut response_writer, kind, &payload).is_err() {
                                    break;
                                }
                            }
                            let _ = response_writer.shutdown(Shutdown::Both);
                        });
                        while let Ok((kind, payload)) = read_setup_frame(&mut client) {
                            if kind == KIND_REQ {
                                let request: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                                log.lock().unwrap().push(request.clone());
                                if request["client_seeded_kind"] == "add-deck" || request["authoring_kind"] == "add-deck" {
                                    break; // An older daemon cannot decode this closed enum.
                                }
                            }
                            if write_setup_frame(&mut server, kind, &payload).is_err() {
                                break;
                            }
                        }
                        let _ = server.shutdown(Shutdown::Both);
                        let _ = client.shutdown(Shutdown::Both);
                        responses.join().unwrap();
                        return;
                    }
                    while let Ok((kind, payload)) = read_setup_frame(&mut client) {
                        assert_eq!(kind, KIND_REQ);
                        let request: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                        log.lock().unwrap().push(request.clone());
                        let response = match request["op"].as_str().unwrap() {
                            "hello" => serde_json::to_value(AttachResponse::hello(PROTOCOL_VERSION).with_capabilities()).unwrap(),
                            "new-agent-options" if matches!(mode, SetupPeerMode::BusyOptions) => json!({"ok":false,"error":"busy: options query refused"}),
                            "new-agent-options" => json!({"ok":true,"new_agent_options":{"agents":[],"authoring_kinds":["schedule","dispatcher","add-deck"]}}),
                            "start-agent" => break, // Request reached the daemon; its reply is lost.
                            other => panic!("unexpected setup request: {other}"),
                        };
                        if write_setup_frame(&mut client, KIND_RESP, &serde_json::to_vec(&response).unwrap()).is_err() {
                            break;
                        }
                    }
                    let _ = client.shutdown(Shutdown::Both);
                }));
            }
            for handler in handlers {
                handler.join().unwrap();
            }
        });
        Self {
            fixture,
            socket,
            requests,
            stopping,
            streams,
            thread: Some(thread),
        }
    }

    fn run_setup(&self) -> std::process::Output {
        std::process::Command::new(common::contained_deck_binary())
            .args(["remote", "setup", "--command", "/bin/cat"])
            .env_clear()
            .env("HOME", self.fixture.path())
            .env("PATH", "/usr/bin:/bin")
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &self.socket)
            .env(
                "DOT_AGENT_DECK_SOCKET",
                self.fixture.path().join("hook.sock"),
            )
            .env(
                "DOT_AGENT_DECK_STATE_DIR",
                self.fixture.path().join("state"),
            )
            .env(
                "DOT_AGENT_DECK_CONFIG",
                self.fixture.path().join("absent.toml"),
            )
            .envs(common::config_containment_env())
            .current_dir(self.fixture.path())
            .output()
            .expect("run setup against scripted peer")
    }
}

impl Drop for SetupPeer {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket);
        for stream in self.streams.lock().unwrap().iter() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

/// Scenario: Open New Agent through the real TUI attached to a daemon that advertises only schedule and dispatcher authoring. Add a deck is unavailable or explains that the daemon needs upgrading, and no unsupported start request reaches that daemon.
#[spec("prompt/new-pane/022")]
#[test]
fn new_pane_022_older_daemon_cannot_start_add_deck() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let peer = SetupPeer::new(SetupPeerMode::OlderDaemon(daemon.attach_socket.clone()));
    let deck = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            peer.socket.to_str().unwrap(),
        )
        .with_env("PATH", "/usr/bin:/bin")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e ");
    deck.wait_for_string("No mode");
    let offered = deck.snapshot_grid().contains("[add a deck]");
    if offered {
        deck.send_keys(b"\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\r\r");
        deck.send_keys(&[0x7f; 128]);
        deck.send_keys(b"/bin/cat\r");
    }
    let explains_upgrade = !offered
        || common::wait_until(Duration::from_secs(5), || {
            let grid = deck.snapshot_grid().to_lowercase();
            grid.contains("daemon") && (grid.contains("upgrade") || grid.contains("too old"))
        });
    let requests = peer.requests.lock().unwrap().clone();
    let unsupported: Vec<_> = requests
        .iter()
        .filter(|request| {
            request["client_seeded_kind"] == "add-deck" || request["authoring_kind"] == "add-deck"
        })
        .collect();
    assert!(
        explains_upgrade && unsupported.is_empty(),
        "An older daemon must not offer a working add-deck mode: hide/disable it or explain the upgrade, and send no unsupported StartAgent. Unsupported requests: {unsupported:?}; grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: A listening daemon rejects remote setup's options query as busy. The CLI reports that the daemon could not answer, instead of telling the user that no daemon is running.
#[spec("remote/setup/004")]
#[test]
fn remote_setup_004_busy_options_does_not_claim_no_daemon() {
    let peer = SetupPeer::new(SetupPeerMode::BusyOptions);
    let output = peer.run_setup();
    assert!(!output.status.success());
    assert!(
        peer.requests
            .lock()
            .unwrap()
            .iter()
            .any(|request| request["op"] == "new-agent-options")
    );
    let message = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert!(
        message.contains("daemon")
            && (message.contains("could not")
                || message.contains("unable")
                || message.contains("failed"))
            && !message.contains("no daemon is running")
            && !message.contains("daemon is not running"),
        "A daemon that rejected the options query is running; report the query failure instead: {message}"
    );
}

/// Scenario: Remote setup sends StartAgent to a daemon, but the connection closes before its reply. The CLI says the start cannot be confirmed and tells the user to check the Dashboard or list before retrying, without claiming that nothing started.
#[spec("remote/setup/005")]
#[test]
fn remote_setup_005_dropped_reply_reports_an_unconfirmed_start() {
    let peer = SetupPeer::new(SetupPeerMode::DropStartReply);
    let output = peer.run_setup();
    assert!(!output.status.success());
    let requests = peer.requests.lock().unwrap();
    assert!(
        requests.iter().any(
            |request| request["op"] == "start-agent" && request["authoring_kind"] == "add-deck"
        ),
        "the peer must receive StartAgent before dropping the reply: {requests:?}"
    );
    let message = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert!(
        message.contains("confirm")
            && (message.contains("dashboard") || message.contains("dot-agent-deck list"))
            && (message.contains("retry")
                || message.contains("try again")
                || message.contains("trying again"))
            && !message.contains("nothing was started")
            && !message.contains("did not start"),
        "A lost start reply cannot prove that nothing started; explain how to check before retrying: {message}"
    );
}

/// Scenario: Open New Agent in the real TUI, cycle Mode to add a deck, and submit a synthetic agent command. The form's Name reads `add a deck` rather than the folder's name, the dashboard card carries that name, and its attached pane fetches and renders the briefing for installing a remote deck.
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
    // Issue #2663 (CLAUDE.md rule 22): the untouched Name follows the mode
    // to the name the desktop's Add a deck button and `remote setup` use.
    let folder = deck
        .workdir()
        .file_name()
        .expect("the fixture folder has a name")
        .to_string_lossy()
        .into_owned();
    assert!(
        deck.wait_for_grid_string_within(
            &format!("Name:    {}", dot_agent_deck::remote_setup::DISPLAY_NAME),
            Duration::from_secs(5)
        ),
        "choosing add a deck must name the agent {:?}, not after its folder {folder:?}; grid:\n{}",
        dot_agent_deck::remote_setup::DISPLAY_NAME,
        deck.snapshot_grid()
    );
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
    let records = common::agent_records_on(deck.attach_socket_path());
    assert_eq!(
        records[0].display_name.as_deref(),
        Some(dot_agent_deck::remote_setup::DISPLAY_NAME),
        "the add-deck agent's card name must match the desktop's and remote setup's"
    );
    // Before `fetch_enable` below the stand-in has printed no briefing (whose
    // text says "add a deck" too) and the form is closed, so the card is the
    // one place this name can be on screen.
    assert!(
        deck.wait_for_grid_string_within(
            dot_agent_deck::remote_setup::DISPLAY_NAME,
            common::load_scaled(inbox::WAIT)
        ),
        "the dashboard card must show {:?}; grid:\n{}",
        dot_agent_deck::remote_setup::DISPLAY_NAME,
        deck.snapshot_grid()
    );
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
