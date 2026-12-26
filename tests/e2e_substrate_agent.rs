#![cfg(all(feature = "e2e", unix))]

//! One synthetic agent on a real agent-host binary, through the direct transport.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_agent.rs"]
mod substrate_agent;

#[path = "support/directory_repository.rs"]
mod directory;

#[path = "support/repository_start.rs"]
#[allow(dead_code)]
mod repository;

use std::io::Write;
use std::sync::Arc;

use dot_agent_deck::agent_link::remote_pty::{RemoteLaunch, RemoteStart};
use dot_agent_deck::agent_link::transport::DirectTransport;
use dot_agent_deck::daemon_client::DaemonClient;
use dot_agent_deck::event::EventType;
use spec::spec;
use substrate_agent::*;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

const STAND_IN: &str = r#"stty -echo
printf '%s\n' "$$" >> "$FIXTURE/starts"
printf 'READY:%s\n' "$START_MARKER"
if [ "$OFFLINE_PRODUCER" = 1 ]; then
    (
        while [ ! -f "$FIXTURE/produce" ]; do sleep 0.02; done
        for state in running waiting finished; do
            printf 'OFFLINE:%s\n' "$state"
            "$DOT_AGENT_DECK_EXE" agent-event --type "$state" || exit 1
        done
        touch "$FIXTURE/produced"
    ) &
fi
while IFS= read -r line; do
    printf 'INPUT:%s\n' "$line"
    printf '%s\n' "$line" >> "$FIXTURE/inputs"
    case "$line" in
        running|waiting|finished) "$DOT_AGENT_DECK_EXE" agent-event --type "$line" ;;
    esac
done
"#;

fn start(
    daemon: &common::DaemonProc,
    fixture: &std::path::Path,
    pane: &str,
    offline: bool,
) -> String {
    let script = fixture.join("stand-in.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let reply = directory::start(
        &daemon.attach_socket,
        serde_json::json!({"op":"start-agent",
            // In the command: the sandbox gets none of the deck's other
            // variables.
            "command":format!(
                "env FIXTURE={} START_MARKER=from-start OFFLINE_PRODUCER={} sh {}",
                shlex::try_quote(&fixture.to_string_lossy()).unwrap(),
                u8::from(offline),
                shlex::try_quote(&script.to_string_lossy()).unwrap()
            ),
            "cwd":fixture,"agent_type":"pi","rows":24,"cols":80,
            "env":[["DOT_AGENT_DECK_PANE_ID",pane]]}),
    );
    assert_eq!(reply["ok"], true, "start the direct-host pane: {reply}");
    reply["id"].as_str().unwrap().into()
}

/// Scenario: Boot a real agent host and query readiness before attaching, then send the command and environment over its daemon-side remote PTY. Cut and restore the link, type another line, and verify that the same agent process and generation continue without another start.
#[spec("substrate/host/001")]
#[test]
fn host_001_first_attach_starts_and_reconnect_resumes_the_same_process() {
    let fixture = common::harness_tempdir().unwrap();
    let host = HostProcess::spawn(&fixture.path().join("host"));
    host.assert_ready();
    let empty = status(&host.dir);
    assert_eq!(empty["attaches"], 0);
    assert_eq!(empty["generation"], 0);
    assert!(!fixture.path().join("starts").exists());
    let script = fixture.path().join("stand-in.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Tcp(host.address())),
        true,
        None,
        Box::new(|| ()),
    );
    let mut pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some(format!(
                "sh {}",
                shlex::try_quote(&script.to_string_lossy()).unwrap()
            )),
            shell: Some("/bin/sh".into()),
            cwd: Some(fixture.path().to_string_lossy().into()),
            env: vec![
                ("FIXTURE".into(), fixture.path().to_string_lossy().into()),
                ("START_MARKER".into(), "first-attach-env".into()),
            ],
            rows: 24,
            cols: 100,
            role: None,
            receipt_spool: None,
        })
        .unwrap();
    let initial = wait_status(&host.dir, "the first attach starts generation one", |s| {
        s["state"] == "running" && s["attaches"] == 1
    });
    assert_eq!(initial["generation"], 1);
    common::wait_for_file_lines(&fixture.path().join("starts"), 1, LIMIT).unwrap();
    let process = std::fs::read_to_string(fixture.path().join("starts")).unwrap();
    let cut_status = cut(&host.dir);
    assert_eq!(cut_status["state"], "running");
    pty.writer.write_all(b"after-reconnect\n").unwrap();
    let resumed = restore(&host.dir);
    assert_eq!(resumed["generation"], initial["generation"]);
    assert_eq!(resumed["state"], "running");
    common::wait_for_file_containing(&fixture.path().join("inputs"), "after-reconnect", LIMIT)
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("starts")).unwrap(),
        process,
        "reconnect must not execute the command again"
    );
    pty.child.kill().unwrap();
    wait_status(&host.dir, "the agent exits after signal", |s| {
        s["state"] == "exited"
    });
    pty.child.wait().unwrap();
    let mut output = String::new();
    std::io::Read::read_to_string(&mut pty.reader, &mut output).unwrap();
    assert_once_in_order(
        &output,
        &["READY:first-attach-env", "INPUT:after-reconnect"],
    );
}

