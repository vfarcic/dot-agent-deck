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

/// Scenario: Run remote setup against a daemon that advertises only the schedule and dispatcher authoring kinds, as a release from before add a deck does. The CLI fails, says the daemon must be upgraded, and sends that daemon no start request carrying add-deck.
#[spec("remote/setup/006")]
#[test]
fn remote_setup_006_an_older_daemon_is_sent_no_add_deck_start() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let peer = SetupPeer::new(SetupPeerMode::OlderDaemon(daemon.attach_socket.clone()));
    let output = peer.run_setup();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let message = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert!(
        !output.status.success(),
        "remote setup must refuse a daemon that cannot start the agent; stdout={stdout} stderr={message}"
    );
    assert!(
        message.contains("too old")
            && message.contains("upgrade")
            && message.contains("nothing was started"),
        "remote setup must say the daemon needs upgrading and that nothing started: {message}"
    );
    let requests = peer.requests.lock().unwrap().clone();
    assert!(
        requests
            .iter()
            .any(|request| request["op"] == "new-agent-options"),
        "remote setup must ask the daemon which kinds it can start: {requests:?}"
    );
    let unsupported: Vec<_> = requests
        .iter()
        .filter(|request| {
            request["op"] == "start-agent"
                || request["client_seeded_kind"] == "add-deck"
                || request["authoring_kind"] == "add-deck"
        })
        .collect();
    assert!(
        unsupported.is_empty(),
        "an older daemon must be sent no start request: {unsupported:?}"
    );
    assert!(
        daemon.agent_records().is_empty(),
        "nothing may start on the older daemon"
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

/// Scenario: With a sandbox daemon running, run remote setup with an explicit stand-in command from a directory outside HOME. A single add-deck pane starts in HOME, receives its briefing, and the CLI tells the user where the agent is. Then run it again with a command that exits a second after it starts: the CLI fails, says the agent stopped as soon as it started and names the command, instead of pointing the user at a dashboard that has nothing to open.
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

    // Reported 2026-12-07: an agent whose command fails as it launches (the
    // reporter's `devbox run agent` in HOME) outlives the daemon's acceptance of
    // the start by a moment. The second of sleep keeps it alive past the
    // briefing's post, which the daemon refuses for an agent already gone.
    let dying = "sh -c 'sleep 1; exit 3'";
    let output = daemon.run_deck_cli(outside.path(), &["remote", "setup", "--command", dying]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "an agent that stopped as it launched is not a started agent; stdout={stdout} stderr={stderr}"
    );
    assert!(
        stderr.contains("stopped as soon as it started") && stderr.contains(dying),
        "remote setup must say the agent stopped and name its command: stdout={stdout} stderr={stderr}"
    );
    assert!(
        !stdout.contains("Open it on the dashboard"),
        "remote setup must not point at a dashboard with nothing to open: {stdout}"
    );
    let records = daemon.agent_records();
    assert_eq!(
        records.len(),
        1,
        "only the first, running agent is left: {records:?}"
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

/// Scenario: Run `remote add` against a port that accepts the connection and never speaks ssh, with the real ssh client. The command gives up by itself within seconds, reports that the connection timed out, exits 1 and writes no deck list.
#[spec("remote/setup/010")]
#[test]
fn remote_setup_010_a_host_that_never_speaks_ssh_is_given_up_on() {
    use std::os::unix::process::CommandExt;
    let root = common::harness_tempdir().unwrap();
    // Connections wait in the backlog, accepted by the kernel and read by no
    // one.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port().to_string();
    let remotes = root.path().join("remotes.toml");
    let stderr = root.path().join("stderr");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["remote", "add", "silent", "deck@127.0.0.1", "--port", &port])
        .env("HOME", root.path())
        .env("DOT_AGENT_DECK_REMOTES", &remotes)
        .env("DOT_AGENT_DECK_STATE_DIR", root.path().join("state"))
        .envs(common::config_containment_env())
        .current_dir(root.path())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::fs::File::create(&stderr).unwrap())
        .process_group(0)
        .spawn()
        .unwrap();
    let status = std::cell::RefCell::new(None);
    {
        let child = std::cell::RefCell::new(&mut child);
        common::wait_until(std::time::Duration::from_secs(45), || {
            *status.borrow_mut() = child.borrow_mut().try_wait().unwrap();
            status.borrow().is_some()
        });
    }
    let status = status.into_inner();
    if status.is_none() {
        // SAFETY: the child leads a process group of its own, its ssh in it.
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        let _ = child.wait();
    }
    let text = std::fs::read_to_string(&stderr).unwrap();
    let status = status.unwrap_or_else(|| panic!("remote add never gave up\n{text}"));
    assert_eq!(status.code(), Some(1), "{text}");
    assert!(text.to_lowercase().contains("timed out"), "{text}");
    assert!(!remotes.exists(), "a deck list was written\n{text}");
}