/// Scenario: Start a shell stand-in through a real daemon on a direct agent host, attach a client and type a status command. Its output and proven hook status must reach the client, and stopping the pane must end its output stream and agent process.
#[spec("substrate/host/002")]
#[test]
fn host_002_attached_client_types_receives_hooks_and_stops_the_agent() {
    let fixture = common::harness_tempdir().unwrap();
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
            ("PATH", &directory::path(None)),
        ],
    );
    let events = daemon.subscribe_events();
    let id = start(&daemon, fixture.path(), "substrate-host-002", false);
    let host = host_dir(&daemon.home, "substrate-host-002");
    wait_status(&host, "agent starts", |s| s["state"] == "running");
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let mut attached = rt.block_on(client.attach(&id)).unwrap();
    let mut output = String::new();
    rt.block_on(output_until(&mut attached, &mut output, "READY:from-start"));
    rt.block_on(attached.write_input(b"running\n")).unwrap();
    rt.block_on(output_until(&mut attached, &mut output, "INPUT:running"));
    let event = events.wait_for(
        |e| {
            e.pane_id.as_deref() == Some("substrate-host-002")
                && e.event_type == EventType::Thinking
        },
        LIMIT,
    );
    assert!(
        !event.is_unproven(),
        "host hooks retain the pane's capability"
    );
    let pid: i32 = std::fs::read_to_string(fixture.path().join("starts"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    rt.block_on(client.stop_agent(&id)).unwrap();
    rt.block_on(output_to_end(&mut attached, &mut output));
    assert!(
        common::wait_until(LIMIT, || unsafe { libc::kill(pid, 0) } == -1),
        "the host's agent must end on StopAgent"
    );
    assert_once_in_order(&output, &["READY:from-start", "INPUT:running"]);
}

/// Scenario: Cut an attached pane's host link while a stand-in keeps emitting three sentinel lines and hook statuses, then type two lines while disconnected. Restore the link and verify that the attached client receives each output line, status and queued input once, in order, before stopping the pane.
#[spec("substrate/host/003")]
#[test]
fn host_003_offline_output_hooks_and_keystrokes_replay_once_in_order() {
    let fixture = common::harness_tempdir().unwrap();
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1"),
            ("PATH", &directory::path(None)),
        ],
    );
    let events = daemon.subscribe_events();
    let id = start(&daemon, fixture.path(), "substrate-host-003", true);
    let host = host_dir(&daemon.home, "substrate-host-003");
    // Declared after the daemon, so it runs first on a panic, while the
    // host's directory is still there.
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let mut attached = rt.block_on(client.attach(&id)).unwrap();
    let mut output = String::new();
    rt.block_on(output_until(&mut attached, &mut output, "READY:from-start"));
    let before = cut(&host);
    let mut input = common::AttachInput::attach(&daemon.attach_socket, &id);
    input.write("queued-a\nqueued-b\n");
    std::fs::write(fixture.path().join("produce"), "go").unwrap();
    assert!(
        common::wait_for_path(&fixture.path().join("produced"), LIMIT),
        "the agent must produce output and hooks without its daemon"
    );
    let offline = status(&host);
    assert_eq!(offline["attached"], false);
    assert!(
        offline["out_tail"].as_u64().unwrap() > before["out_tail"].as_u64().unwrap(),
        "output and hooks queue while cut: {offline}"
    );
    assert!(
        !fixture.path().join("inputs").exists(),
        "input cannot reach the host while the link is cut: {:?}; status: {offline}",
        std::fs::read_to_string(fixture.path().join("inputs"))
    );
    assert!(
        !events
            .snapshot()
            .iter()
            .any(|e| e.pane_id.as_deref() == Some("substrate-host-003")
                && matches!(
                    e.event_type,
                    EventType::Thinking | EventType::WaitingForInput | EventType::Idle
                )),
        "offline hook statuses must wait for restore: {:?}",
        events.snapshot()
    );
    let restored = restore(&host);
    assert_eq!(restored["generation"], before["generation"]);
    rt.block_on(output_until(&mut attached, &mut output, "INPUT:queued-b"));
    events.wait_for(
        |e| e.pane_id.as_deref() == Some("substrate-host-003") && e.event_type == EventType::Idle,
        LIMIT,
    );
    rt.block_on(client.stop_agent(&id)).unwrap();
    rt.block_on(output_to_end(&mut attached, &mut output));
    assert_once_in_order(
        &output,
        &[
            "READY:from-start",
            "OFFLINE:running",
            "OFFLINE:waiting",
            "OFFLINE:finished",
            "INPUT:queued-a",
            "INPUT:queued-b",
        ],
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path().join("inputs")).unwrap(),
        "queued-a\nqueued-b\n",
        "keystrokes must be applied once"
    );
    let statuses: Vec<_> = events
        .snapshot()
        .into_iter()
        .filter(|e| {
            e.pane_id.as_deref() == Some("substrate-host-003")
                && matches!(
                    e.event_type,
                    EventType::Thinking | EventType::WaitingForInput | EventType::Idle
                )
        })
        .map(|e| {
            assert!(!e.is_unproven());
            e.event_type
        })
        .collect();
    assert_eq!(
        statuses,
        [
            EventType::Thinking,
            EventType::WaitingForInput,
            EventType::Idle
        ],
        "hook statuses replay once, in order"
    );
}

/// Scenario: On a deck whose agents run in Substrate, open the new-agent form, type a repository, its branch and a shell stand-in as the command, and press Enter. The stand-in prints a file of that branch, from its clone; type into its attached pane. The TUI must display its Substrate placement and hook status, and closing the selected agent must end the host's agent.
#[spec("substrate/pane/001")]
#[test]
fn pane_001_tui_selects_substrate_types_shows_status_and_stops() {
    let fixture = common::harness_tempdir().unwrap();
    let widgets = fixture.path().join("widgets");
    std::fs::create_dir(&widgets).unwrap();
    let git = |args: &[&str]| {
        let out = common::fixture_git(&widgets, fixture.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    git(&["checkout", "-q", "-b", "feature"]);
    std::fs::write(widgets.join("on-feature.txt"), "SUBSTRATE_READY\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "second"]);
    let bin = fixture.path().join("bin");
    repository::transport_shim(&bin, &widgets, repository::URL);
    let pid_file = fixture.path().join("substrate-agent.pid");
    let stand_in = fixture.path().join("pi");
    repository::executable(
        &stand_in,
        &format!(
            "#!/bin/sh\nstty -echo\nprintf '%s\\n' \"$$\" > {}\ncat on-feature.txt\nwhile IFS= read -r line; do printf 'ANSWER:%s\\n' \"$line\"; \"$DOT_AGENT_DECK_EXE\" agent-event --type running; done\n",
            shlex::try_quote(&pid_file.to_string_lossy()).unwrap()
        ),
    );
    let deck = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Name, Command.
    deck.send_keys(format!("{}\tfeature\t\t\t\t\t\t", repository::URL).as_bytes());
    deck.send_keys(stand_in.to_string_lossy().as_bytes());
    deck.send_keys(b"\r");
    directory::review::start(&deck);
    deck.wait_for_string("SUBSTRATE_READY");
    deck.wait_for_string("Substrate");
    let records = common::agent_records_on(deck.attach_socket_path());
    assert_eq!(records.len(), 1);
    let pane = records[0].pane_id_env.as_deref().expect("pane id");
    let host = host_dir(deck.home_dir(), pane);
    wait_status(&host, "the agent runs on the direct host", |s| {
        s["state"] == "running"
    });
    deck.send_keys(b"tui-sentinel\r");
    deck.wait_for_string("ANSWER:tui-sentinel");
    deck.send_keys(b"\x04");
    deck.wait_for_string("Thinking");
    deck.wait_for_string("Substrate");
    let pid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    deck.send_keys(b"\x17");
    deck.wait_for_string("Close selected agent?");
    deck.send_keys(b"\x1b[B\r");
    deck.wait_for_string("No active agents");
    assert!(
        common::wait_until(LIMIT, || unsafe { libc::kill(pid, 0) } == -1),
        "closing the Substrate pane must end its agent"
    );
}

/// Scenario: On a deck whose agents run in Substrate, open the new-agent form and send the repository, the branch, a name, a command longer than two terminal reads and Enter as one burst, as a test or a paste without bracketed paste does. The review must open with no byte sent after the burst, and once it is read and Start is pressed the agent starts with the whole command: the stand-in writes the argument it got to a file, which must equal what was typed.
#[spec("substrate/pane/003")]
#[test]
fn pane_003_a_command_longer_than_a_terminal_read_typed_in_one_burst_starts_whole() {
    let fixture = common::harness_tempdir().unwrap();
    let widgets = fixture.path().join("widgets");
    std::fs::create_dir(&widgets).unwrap();
    let git = |args: &[&str]| {
        let out = common::fixture_git(&widgets, fixture.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
    let bin = fixture.path().join("bin");
    repository::transport_shim(&bin, &widgets, repository::URL);
    let received = fixture.path().join("received");
    let stand_in = fixture.path().join("pi");
    repository::executable(
        &stand_in,
        &format!(
            "#!/bin/sh\nstty -echo\nprintf '%s' \"$1\" > {}\nprintf 'STARTED-%s\\n' WHOLE\nexec cat\n",
            shlex::try_quote(&received.to_string_lossy()).unwrap()
        ),
    );
    // Over two of the TUI's 1,024-byte terminal reads, every character
    // countable: a lost or doubled stretch changes what the agent got.
    let payload: String = (0..2_300)
        .map(|i| char::from(b"abcdefghijklmnopqrstuvwxyz0123456789"[i % 36]))
        .collect();
    let deck = common::TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
        .with_env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Repository:");
    // Repository, Branch, Subdirectory, Start, CPU, Memory, Name, Command;
    // then Enter, all in one write.
    deck.send_keys(
        format!(
            "{}\tmain\t\t\t\t\tburst\t{} {payload}\r",
            repository::URL,
            stand_in.display()
        )
        .as_bytes(),
    );
    // The reading itself can be slow on a loaded machine; a stranded burst
    // never asks for one at all.
    let read = std::time::Duration::from_secs(60);
    if !deck.wait_for_grid_string_within("Review what starts", read) {
        let before = deck.snapshot_grid();
        // Ctrl+Space: new input the form ignores. If the review then opens,
        // the burst's end was stranded in the terminal rather than lost.
        deck.send_keys(b"\x00");
        let released = deck.wait_for_grid_string_within("Review what starts", LIMIT);
        panic!(
            "the burst did not open the review within {read:?}; after one more byte it \
             opened: {released}.\nGrid before:\n{before}"
        );
    }
    directory::review::start(&deck);
    deck.wait_for_string("STARTED-WHOLE");
    let got = std::fs::read_to_string(&received).unwrap();
    assert_eq!(got.len(), payload.len(), "the agent got the whole command");
    assert_eq!(got, payload);
}
