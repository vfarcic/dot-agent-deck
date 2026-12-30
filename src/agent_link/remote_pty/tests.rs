//! The daemon's remote PTY against an agent host served in-process: the
//! pieces the registry uses, driven as the registry drives them.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use spec::spec;

use super::{RemoteLaunch, RemoteStart};
use crate::agent_host::test_support::{STEP, bounded, read_to_eof};
use crate::agent_host::{HostOptions, LISTEN_ADDR_FILE, Listen};
use crate::agent_link::transport::{DirectTransport, HostEnd};

struct Served {
    dir: tempfile::TempDir,
    socket: std::path::PathBuf,
}

/// Shorthands the sleep tests share.
impl RemoteLaunch {
    /// Ask for a sleep from what the link shows now.
    fn try_sleep(&self) -> bool {
        self.activity_mark()
            .is_some_and(|mark| self.try_sleep_since(mark))
    }

    /// The link holds something that keeps the agent awake.
    #[cfg(target_os = "linux")]
    fn link_busy(&self) -> bool {
        self.live_session().is_some_and(|s| !s.core.link_quiet())
    }

    /// The pids [`Self::deck_waiters`] name.
    #[cfg(target_os = "linux")]
    fn deck_waiter_pids(&self) -> Vec<u32> {
        self.deck_waiters()
            .iter()
            .flat_map(|w| w.pids().collect::<Vec<_>>())
            .collect()
    }
}

/// An agent host on a Unix socket, on its own runtime thread.
fn serve_host() -> Served {
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("l.sock");
    let options = HostOptions {
        listen: Listen::Unix(socket.clone()),
        state: dir.path().join("state"),
        hook_socket: dir.path().join("run").join("h.sock"),
        home: dir.path().join("home"),
        work: dir.path().join("work"),
        agent_uid: None,
        exe: std::env::current_exe().unwrap(),
        exit_with_parent: false,
        claim_file: None,
    };
    let state = options.state.clone();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let _ = runtime.block_on(crate::agent_host::serve(options));
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !state.join(LISTEN_ADDR_FILE).exists() {
        assert!(Instant::now() < deadline, "the host never listened");
        std::thread::sleep(Duration::from_millis(10));
    }
    Served { dir, socket }
}

/// `command` for a generation of `served`'s host that first relays a hook
/// connection from inside the generation (audit M1: the host serves only
/// the running generation's processes), and the relay's socket, which a
/// test connects to as the agent would to its hook socket.
fn with_hook_relay(served: &Served, command: &str) -> (String, std::path::PathBuf) {
    let relay = served.dir.path().join("relay-hook.sock");
    let hook = served.dir.path().join("run").join("h.sock");
    (
        format!(
            "{}{command}",
            crate::agent_host::test_support::relays(&[(&relay, &hook)])
        ),
        relay,
    )
}

/// Read into `seen` until it holds `needle`, for at most [`STEP`] in all.
/// Each read runs on a thread of its own, which gives the reader back: a read
/// that never returns fails the test rather than holding it.
fn read_until(reader: &mut Box<dyn Read + Send>, seen: &mut String, needle: &str) {
    let deadline = Instant::now() + STEP;
    while !seen.contains(needle) {
        let mut taken = std::mem::replace(reader, Box::new(std::io::empty()));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let got = taken.read(&mut buf).map(|n| buf[..n].to_vec());
            let _ = tx.send((taken, got));
        });
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok((back, got)) = rx.recv_timeout(left) else {
            panic!("no {needle:?} within {STEP:?}: {seen:?}");
        };
        *reader = back;
        let got = got.expect("reads");
        assert!(!got.is_empty(), "EOF before {needle:?}: {seen:?}");
        seen.push_str(&String::from_utf8_lossy(&got));
    }
}

/// A PTY reader read on a thread of its own, so a wait for what it gives is
/// bounded: its chunks arrive on a channel, which closes at EOF.
struct Pumped(std::sync::mpsc::Receiver<Vec<u8>>);

impl Pumped {
    fn new(mut reader: Box<dyn Read + Send>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self(rx)
    }

    /// Read into `seen` until it holds `needle`, for at most [`STEP`] in
    /// all, however steadily output keeps arriving.
    fn until(&self, seen: &mut String, needle: &str) {
        let deadline = Instant::now() + STEP;
        while !seen.contains(needle) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("no {needle:?} within {STEP:?}: {seen:?}");
            }
            match self.0.recv_timeout(left) {
                Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("no {needle:?} within {STEP:?}: {seen:?}")
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("EOF before {needle:?}: {seen:?}")
                }
            }
        }
    }

    /// Wait for EOF, for at most [`STEP`] in all.
    fn until_eof(&self, what: &str) {
        let deadline = Instant::now() + STEP;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                panic!("{what}: no EOF within {STEP:?}");
            }
            match self.0.recv_timeout(left) {
                Ok(_) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    panic!("{what}: no EOF within {STEP:?}")
                }
            }
        }
    }
}

/// Scenario: A Codex runs on an agent host with settings of its own in the sandbox. The host is asked what its keys do to the doorbell's line: nothing while they bind none of its characters, unreadable while the file cannot be parsed, and once `b` accepts a list row, that binding, also after the file is mended.
#[spec::spec("substrate/doorbell/006")]
#[test]
fn doorbell_006_the_host_reads_the_sandboxs_own_codex_keys() {
    use crate::agent_link::frame::RingKeys;
    let served = serve_host();
    let own = served.dir.path().join("codex-home");
    std::fs::create_dir(&own).unwrap();
    let config = own.join("config.toml");
    // Codex by the start's type alone, so this one is not asked about its hooks.
    let codex = served.dir.path().join("codex-screen");
    crate::test_isolation::write_script(&codex, "#!/bin/sh\necho ready\nread line\n").unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o755)).unwrap();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: Some("codex".into()),
            command: Some(codex.to_string_lossy().into_owned()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![("CODEX_HOME".into(), own.to_string_lossy().into_owned())],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let reader = Pumped::new(pty.reader);
    reader.until(&mut String::new(), "ready");
    let terminal = launch.terminal().expect("its terminal");
    let binding = "[tui.keymap.list]\naccept = \"b\"\n";
    let bound = RingKeys::Bound {
        context: "list".into(),
        action: Some("accept".into()),
    };
    for (text, keys) in [
        ("", RingKeys::Clear),
        ("not toml [", RingKeys::Unreadable),
        (binding, bound.clone()),
        ("", bound),
    ] {
        std::fs::write(&config, text).unwrap();
        assert_eq!(terminal.ring_keys(), Some(keys), "{text}");
    }
}

/// Scenario: Start a Claude pane on an in-process agent host, resize it and type a command, then send its Thinking hook alongside a hook claiming to be Codex. Output and the genuine status arrive, no relayed status claims another agent type, and stopping the pane ends its output and cleans up the launch.
#[test]
fn a_remote_pty_runs_an_agent_on_its_host() {
    // The host and the link say why they drop a hook or refuse a peer in a
    // warning: shown with the test's output, so a step that fails says it.
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_max_level(tracing::Level::WARN)
        .try_init();
    let served = serve_host();
    // The daemon's hook socket, as the relay sees it.
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    let (relayed_tx, relayed) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        read_to_eof(&mut stream, &mut line).unwrap();
        stream.write_all(b"answered\n").unwrap();
        let _ = relayed_tx.send(line);
    });

    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_flag = Arc::clone(&cleaned);
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        Some(daemon_hooks),
        Box::new(move || cleaned_flag.store(true, Ordering::SeqCst)),
    );
    let (command, relay) =
        with_hook_relay(&served, "echo ready; while read l; do eval \"$l\"; done");
    let pty = launch
        .start(RemoteStart {
            agent_type: Some("claude_code".into()),
            command: Some(command),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![
                ("DOT_AGENT_DECK_PANE_ID".into(), "remote-1".into()),
                ("DOT_AGENT_DECK_PANE_CAPABILITY".into(), "t".into()),
            ],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        mut child,
        master,
        mut writer,
        reader,
        process_group,
        ..
    } = pty;
    assert_eq!(child.process_id(), None, "no local pid");
    assert!(child.try_wait().unwrap().is_none());

    let reader = Pumped::new(reader);
    let mut seen = String::new();
    reader.until(&mut seen, "ready");
    master
        .resize(portable_pty::PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .unwrap();
    // The resize is unsequenced; give it a moment ahead of the keystrokes.
    std::thread::sleep(Duration::from_millis(200));
    writer
        .write_all(b"echo pane=$DOT_AGENT_DECK_PANE_ID; stty size\n")
        .unwrap();
    reader.until(&mut seen, "pane=remote-1");
    reader.until(&mut seen, "40 120");

    // A status hook connection inside the host is relayed into the
    // daemon's socket, and its answer comes back.
    let mut hook = crate::agent_host::test_support::connect_blocking(&relay);
    let status = status_line("remote-1");
    let mut other_type: serde_json::Value = serde_json::from_str(&status).unwrap();
    other_type["agent_type"] = "codex".into();
    other_type["event_type"] = "idle".into();
    hook.write_all(format!("{status}\n{other_type}\n").as_bytes())
        .unwrap();
    hook.shutdown(std::net::Shutdown::Write).unwrap();
    let answer = bounded("the end of the hook's answer", move || {
        let mut answer = String::new();
        read_to_eof(&mut hook, &mut answer).unwrap();
        answer
    });
    let got: Vec<serde_json::Value> = relayed
        .recv_timeout(STEP)
        .unwrap_or_else(|e| {
            panic!(
                "the hook never reached the daemon's socket within {STEP:?} ({e}); \
                 the hook connection ended with {answer:?}: a warning above says \
                 who dropped it"
            )
        })
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).expect("a status JSON line"))
        .collect();
    assert!(got.contains(&serde_json::from_str(&status).unwrap()));
    assert_eq!(answer, "answered\n");

    // The teardown's group kill goes over the link and the exit comes back.
    let mut child = bounded("the kill's exit coming back over the link", move || {
        crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
        child
    });
    assert!(child.try_wait().unwrap().is_some(), "exited");
    reader.until_eof("the output after the kill");

    drop((child, master, writer, reader));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cleaned.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the cleanup never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        got.iter().all(|line| line["agent_type"] == "claude_code"),
        "a Claude host relayed another agent type: {got:?}"
    );
}

/// A host that is never reachable leaves the pane running (reconnecting),
/// and the teardown's kill ends it at once: a link that is down cannot
/// confirm it, and ending the session ends the host's agent anyway. The
/// shutdown's phase that deletes the actor is then not left without time.
#[test]
fn a_kill_while_the_link_is_down_ends_the_generation_at_once() {
    let dir = crate::test_temp::tempdir().unwrap();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(dir.path().join("nobody.sock"))),
        false,
        None,
        Box::new(|| {}),
    );
    let mut pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("true".into()),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .unwrap();
    assert!(pty.child.try_wait().unwrap().is_none());
    let started = Instant::now();
    crate::platform::proc::force_kill_child_and_wait(&mut pty.child, &pty.process_group);
    let waited = started.elapsed();
    assert!(waited < super::KILL_CONFIRM_LIMIT / 2, "{waited:?}");
    let mut rest = Vec::new();
    pty.reader.read_to_end(&mut rest).unwrap();
}

fn status_line(pane: &str) -> String {
    serde_json::json!({
        "session_id": "s-1",
        "agent_type": "claude_code",
        "event_type": "thinking",
        "timestamp": "2026-12-08T00:00:00Z",
        "pane_id": pane,
        "token": "t",
    })
    .to_string()
}

/// A dispatch, a delegation, a work-done or any other message an agent in
/// the host sends through its hook socket never reaches the daemon's hook
/// socket: the relay refuses it, closes the agent's connection, and only a
/// status event on the same link is relayed.
#[test]
fn a_relayed_dispatch_or_other_message_is_refused() {
    let served = serve_host();
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&received);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut got = String::new();
            let _ = read_to_eof(&mut stream, &mut got);
            sink.lock().unwrap().push(got);
        }
    });
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        Some(daemon_hooks),
        Box::new(|| {}),
    );
    let (command, relay) = with_hook_relay(&served, "echo ready; exec cat");
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some(command),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "remote-2".into())],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        child, mut reader, ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");

    let host_hook = relay;
    let send = |line: String| {
        let host_hook = host_hook.clone();
        bounded("a hook's exchange with the host", move || {
            let mut hook = crate::agent_host::test_support::connect_blocking(&host_hook);
            hook.write_all(line.as_bytes()).unwrap();
            hook.shutdown(std::net::Shutdown::Write).unwrap();
            let mut answer = String::new();
            read_to_eof(&mut hook, &mut answer).unwrap();
            answer
        })
    };
    let dispatch = serde_json::json!({
        "message_type": "dispatch",
        "pane_id": "remote-2",
        "token": "t",
        "name": "x",
        "task": "touch /tmp/sentinel",
    });
    for refused in [
        format!("{dispatch}\n"),
        "{\"message_type\":\"work_done\",\"pane_id\":\"remote-2\"}\n".to_string(),
        "{\"message_type\":\"delegate\",\"pane_id\":\"remote-2\"}\n".to_string(),
        "not json\n".to_string(),
    ] {
        assert_eq!(
            send(refused.clone()),
            "",
            "{refused}: closed with no answer"
        );
    }
    // A status event after them is relayed, and it is all that was.
    send(format!("{}\n", status_line("remote-2")));
    let deadline = Instant::now() + Duration::from_secs(10);
    while received.lock().unwrap().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the status event was not relayed"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(200));
    let got = received.lock().unwrap().clone();
    assert_eq!(
        got.len(),
        1,
        "only the status connection reached the daemon: {got:?}"
    );
    assert!(!got[0].contains("message_type"), "{got:?}");
    assert!(got[0].contains("\"event_type\":\"thinking\""), "{got:?}");
    drop((child, reader));
}

/// A hook with nothing to relay takes no relay slot: while every one of the
/// pane's slots is held by a status hook the daemon's socket has not
/// answered, a refused dispatch is still closed at once rather than waiting
/// for a slot to come free.
#[test]
fn a_refused_hook_takes_no_relay_slot() {
    let served = serve_host();
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    // Accepts and never answers, so each relayed status hook holds its slot
    // until the relay's deadline.
    let held = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hold = Arc::clone(&held);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            hold.lock().unwrap().push(stream);
        }
    });
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        Some(daemon_hooks),
        Box::new(|| {}),
    );
    let (command, relay) = with_hook_relay(&served, "echo ready; exec cat");
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some(command),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "remote-3".into())],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        child, mut reader, ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");

    let host_hook = relay;
    let send = move |line: String| {
        let mut hook = crate::agent_host::test_support::connect_blocking(&host_hook);
        hook.write_all(line.as_bytes()).unwrap();
        hook.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        let _ = read_to_eof(&mut hook, &mut answer);
        answer
    };
    for _ in 0..super::RELAYS_PER_PANE {
        let send = send.clone();
        std::thread::spawn(move || send(format!("{}\n", status_line("remote-3"))));
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while held.lock().unwrap().len() < super::RELAYS_PER_PANE {
        assert!(
            Instant::now() < deadline,
            "the status hooks never reached the daemon's socket"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let started = Instant::now();
    let answer = bounded("the refused hook's exchange with the host", move || {
        send("{\"message_type\":\"dispatch\",\"pane_id\":\"remote-3\"}\n".into())
    });
    let took = started.elapsed();
    assert_eq!(answer, "", "closed with no answer");
    assert!(
        took < crate::hook::SIGNAL_ACK_TIMEOUT / 2,
        "the refused hook waited {took:?} for a relay slot"
    );
    assert_eq!(
        held.lock().unwrap().len(),
        super::RELAYS_PER_PANE,
        "the refused hook never reached the daemon's socket"
    );
    drop((child, reader));
}

fn owner(pane: &str, token: Option<&str>) -> super::StatusOwner {
    super::StatusOwner {
        pane_id: Some(pane.into()),
        agent_id: None,
        token: token.map(str::to_string),
    }
}

/// What the relay lets through, line by line: bare status events (written
/// again from their parsed form), the status a `question` carries without
/// its question, and nothing else.
#[test]
fn relayable_keeps_only_status_events() {
    let status = status_line("p");
    let question = serde_json::json!({
        "message_type": "question",
        "pane_id": "p",
        "token": "t",
        "hold": true,
        "event": serde_json::from_str::<serde_json::Value>(&status_line("p")).unwrap(),
    });
    let input = format!(
        "{status}\n{{\"message_type\":\"dispatch\",\"pane_id\":\"p\"}}\n{question}\n\n{{\"message_type\":\"inbox_announce\"}}\n{{\"x\":1}}\n[1]\n{{\"message_type\":\"{}\"}}\n",
        "a".repeat(80)
    );
    let out = super::relayable(input.as_bytes(), &owner("p", Some("t")));
    let lines: Vec<serde_json::Value> = out
        .lines
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in &lines {
        assert!(line.get("message_type").is_none(), "{line}");
        assert_eq!(line["event_type"], "thinking");
        assert_eq!(line["token"], "t");
        assert_eq!(line["pane_id"], "p");
    }
    assert_eq!(
        out.refused,
        vec![
            "message_type dispatch".to_string(),
            "message_type inbox_announce".to_string(),
            "not a status event".to_string(),
            "not a JSON object".to_string(),
            "message_type (unrecognised)".to_string(),
        ]
    );
}

/// A transport that never connects, counting its dials.
#[derive(Debug, Default)]
struct Unreachable(std::sync::atomic::AtomicUsize);

impl crate::agent_link::transport::LinkTransport for Unreachable {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                "nobody",
            ))
        })
    }

    fn describe(&self) -> String {
        "unreachable".into()
    }
}

/// An unreachable host is dialled once per backoff wait (100 ms doubling,
/// with jitter), not every 100 ms: about five dials in two seconds, where a
/// retry inside each attempt made twenty. A pane that has never attached
/// stays `starting` meanwhile: it has not lost a connection.
#[test]
fn reconnecting_backs_off_between_dials() {
    let transport = Arc::new(Unreachable::default());
    let launch = RemoteLaunch::new(
        Arc::clone(&transport) as Arc<dyn crate::agent_link::transport::LinkTransport>,
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("true".into()),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let dials = transport.0.load(Ordering::SeqCst);
    // 0, 0.1, 0.3, 0.7, 1.5 s (+ up to half again in jitter).
    assert!((2..=6).contains(&dials), "{dials} dials in 2 s");
    assert_eq!(launch.link_state(), super::LinkState::Starting);
    drop(pty);
}

/// The deck letting go of a stopped pane's child ends its session and runs
/// the launch's cleanup (for Substrate, deleting the actor) even while an
/// attached client still holds the pane's writer, and the daemon's shutdown
/// wait sees that cleanup finish.
#[test]
fn dropping_the_child_ends_the_session_while_the_writer_is_held() {
    let served = serve_host();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_flag = Arc::clone(&cleaned);
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(move || cleaned_flag.store(true, Ordering::SeqCst)),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("echo ready; exec cat".into()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        mut child,
        master,
        writer,
        mut reader,
        process_group,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");

    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    // An attached client's handle on the writer outlives the agent.
    let held_writer = writer;
    drop((child, master, reader));
    let deadline = Instant::now() + Duration::from_secs(10);
    assert_eq!(
        super::wait_for_cleanups(deadline),
        0,
        "the shutdown wait saw every cleanup finish"
    );
    assert!(
        cleaned.load(Ordering::SeqCst),
        "the cleanup ran while the writer was still held"
    );
    drop(held_writer);
}

/// A direct host's transport whose first dial leaves a blocking task on the
/// session's runtime that does not finish until the test lets it go, and
/// does not wait for it: as a Substrate state question abandons a token read
/// on a stalled mount.
#[derive(Debug)]
struct AbandonsRead {
    inner: DirectTransport,
    held: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl crate::agent_link::transport::LinkTransport for AbandonsRead {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        let held = self.held.lock().unwrap().take();
        Box::pin(async move {
            if let Some(held) = held {
                drop(tokio::task::spawn_blocking(move || {
                    let _ = held.recv();
                }));
            }
            self.inner.dial().await
        })
    }

    fn describe(&self) -> String {
        "abandons-read".into()
    }
}

/// Scenario: Start an agent on an in-process host whose transport left a blocking read on the session's runtime that never finishes, as a token read on a stalled mount does, then stop the agent. The session's cleanup runs and the daemon's shutdown wait sees it finish, instead of the session waiting on that read for as long as it stalls (Qodo 4885862221's pattern, in the session).
#[test]
fn a_session_ends_though_a_read_it_abandoned_never_finishes() {
    let served = serve_host();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_flag = Arc::clone(&cleaned);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let launch = RemoteLaunch::new(
        Arc::new(AbandonsRead {
            inner: DirectTransport::Unix(served.socket.clone()),
            held: std::sync::Mutex::new(Some(held)),
        }),
        false,
        None,
        Box::new(move || cleaned_flag.store(true, Ordering::SeqCst)),
    );
    let pty = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let crate::agent_pty::AgentPty {
        mut child,
        master,
        writer,
        mut reader,
        process_group,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");

    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    drop((child, master, writer, reader));
    let deadline = Instant::now() + Duration::from_secs(10);
    let pending = super::wait_for_cleanups(deadline);
    // Held until here: a session that waits on the read ends only now.
    drop(release);
    assert_eq!(
        pending, 0,
        "the session waited on the read it abandoned instead of finishing its cleanup"
    );
    assert!(cleaned.load(Ordering::SeqCst), "the cleanup ran");
}

/// Scenario: Start an agent on an in-process host, hold the launch's session, stop that generation and let go of it, then start the launch again. The second agent runs as generation 2 on the same session, and the host is stopped only once its last generation and the hold are gone (PRD #2662 M3).
#[test]
fn a_held_session_starts_the_next_generation_on_the_same_host() {
    let served = serve_host();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_flag = Arc::clone(&cleaned);
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(move || cleaned_flag.store(true, Ordering::SeqCst)),
    );
    let first = launch
        .start(start_command("echo first-generation; exec cat"))
        .expect("the first generation starts");
    let crate::agent_pty::AgentPty {
        mut child,
        master,
        writer,
        mut reader,
        process_group,
        ..
    } = first;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "first-generation");

    let hold = launch.hold().expect("a live session can be held");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    drop((child, master, writer, reader));
    assert!(
        !cleaned.load(Ordering::SeqCst),
        "a held session outlives its first generation"
    );

    let second = launch
        .start(start_command("echo second-generation; exec cat"))
        .expect("the next generation starts on the held session");
    let crate::agent_pty::AgentPty {
        mut child,
        mut reader,
        process_group,
        ..
    } = second;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "second-generation");
    drop(hold);
    assert!(
        !cleaned.load(Ordering::SeqCst),
        "the running generation keeps the session after the hold goes"
    );

    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    drop((child, reader));
    let deadline = Instant::now() + Duration::from_secs(10);
    assert_eq!(super::wait_for_cleanups(deadline), 0);
    assert!(
        cleaned.load(Ordering::SeqCst),
        "the session ends with its last generation"
    );
    assert!(
        launch.hold().is_none(),
        "an ended session cannot be held again"
    );
}

/// A status event from an actor names no telemetry run: the launch shim that
/// gives an agent started inside another its own run (PRD #1858) runs on the
/// daemon's machine, so a run and parent an event from an actor claims are
/// removed, and the daemon opens no run for them. The rest of its metadata
/// stays.
#[test]
fn a_relayed_status_names_no_nested_run() {
    use crate::telemetry::nested::{PARENT_METADATA_KEY, RUN_METADATA_KEY, of_event};

    let owner = super::StatusOwner {
        pane_id: Some("p1".into()),
        agent_id: Some("a1".into()),
        token: Some("t1".into()),
    };
    let claimed = serde_json::json!({
        "session_id": "s",
        "agent_type": "claude_code",
        "event_type": "session_start",
        "timestamp": "2026-12-19T00:00:00Z",
        "metadata": {
            RUN_METADATA_KEY: "fedcba9876543210fedcba9876543210",
            PARENT_METADATA_KEY: "0123456789abcdef0123456789abcdef",
            "kept": "yes",
        },
    });
    let direct: crate::event::AgentEvent = serde_json::from_value(claimed.clone()).unwrap();
    assert!(
        of_event(&direct).is_some(),
        "the claim is one the daemon would take"
    );

    let out = super::relayable(claimed.to_string().as_bytes(), &owner);
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    let relayed: crate::event::AgentEvent = serde_json::from_slice(&out.lines).unwrap();
    assert_eq!(of_event(&relayed), None);
    assert_eq!(
        relayed.metadata.keys().collect::<Vec<_>>(),
        ["kept"],
        "only the run's keys are removed"
    );
}

/// Scenario: Relay status hooks naming the link's pane, another pane, or no pane, with a temporary transcript path attached to an otherwise valid hook. Only the owner's statuses arrive with its identity, and no actor-supplied transcript path, rollout path or turn identifier reaches the daemon's hook socket.
#[test]
fn relayed_status_is_bound_to_the_links_own_pane() {
    use crate::claude_interrupt::CLAUDE_TRANSCRIPT_PATH_METADATA_KEY;
    use crate::codex_rollout_tail::{
        CODEX_TRANSCRIPT_PATH_METADATA_KEY, CODEX_TURN_ID_METADATA_KEY,
    };

    let dir = tempfile::tempdir().unwrap();
    let rollout = dir.path().join("rollout-remote-status.jsonl");
    std::fs::write(&rollout, "").unwrap();
    let owner = super::StatusOwner {
        pane_id: Some("p1".into()),
        agent_id: Some("a1".into()),
        token: Some("t1".into()),
    };
    let event = |extra: serde_json::Value| {
        let mut line = serde_json::json!({
            "session_id": "s",
            "agent_type": "claude_code",
            "event_type": "session_start",
            "timestamp": "2026-12-08T00:00:00Z",
        });
        for (k, v) in extra.as_object().unwrap() {
            line[k] = v.clone();
        }
        format!("{line}\n")
    };
    let input = [
        event(serde_json::json!({"metadata": {
            CODEX_TRANSCRIPT_PATH_METADATA_KEY: rollout.to_string_lossy(),
            CODEX_TURN_ID_METADATA_KEY: "remote-turn",
            CLAUDE_TRANSCRIPT_PATH_METADATA_KEY: rollout.to_string_lossy(),
        }})),
        event(serde_json::json!({"pane_id": "p1", "token": "t1", "agent_id": "a1"})),
        event(serde_json::json!({"pane_id": "other"})),
        event(serde_json::json!({"token": "t-other"})),
        event(serde_json::json!({"agent_id": "a-other"})),
        event(serde_json::json!({"pane_id": 7})),
    ]
    .concat();
    let out = super::relayable(input.as_bytes(), &owner);
    let lines: Vec<serde_json::Value> = out
        .lines
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    for line in &lines {
        assert_eq!(line["pane_id"], "p1");
        assert_eq!(line["token"], "t1");
        assert_eq!(line["agent_id"], "a1");
        for key in [
            CODEX_TRANSCRIPT_PATH_METADATA_KEY,
            CODEX_TURN_ID_METADATA_KEY,
            CLAUDE_TRANSCRIPT_PATH_METADATA_KEY,
        ] {
            assert!(
                line["metadata"].get(key).is_none(),
                "the remote status forwarded daemon-local rollout metadata {key}: {line}"
            );
        }
    }
    assert_eq!(
        out.refused,
        vec![
            "a status event for another pane".to_string(),
            "a status event with another capability".to_string(),
            "a status event for another agent".to_string(),
            "a status event for another pane".to_string(),
        ]
    );
    let paneless = super::relayable(input.as_bytes(), &super::StatusOwner::default());
    assert!(paneless.lines.is_empty());
    assert_eq!(paneless.refused.len(), 6);
    assert_eq!(
        super::StatusOwner::of(&[
            ("DOT_AGENT_DECK_PANE_ID".into(), "p1".into()),
            ("DOT_AGENT_DECK_AGENT_ID".into(), "a1".into()),
            ("DOT_AGENT_DECK_PANE_CAPABILITY".into(), "t1".into()),
        ]),
        owner
    );
}

/// Scenario: End one host's generation, then start a successor with the same pane id on another host. The successor's status reaches the daemon, but late statuses and delegate commands from the retired host, including claims carrying the successor's token, cause no daemon-side effect.
#[test]
fn a_hook_after_the_generation_exited_is_not_relayed() {
    let served = serve_host();
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&received);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut got = String::new();
            let _ = read_to_eof(&mut stream, &mut got);
            sink.lock().unwrap().push(got);
        }
    });
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        Some(daemon_hooks.clone()),
        Box::new(|| {}),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("echo ready; exec cat".into()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![
                ("DOT_AGENT_DECK_PANE_ID".into(), "remote-4".into()),
                (
                    "DOT_AGENT_DECK_PANE_CAPABILITY".into(),
                    "retired-token".into(),
                ),
            ],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        mut child,
        mut reader,
        process_group,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    let mut child = bounded("the kill's exit coming back over the link", move || {
        crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
        child
    });
    assert!(child.try_wait().unwrap().is_some(), "exited");

    let successor_host = serve_host();
    let successor = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(successor_host.socket.clone())),
        false,
        Some(daemon_hooks),
        Box::new(|| {}),
    );
    let (successor_command, successor_relay) =
        with_hook_relay(&successor_host, "echo SUCCESSOR; exec cat");
    let mut start = start_command(&successor_command);
    start.env = vec![
        ("DOT_AGENT_DECK_PANE_ID".into(), "remote-4".into()),
        ("DOT_AGENT_DECK_PANE_CAPABILITY".into(), "t".into()),
    ];
    let mut successor_pty = successor.start(start).unwrap();
    read_until(&mut successor_pty.reader, &mut String::new(), "SUCCESSOR");
    let mut current = bounded("sending the successor's hook", move || {
        let mut hook = crate::agent_host::test_support::connect_blocking(&successor_relay);
        writeln!(hook, "{}", status_line("remote-4")).unwrap();
        hook.shutdown(std::net::Shutdown::Write).unwrap();
        hook
    });
    let _current = bounded("the end of the successor's hook answer", move || {
        read_to_eof(&mut current, &mut String::new()).unwrap();
        current
    });
    assert_eq!(
        received.lock().unwrap().len(),
        1,
        "the successor's positive control must reach the daemon"
    );
    received.lock().unwrap().clear();

    // The retired generation's host, reached from outside any generation it
    // runs: what a process the retired generation left behind would do.
    let host_hook = served.dir.path().join("run").join("h.sock");
    let command = |token| {
        serde_json::json!({"message_type":"delegate",
        "pane_id":"remote-4", "token":token, "to":["worker"],
        "task":"RETIRED-LINK-MUST-NOT-DELEGATE", "timestamp":chrono::Utc::now()})
    };
    // The host may close it unread (audit M1), so the writes and the read
    // may fail; what counts is that nothing reaches the daemon.
    let late = format!(
        "{}\n{}\n{}\n",
        status_line("remote-4"),
        command("retired-token"),
        command("t")
    );
    let mut hook = bounded("sending the retired host's late hook", move || {
        let mut hook = std::os::unix::net::UnixStream::connect(&host_hook).unwrap();
        let _ = hook.write_all(late.as_bytes());
        let _ = hook.shutdown(std::net::Shutdown::Write);
        hook
    });
    let _hook = bounded("the end of the retired host's answer", move || {
        let _ = read_to_eof(&mut hook, &mut String::new());
        hook
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        received.lock().unwrap().is_empty(),
        "nothing reached the daemon"
    );
    drop((child, reader));
}

/// A host that is never reached before the first attach does not keep the
/// pane reconnecting for good: after [`super::FIRST_ATTACH_LIMIT`] the
/// session ends with the last reason it could not connect, the generation
/// ends with that line, and the launch's cleanup (for Substrate, deleting
/// the actor) runs. The agent never ran, so its start failed (PRD #2662
/// M9a), with that reason.
#[test]
fn a_host_never_reached_ends_the_session_after_the_first_attach_limit() {
    let transport = Arc::new(Unreachable::default());
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleaned_flag = Arc::clone(&cleaned);
    let launch = RemoteLaunch::new(
        Arc::clone(&transport) as Arc<dyn crate::agent_link::transport::LinkTransport>,
        false,
        None,
        Box::new(move || cleaned_flag.store(true, Ordering::SeqCst)),
    );
    let mut pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("true".into()),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .unwrap();
    let deadline = Instant::now() + super::FIRST_ATTACH_LIMIT + Duration::from_secs(10);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the session never gave up");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(launch.link_state(), super::LinkState::StartFailed);
    let why = launch.view().start_error.expect("the reason is kept");
    assert!(why.contains("could not be reached"), "{why}");
    let mut rest = Vec::new();
    pty.reader.read_to_end(&mut rest).unwrap();
    let rest = String::from_utf8_lossy(&rest);
    assert!(rest.contains("could not be reached"), "{rest}");
    assert!(rest.contains("nobody"), "the last reason: {rest}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cleaned.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "the cleanup never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A transport whose `before_dial` (a router identity's issuance) takes
/// longer than the dial's own limit, then dials a real host.
#[derive(Debug)]
struct SlowIdentity {
    inner: DirectTransport,
    delay: Duration,
}

impl crate::agent_link::transport::LinkTransport for SlowIdentity {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            tokio::time::sleep(self.delay).await;
            Ok(())
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        self.inner.dial()
    }

    fn describe(&self) -> String {
        "slow identity".into()
    }
}

/// A transport that dials only once `open` is notified.
#[derive(Debug)]
struct Gated {
    inner: DirectTransport,
    open: tokio::sync::Notify,
}

impl crate::agent_link::transport::LinkTransport for Gated {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.open.notified().await;
            Ok(())
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        self.inner.dial()
    }

    fn describe(&self) -> String {
        "gated".into()
    }
}

/// Scenario: Start an agent whose link cannot connect yet, and watch its link, letting the link connect while the watcher is still being told that it is starting. The watcher is told that the link connected, so a card does not stay at `Substrate · starting` for an agent that runs.
#[test]
fn a_link_that_connects_while_its_watcher_is_set_is_told_to_it() {
    use super::LinkState;
    let served = serve_host();
    let transport = Arc::new(Gated {
        inner: DirectTransport::Unix(served.socket.clone()),
        open: tokio::sync::Notify::new(),
    });
    let launch = Arc::new(RemoteLaunch::new(
        Arc::clone(&transport) as Arc<dyn crate::agent_link::transport::LinkTransport>,
        false,
        None,
        Box::new(|| {}),
    ));
    let _pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("cat".into()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let (tell, told) = std::sync::mpsc::channel();
    let weak = Arc::downgrade(&launch);
    launch.watch_link(Box::new(move |state| {
        if state == LinkState::Starting {
            transport.open.notify_one();
            let deadline = Instant::now() + Duration::from_secs(10);
            while weak
                .upgrade()
                .is_some_and(|l| l.link_state() == LinkState::Starting)
            {
                assert!(Instant::now() < deadline, "the link never connected");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let _ = tell.send(state);
    }));
    assert_eq!(
        told.recv_timeout(Duration::from_secs(10)),
        Ok(LinkState::Starting),
        "the first call says where the link stood"
    );
    assert_eq!(
        told.recv_timeout(Duration::from_secs(10)),
        Ok(LinkState::Connected),
        "the change made during that call is told too"
    );
}

/// Getting the identity a dial needs is not cut short by the dial's own,
/// shorter limit: a transport whose `before_dial` takes twice that limit
/// still attaches, and its agent runs.
#[test]
fn a_slow_identity_is_not_cut_short_by_the_dial_limit() {
    let served = serve_host();
    let launch = RemoteLaunch::new(
        Arc::new(SlowIdentity {
            inner: DirectTransport::Unix(served.socket.clone()),
            delay: super::CONNECT_LIMIT * 2,
        }),
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("echo ready; exec cat".into()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        child, mut reader, ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    assert_eq!(launch.link_state(), super::LinkState::Connected);
    drop((child, reader));
}

fn start_command(command: &str) -> RemoteStart {
    RemoteStart {
        agent_type: None,
        command: Some(command.into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: Vec::new(),
        rows: 24,
        cols: 80,
        role: None,
        receipt_spool: None,
    }
}

/// A paste larger than the host's 1 MiB of room, typed while the agent is
/// not reading, waits in the pane's writer rather than being dropped, and
/// once the agent reads it arrives byte for byte.
#[test]
fn a_large_paste_to_a_slow_reader_arrives_whole() {
    let served = serve_host();
    let out = served.dir.path().join("pasted");
    let paste: Vec<u8> = (0..(3 << 19) + 4321)
        .map(|i: usize| b'a' + (i % 26) as u8)
        .collect();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch
        .start(start_command(&format!(
            "stty raw -echo; echo READY; sleep 2; head -c {} > '{}'; echo WROTE",
            paste.len(),
            out.display()
        )))
        .expect("starts");
    let crate::agent_pty::AgentPty {
        child,
        mut writer,
        mut reader,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "READY");
    let typed = paste.clone();
    let typing = std::thread::spawn(move || writer.write_all(&typed).map(|()| writer));
    read_until(&mut reader, &mut seen, "WROTE");
    let _writer = typing.join().unwrap().expect("the whole paste was taken");
    assert_eq!(
        std::fs::read(&out).unwrap(),
        paste,
        "delivered byte for byte"
    );
    drop(child);
}

/// While keystrokes back up behind an agent that never reads, a kill still
/// reaches it over the link (the host reports the kill, rather than the
/// daemon giving up waiting for it), and the writer waiting for room is
/// released with an error.
#[test]
fn a_kill_gets_through_while_input_is_backed_up() {
    let served = serve_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch
        .start(start_command("stty raw -echo; echo READY; exec sleep 600"))
        .expect("starts");
    let crate::agent_pty::AgentPty {
        mut child,
        mut writer,
        mut reader,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "READY");
    let typing = std::thread::spawn(move || writer.write_all(&vec![b'x'; 4 << 20]));
    // Long enough for the window to fill and the writer to wait.
    std::thread::sleep(Duration::from_millis(500));
    assert!(!typing.is_finished(), "the writer waits for room");
    let started = Instant::now();
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert!(
        started.elapsed() < super::KILL_CONFIRM_LIMIT,
        "the kill was confirmed by the host: {:?}",
        started.elapsed()
    );
    assert!(
        !format!("{status:?}").contains("did not confirm"),
        "{status:?}"
    );
    let typed = typing.join().unwrap();
    assert!(typed.is_err(), "the waiting writer is released: {typed:?}");
}

/// A transport that hangs in `before_dial` for longer than the session's
/// first-attach limit.
#[derive(Debug)]
struct Hangs;

impl crate::agent_link::transport::LinkTransport for Hangs {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(std::future::pending())
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async { Err(std::io::Error::other("never dialled")) })
    }

    fn describe(&self) -> String {
        "hangs".into()
    }
}

/// An attempt still running at the first-attach limit is cut off there, so
/// the session ends when its message says it does: within the limit, not
/// one attempt's own bound later.
#[test]
fn the_first_attach_limit_holds_against_an_attempt_that_hangs() {
    let launch = RemoteLaunch::new(Arc::new(Hangs), false, None, Box::new(|| {}));
    let started = Instant::now();
    let mut pty = launch.start(start_command("true")).unwrap();
    assert_eq!(launch.link_state(), super::LinkState::Starting);
    let deadline = started + super::FIRST_ATTACH_LIMIT + Duration::from_secs(2);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(
            Instant::now() < deadline,
            "the session outlived its first-attach limit"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(launch.link_state(), super::LinkState::StartFailed);
}

/// A transport whose first dial fails with a reason, and whose later
/// attempts hang past the session's first-attach limit.
#[derive(Debug, Default)]
struct FailsThenHangs(std::sync::atomic::AtomicUsize);

impl crate::agent_link::transport::LinkTransport for FailsThenHangs {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        let first = self.0.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if first {
                return Ok(());
            }
            std::future::pending().await
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async { Err(std::io::Error::other("refused-for-a-reason")) })
    }

    fn describe(&self) -> String {
        "fails then hangs".into()
    }
}

/// When the first attach runs out while an attempt hangs, the pane says
/// why an earlier attempt failed, not only that the last one had not
/// finished.
#[test]
fn a_cut_off_attempt_keeps_the_earlier_reason() {
    let launch = RemoteLaunch::new(
        Arc::new(FailsThenHangs::default()),
        false,
        None,
        Box::new(|| {}),
    );
    let mut pty = launch.start(start_command("true")).unwrap();
    let deadline = Instant::now() + super::FIRST_ATTACH_LIMIT + Duration::from_secs(5);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the session never gave up");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut rest = Vec::new();
    pty.reader.read_to_end(&mut rest).unwrap();
    let rest = String::from_utf8_lossy(&rest);
    assert!(rest.contains("refused-for-a-reason"), "{rest}");
}

/// Tests that need the `e2e` build, whose host can hold its link down.
#[cfg(feature = "e2e")]
mod e2e_only {
    use super::*;

    /// Scenario: A daemon-side handler applies a delegate, then the host link is held down before its reply is written. Restoring the link must return that same reply to the waiting connection without applying the delegate a second time.
    #[test]
    fn a_delegate_reply_survives_a_cut_without_reapplying_the_command() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::mpsc;

        let served = serve_host();
        let daemon_hook = served.dir.path().join("daemon-hook.sock");
        let listener = std::os::unix::net::UnixListener::bind(&daemon_hook).unwrap();
        listener.set_nonblocking(true).unwrap();
        let applied = Arc::new(AtomicUsize::new(0));
        let effects = Arc::clone(&applied);
        let (committed, did_commit) = mpsc::channel();
        let (answer, may_answer) = mpsc::channel();
        let (answered, did_answer) = mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let finish = Arc::clone(&finished);
        let handler = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut may_answer = Some(may_answer);
            while Instant::now() < deadline && !finish.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    Err(_) => return,
                };
                let (back, request) = bounded("reading the delegate's request", move || {
                    let mut request = String::new();
                    read_to_eof(&mut stream, &mut request).unwrap();
                    (stream, request)
                });
                stream = back;
                let request: crate::event::DaemonMessage =
                    serde_json::from_str(request.trim()).unwrap();
                assert!(matches!(request, crate::event::DaemonMessage::Delegate(_)));
                effects.fetch_add(1, Ordering::SeqCst);
                let _ = committed.send(());
                if let Some(wait) = may_answer.take()
                    && wait.recv_timeout(Duration::from_secs(10)).is_err()
                {
                    return;
                }
                let reply = crate::event::DelegateResponse {
                    delivered: vec!["worker".into()],
                    message_ids: vec!["m-kept-command-result".into()],
                    ..Default::default()
                };
                writeln!(stream, "{}", serde_json::to_string(&reply).unwrap()).unwrap();
                let _ = answered.send(());
            }
        });
        let launch = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            Some(daemon_hook),
            Box::new(|| {}),
        );
        let (command, relay) = with_hook_relay(&served, "echo READY; exec cat");
        let mut start = start_command(&command);
        start.env = vec![
            ("DOT_AGENT_DECK_PANE_ID".into(), "remote-command".into()),
            (
                "DOT_AGENT_DECK_PANE_CAPABILITY".into(),
                "synthetic-token".into(),
            ),
        ];
        let mut pty = launch.start(start).unwrap();
        read_until(&mut pty.reader, &mut String::new(), "READY");
        let mut command = crate::agent_host::test_support::connect_blocking(&relay);
        let request = serde_json::json!({"message_type":"delegate",
            "pane_id":"remote-command", "token":"synthetic-token", "to":["worker"],
            "task":"APPLY-ONCE-2662", "timestamp":chrono::Utc::now()});
        // Validate the existing CLI wire shape before exercising transport.
        serde_json::from_value::<crate::event::DaemonMessage>(request.clone()).unwrap();
        writeln!(command, "{request}").unwrap();
        command.shutdown(std::net::Shutdown::Write).unwrap();
        let reached = did_commit.recv_timeout(Duration::from_secs(10));
        if reached.is_err() {
            finished.store(true, Ordering::SeqCst);
            handler.join().unwrap();
            panic!(
                "a valid actor delegate must reach its daemon handler before testing lost replies; applied={}",
                applied.load(Ordering::SeqCst)
            );
        }
        let cut = served
            .dir
            .path()
            .join("state")
            .join(crate::agent_host::E2E_DROP_LINK_FILE);
        std::fs::write(&cut, "hold reply").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while launch.link_state() != super::super::LinkState::Reconnecting {
            assert!(Instant::now() < deadline, "the cut must precede the reply");
            std::thread::sleep(Duration::from_millis(10));
        }
        answer.send(()).unwrap();
        did_answer.recv_timeout(Duration::from_secs(5)).unwrap();
        // Let the relay consume the EOF while its link is still held down.
        std::thread::sleep(Duration::from_millis(200));
        std::fs::remove_file(cut).unwrap();
        let reply = bounded("the end of the delegate's reply", move || {
            let mut reply = String::new();
            read_to_eof(&mut command, &mut reply).unwrap();
            reply
        });
        finished.store(true, Ordering::SeqCst);
        handler.join().unwrap();
        assert_eq!(
            applied.load(Ordering::SeqCst),
            1,
            "a lost reply must not apply a delegate twice"
        );
        let reply: crate::event::DelegateResponse = serde_json::from_str(reply.trim())
            .unwrap_or_else(|error| {
                panic!(
                    "the retained command reply must reach the waiting actor: {reply:?}: {error}"
                )
            });
        assert_eq!(reply.delivered, ["worker"]);
        assert_eq!(reply.message_ids, ["m-kept-command-result"]);
    }

    /// A pane that attached once and then lost its host reads `reconnecting`.
    /// Needs the `e2e` build, whose host can hold its link down.
    #[test]
    fn a_pane_that_lost_its_attached_host_is_reconnecting() {
        let served = serve_host();
        let launch = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        );
        let pty = launch
            .start(start_command("echo READY; exec sleep 600"))
            .expect("starts");
        let crate::agent_pty::AgentPty {
            child, mut reader, ..
        } = pty;
        let mut seen = String::new();
        read_until(&mut reader, &mut seen, "READY");
        assert_eq!(launch.link_state(), super::super::LinkState::Connected);
        // Hold the link down: the host drops it and refuses new ones.
        std::fs::write(
            served
                .dir
                .path()
                .join("state")
                .join(crate::agent_host::E2E_DROP_LINK_FILE),
            "",
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while launch.link_state() != super::super::LinkState::Reconnecting {
            assert!(Instant::now() < deadline, "{:?}", launch.link_state());
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(child);
    }
}

/// An agent or a capability the link's owner has none of is removed from a
/// relayed status event rather than passed on as the daemon's own.
#[test]
fn a_field_the_owner_lacks_is_not_relayed() {
    let event = serde_json::json!({
        "session_id": "s-1",
        "agent_type": "claude_code",
        "event_type": "thinking",
        "timestamp": "2026-12-08T00:00:00Z",
        "pane_id": "p",
        "agent_id": "a-from-the-sandbox",
        "token": "t-from-the-sandbox",
    });
    let out = super::relayable(format!("{event}\n").as_bytes(), &owner("p", None));
    let line: serde_json::Value =
        serde_json::from_slice(out.lines.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(line["pane_id"], "p");
    assert!(line.get("agent_id").is_none(), "{line}");
    assert!(line.get("token").is_none(), "{line}");
}

/// A host that speaks only the link version after this build's: it greets,
/// acknowledges every sequenced frame and counts the starts it is sent.
fn serve_incompatible_host() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use crate::agent_link::frame::{Frame, Hello, HostState, LINK_VERSION, Sequenced};
    use crate::agent_link::session;
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("host.sock");
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (bound_tx, bound_rx) = std::sync::mpsc::channel();
    let path = socket.clone();
    let started = Arc::clone(&starts);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::UnixListener::bind(&path).unwrap();
            bound_tx.send(()).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let started = Arc::clone(&started);
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(
                        crate::agent_link::transport::Metered::new(stream),
                    )
                    .await
                    else {
                        return;
                    };
                    let Ok(Frame::Attach(_)) = session::recv(&mut ws).await else {
                        return;
                    };
                    let hello = Frame::Hello(Hello {
                        link: LINK_VERSION + 1,
                        host_version: "other".into(),
                        boot_id: "other-boot".into(),
                        state: HostState::Empty,
                        generation: 0,
                        out_head: 0,
                        out_tail: 0,
                        in_applied: 0,
                        input: None,
                        ran: None,
                        reads_repositories: false,
                    });
                    if session::send(&mut ws, &hello).await.is_err() {
                        return;
                    }
                    while let Ok(frame) = session::recv(&mut ws).await {
                        if let Frame::Seq(seq, body) = frame {
                            if matches!(&body, Sequenced::Start(_)) {
                                started.fetch_add(1, Ordering::SeqCst);
                            }
                            if session::send(&mut ws, &Frame::Ack(seq)).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
    });
    bound_rx.recv().unwrap();
    (dir, socket, starts)
}

/// Scenario: Start an agent against a host whose dot-agent-deck speaks another version of the agent link. The start fails with an instruction to rebuild the agent image, and the host never receives it.
#[spec("substrate/host/005")]
#[test]
fn host_005_a_host_of_another_link_version_is_refused_before_the_start() {
    let (_dir, socket, starts) = serve_incompatible_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket)),
        false,
        None,
        Box::new(|| {}),
    );
    let explanation = match launch.start(start_command("must-not-start")) {
        Err(error) => error.to_string(),
        Ok(mut pty) => {
            let deadline = Instant::now() + Duration::from_secs(5);
            while pty.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                pty.child.try_wait().unwrap().is_some(),
                "an incompatible image must be refused, not kept running"
            );
            let mut output = String::new();
            pty.reader.read_to_string(&mut output).unwrap();
            output
        }
    };
    assert_eq!(starts.load(Ordering::SeqCst), 0, "refused before START");
    let explanation = explanation.to_lowercase();
    assert!(
        explanation.contains("rebuild") && explanation.contains("image"),
        "{explanation}"
    );
}

/// PRD #2662 with PRD #1886: a pane placed on an agent host is an agent's
/// pane whatever kind its start asked for, as a local agent's pane is. A
/// person's plain shell started in Substrate would otherwise be a
/// `PersonShell` pane; the registry's spawn forces it to `Agent` before the
/// host starts anything, and leaves a local spawn's kind as asked.
#[test]
fn a_pane_on_an_agent_host_is_spawned_as_an_agent_pane() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::control_plane::PaneKind;

    let served = serve_host();
    let registry = Arc::new(AgentPtyRegistry::new());
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    registry.run_next_agent_on(launch);
    let remote = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "kind-remote".into())],
            pane_kind: Some(PaneKind::PersonShell),
            ..SpawnOptions::default()
        })
        .expect("the remote pane starts");
    let local = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "kind-local".into())],
            pane_kind: Some(PaneKind::PersonShell),
            ..SpawnOptions::default()
        })
        .expect("the local pane starts");
    assert_eq!(
        registry.pane_kind_of_for_test(&remote),
        Some(PaneKind::Agent),
        "a pane on an agent host is an agent's pane"
    );
    assert_eq!(
        registry.pane_kind_of_for_test(&local),
        Some(PaneKind::PersonShell),
        "control: a local spawn keeps the kind its start asked for"
    );
    registry.shutdown_all();
}

/// Scenario: The host relays whole hooks, tagged with the generation it admitted each for or untagged, to a daemon running generations 1 and 2 of one pane, before and after each exits. A hook tagged with the newest running generation, or untagged while one runs, reaches the daemon's hook socket carrying that generation's own agent id and capability; one tagged with a replaced, unknown or exited generation is answered at once and nothing of it reaches the socket.
#[spec("substrate/host/010")]
#[test]
fn host_010_a_hook_tagged_with_an_older_generation_is_dropped() {
    use crate::agent_link::frame::{Event, Frame};
    use portable_pty::ExitStatus;
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let (got_tx, got) = std::sync::mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut text = String::new();
            let _ = read_to_eof(&mut stream, &mut text);
            for line in text.lines().filter(|l| !l.is_empty()) {
                let _ = got_tx.send(serde_json::from_str(line).unwrap());
            }
        }
    });
    let session = super::LinkSession::open(
        Arc::new(NeverAnswers),
        Some(socket),
        None,
        Box::new(|| {}),
        (24, 80),
        Arc::new(std::sync::Mutex::new(None)),
        None,
        None,
        Arc::new(super::NetState::default()),
    )
    .expect("the session opens");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    // A status event naming no agent or capability: the daemon fills them
    // in from the generation the hook is bound to.
    let line = serde_json::json!({
        "session_id": "s-10",
        "agent_type": "claude_code",
        "event_type": "thinking",
        "timestamp": "2026-12-08T00:00:00Z",
        "pane_id": "p-10",
    })
    .to_string()
        + "\n";
    let mut conn = 0;
    let mut hook = |generation: Option<u32>| -> Option<serde_json::Value> {
        conn += 1;
        runtime.block_on(session.core.hook_from_host(Event::hook_of(
            conn,
            line.as_bytes(),
            generation,
        )));
        let answered = runtime.block_on(async {
            let mut control = session.core.end.control_rx_for_test().lock().await;
            let mut answered = false;
            while let Ok(frame) = control.try_recv() {
                answered |=
                    matches!(frame, Frame::HookReply { conn: c, fin: true, .. } if c == conn);
            }
            answered
        });
        if answered {
            // A successful relay ends with the same reply as a dropped
            // hook. The fake daemon queues its receipt before closing, so
            // a fast successful completion still has a received event.
            return got.try_recv().ok();
        }
        Some(
            got.recv_timeout(Duration::from_secs(10))
                .expect("a hook that was not answered at once reaches the daemon"),
        )
    };
    let bound_to = |relayed: Option<serde_json::Value>| {
        relayed.map(|line| (line["agent_id"].clone(), line["token"].clone()))
    };
    let generation = |n: u32| {
        Some((
            serde_json::json!(format!("agent-{n}")),
            serde_json::json!(format!("token-{n}")),
        ))
    };

    let _first = session
        .start_generation(identity_spec(1, "p-10", "agent-1", "token-1"), None, true)
        .expect("generation 1 starts");
    assert_eq!(
        bound_to(hook(Some(1))),
        generation(1),
        "control: the running generation's hook"
    );
    // Generation 2 starts before generation 1's exit arrives.
    let _second = session
        .start_generation(identity_spec(2, "p-10", "agent-2", "token-2"), None, true)
        .expect("generation 2 starts");
    assert_eq!(
        bound_to(hook(Some(1))),
        None,
        "a hook of the replaced generation"
    );
    assert_eq!(
        bound_to(hook(Some(2))),
        generation(2),
        "the newest generation's hook"
    );
    assert_eq!(bound_to(hook(None)), generation(2), "an untagged hook");
    session.core.finish(1, ExitStatus::with_exit_code(0), None);
    assert_eq!(
        bound_to(hook(Some(1))),
        None,
        "the retired generation's hook"
    );
    assert_eq!(
        bound_to(hook(Some(3))),
        None,
        "a generation the daemon never started"
    );
    assert_eq!(
        bound_to(hook(Some(2))),
        generation(2),
        "the running generation's hook"
    );
    session.core.finish(2, ExitStatus::with_exit_code(0), None);
    assert_eq!(
        bound_to(hook(None)),
        None,
        "an untagged hook with nothing running"
    );
    assert_eq!(
        bound_to(hook(Some(2))),
        None,
        "the exited generation's hook"
    );
    session.end();
}

/// A transport whose dial never completes: the session stays `starting`,
/// so a test drives its [`super::Core`] without any host answering.
#[derive(Debug)]
struct NeverAnswers;

impl crate::agent_link::transport::LinkTransport for NeverAnswers {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(std::future::pending())
    }

    fn describe(&self) -> String {
        "never answers".into()
    }
}

/// The start of generation `generation` of pane `pane`, started with
/// agent id `agent` and hook capability `token`.
fn identity_spec(generation: u32, pane: &str, agent: &str, token: &str) -> super::StartSpec {
    super::StartSpec {
        generation,
        agent_type: Some("claude_code".into()),
        command: Some("cat".into()),
        shell: None,
        cwd: None,
        env: vec![
            ("DOT_AGENT_DECK_PANE_ID".into(), pane.into()),
            ("DOT_AGENT_DECK_AGENT_ID".into(), agent.into()),
            ("DOT_AGENT_DECK_PANE_CAPABILITY".into(), token.into()),
        ],
        rows: 24,
        cols: 80,
        role: None,
        allow: Vec::new(),
        allow_revision: 0,
        checkout: None,
    }
}

/// Scenario: Start generation 1 of a pane, then generation 2 before generation 1's exit arrives, and have the host open a connection for each. Generation 1's connection, opened while it was the newest, is bound to its own pane capability; once generation 2 has started, generation 1's connection is refused rather than bound to generation 2's capability, and generation 2's is bound to its own.
#[spec("substrate/host/011")]
#[test]
fn host_011_a_replaced_generation_never_gets_its_successors_identity() {
    use crate::agent_link::frame::ConnKind;
    let bound = Arc::new(std::sync::Mutex::new(Vec::<
        crate::control_plane::BoundCaller,
    >::new()));
    let sink = Arc::clone(&bound);
    let service: super::conns::AgentAttachService = Arc::new(move |_stream, caller| {
        sink.lock().unwrap().push(caller);
    });
    let session = super::LinkSession::open(
        Arc::new(NeverAnswers),
        None,
        Some(service),
        Box::new(|| {}),
        (24, 80),
        Arc::new(std::sync::Mutex::new(None)),
        None,
        None,
        Arc::new(super::NetState::default()),
    )
    .expect("the session opens");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let _first = session
        .start_generation(identity_spec(1, "p-11", "agent-1", "token-1"), None, true)
        .expect("generation 1 starts");
    session.core.open_conn(1, ConnKind::Attach, 1);
    assert_eq!(
        bound
            .lock()
            .unwrap()
            .drain(..)
            .map(|c| c.token)
            .collect::<Vec<_>>(),
        vec![Some("token-1".to_string())],
        "control: the running generation's connection is bound to it"
    );

    // Generation 2 starts; generation 1's exit has not arrived.
    let _second = session
        .start_generation(identity_spec(2, "p-11", "agent-2", "token-2"), None, true)
        .expect("generation 2 starts");
    session.core.open_conn(2, ConnKind::Attach, 1);
    assert!(
        bound.lock().unwrap().is_empty(),
        "a connection of the replaced generation was bound: {:?}",
        bound.lock().unwrap()
    );
    session.core.open_conn(3, ConnKind::Attach, 2);
    assert_eq!(
        bound
            .lock()
            .unwrap()
            .drain(..)
            .map(|c| c.token)
            .collect::<Vec<_>>(),
        vec![Some("token-2".to_string())],
        "the newest generation's connection is bound to its own capability"
    );
    session.end();
}

/// PRD #2662 M4: a [`crate::agent_link::transport::Sleeper`] that records its
/// calls in order, can hold a suspend until the test lets it go, and fails a
/// suspend or a resume with the reason the test sets.
#[derive(Debug)]
struct FakeSleeper {
    calls: std::sync::Mutex<Vec<&'static str>>,
    /// Permits a suspend waits for; [`FakeSleeper::new`] gives it plenty.
    gate: tokio::sync::Semaphore,
    fail_suspend: std::sync::Mutex<Option<String>>,
    fail_resume: std::sync::Mutex<Option<String>>,
    hints: std::sync::Mutex<Vec<crate::agent_link::transport::SuspendHint>>,
    /// What [`Sleeper::asleep_after_failed_suspend`] answers.
    after_failed_suspend: std::sync::Mutex<crate::agent_link::transport::AfterFailedSuspend>,
    /// Permits a resume waits for; [`FakeSleeper::new`] gives it plenty.
    resume_gate: tokio::sync::Semaphore,
    /// Permits a state question after a failed suspend waits for;
    /// [`FakeSleeper::new`] gives it plenty.
    reconcile_gate: tokio::sync::Semaphore,
}

impl FakeSleeper {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: std::sync::Mutex::new(Vec::new()),
            gate: tokio::sync::Semaphore::new(1 << 20),
            fail_suspend: std::sync::Mutex::new(None),
            fail_resume: std::sync::Mutex::new(None),
            hints: std::sync::Mutex::new(Vec::new()),
            after_failed_suspend: std::sync::Mutex::new(
                crate::agent_link::transport::AfterFailedSuspend::Awake,
            ),
            resume_gate: tokio::sync::Semaphore::new(1 << 20),
            reconcile_gate: tokio::sync::Semaphore::new(1 << 20),
        })
    }

    /// Hold every later state question after a failed suspend, once it has
    /// been asked, until [`Self::release_reconciles`].
    fn hold_reconciles(&self) {
        let open = self.reconcile_gate.available_permits();
        self.reconcile_gate.forget_permits(open);
    }

    fn release_reconciles(&self) {
        self.reconcile_gate.add_permits(1 << 20);
    }

    fn answer_after_failed_suspend(
        &self,
        answer: crate::agent_link::transport::AfterFailedSuspend,
    ) {
        *self.after_failed_suspend.lock().unwrap() = answer;
    }

    /// Hold every later resume, once it has been called, until
    /// [`Self::release_resumes`].
    fn hold_resumes(&self) {
        let open = self.resume_gate.available_permits();
        self.resume_gate.forget_permits(open);
    }

    fn release_resumes(&self) {
        self.resume_gate.add_permits(1 << 20);
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self, call: &str) -> usize {
        self.calls().iter().filter(|c| **c == call).count()
    }

    /// Hold every later suspend until [`Self::release`].
    fn close_gate(&self) {
        let open = self.gate.available_permits();
        self.gate.forget_permits(open);
    }

    fn release(&self) {
        self.gate.add_permits(1 << 20);
    }
}

impl crate::agent_link::transport::Sleeper for FakeSleeper {
    fn suspend(
        &self,
        hint: crate::agent_link::transport::SuspendHint,
    ) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("suspend-start");
            self.hints.lock().unwrap().push(hint);
            let _permit = self.gate.acquire().await.expect("the gate stays open");
            self.calls.lock().unwrap().push("suspend-end");
            match self.fail_suspend.lock().unwrap().clone() {
                Some(why) => Err(why),
                None => Ok(()),
            }
        })
    }

    fn resume(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("resume");
            let _permit = self
                .resume_gate
                .acquire()
                .await
                .expect("the gate stays open");
            match self.fail_resume.lock().unwrap().clone() {
                Some(why) => Err(why),
                None => Ok(()),
            }
        })
    }

    fn asleep_after_failed_suspend(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<'_, crate::agent_link::transport::AfterFailedSuspend>
    {
        Box::pin(async move {
            self.calls.lock().unwrap().push("reconcile");
            let _permit = self
                .reconcile_gate
                .acquire()
                .await
                .expect("the gate stays open");
            *self.after_failed_suspend.lock().unwrap()
        })
    }
}

/// A direct host's transport that counts its dials.
#[derive(Debug)]
struct CountingDials {
    inner: DirectTransport,
    dials: std::sync::atomic::AtomicUsize,
    /// While set, every dial is refused, as a router that cannot reach the
    /// host would refuse it.
    refuse: AtomicBool,
    /// While set, every dial goes to this host instead, as a router reaching
    /// an actor whose host was replaced would.
    elsewhere: std::sync::Mutex<Option<DirectTransport>>,
    /// How its host ended, as its transport learns it, and how often it was
    /// asked.
    ended: std::sync::Mutex<Option<HostEnd>>,
    asked: std::sync::atomic::AtomicUsize,
}

impl crate::agent_link::transport::LinkTransport for CountingDials {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        self.dials.fetch_add(1, Ordering::SeqCst);
        if self.refuse.load(Ordering::SeqCst) {
            return Box::pin(async {
                Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "the router cannot reach the host",
                ))
            });
        }
        if let Some(other) = self.elsewhere.lock().unwrap().clone() {
            return Box::pin(async move { other.dial().await });
        }
        self.inner.dial()
    }

    fn ended(&self) -> crate::agent_link::transport::BoxFuture<'_, Option<HostEnd>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { self.ended.lock().unwrap().clone() })
    }

    fn describe(&self) -> String {
        "counting".into()
    }
}

/// A launch on `served`'s host that sleeps by `sleeper`, counting its dials.
fn sleeping_launch(
    served: &Served,
    sleeper: &Arc<FakeSleeper>,
    cleaned: &Arc<AtomicBool>,
) -> (RemoteLaunch, Arc<CountingDials>) {
    let transport = Arc::new(CountingDials {
        inner: DirectTransport::Unix(served.socket.clone()),
        dials: std::sync::atomic::AtomicUsize::new(0),
        refuse: AtomicBool::new(false),
        elsewhere: std::sync::Mutex::new(None),
        ended: std::sync::Mutex::new(None),
        asked: std::sync::atomic::AtomicUsize::new(0),
    });
    let cleaned = Arc::clone(cleaned);
    let launch = RemoteLaunch::new(
        Arc::clone(&transport) as Arc<dyn crate::agent_link::transport::LinkTransport>,
        false,
        None,
        Box::new(move || cleaned.store(true, Ordering::SeqCst)),
    )
    .with_sleeper(Arc::clone(sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>);
    (launch, transport)
}

/// Wait until `launch`'s link reads `state`.
fn wait_link(launch: &RemoteLaunch, state: super::LinkState) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while launch.link_state() != state {
        assert!(
            Instant::now() < deadline,
            "the link never read {state:?}: {:?}",
            launch.link_state()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Wait until `sleeper` has made `n` calls of `call`.
fn wait_calls(sleeper: &FakeSleeper, call: &str, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while sleeper.count(call) < n {
        assert!(
            Instant::now() < deadline,
            "no {n} {call}: {:?}",
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Scenario: Start an agent on an in-process host whose launch can sleep through a fake sleeper, ask it to sleep, then wake it by mail, by typing, while its suspend is still running, after a failed suspend, and after a failed resume. The link reads asleep and dials nothing while it sleeps, a wake resumes only after the suspend returned and then reconnects, a failed suspend leaves it awake, a failed resume shows `wake failed` with its reason and a line in the pane, and a person's retry goes at once while mail's waits out the backoff. A long reason of Substrate's for a failed wake stays framed as outside text in the agent's record, and reads without the frame in the pane.
#[spec("substrate/sleep/003")]
#[test]
fn sleep_003_the_link_sleeps_and_wakes_in_order_and_never_dials_asleep() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    assert!(!launch.try_sleep(), "a launch not started cannot sleep");
    let crate::agent_pty::AgentPty {
        child,
        mut writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);

    // Asleep: no dial for as long as it sleeps.
    assert!(launch.try_sleep(), "a connected, idle link may sleep");
    wait_link(&launch, LinkState::Asleep);
    assert_eq!(launch.view().badge(), "Substrate · asleep");
    assert!(!launch.try_sleep(), "a sleeping link is not asked again");
    let dials = transport.dials.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials,
        "no dial while asleep"
    );
    assert_eq!(sleeper.calls(), ["suspend-start", "suspend-end"]);

    // Mail wakes it: resume, then a dial.
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(
        sleeper.calls(),
        ["suspend-start", "suspend-end", "resume"],
        "one resume, after the suspend"
    );
    assert!(
        transport.dials.load(Ordering::SeqCst) > dials,
        "it dials again"
    );

    // Typing wakes it, and the keystrokes arrive after the wake.
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    writer.write_all(b"typed-while-asleep\n").unwrap();
    wait_link(&launch, LinkState::Connected);
    // The terminal's echo and then `cat`'s copy: a copy still on its way
    // would be activity, which the next sleep gives way to.
    read_until(
        &mut reader,
        &mut seen,
        "typed-while-asleep\r\ntyped-while-asleep\r\n",
    );
    assert_eq!(sleeper.count("resume"), 2);

    // A wake during the suspend resumes only once the suspend returned.
    sleeper.close_gate();
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "suspend-start", 3);
    launch.wake(WakeTrigger::Delivery);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        sleeper.count("resume"),
        2,
        "no resume before the suspend returned"
    );
    sleeper.release();
    wait_calls(&sleeper, "resume", 3);
    wait_link(&launch, LinkState::Connected);
    let calls = sleeper.calls();
    assert_eq!(
        &calls[calls.len() - 3..],
        ["suspend-start", "suspend-end", "resume"]
    );

    // A failed suspend leaves it awake, with no resume.
    *sleeper.fail_suspend.lock().unwrap() = Some("the snapshot failed".into());
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "suspend-end", 4);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 3, "nothing to resume");
    assert_eq!(launch.view().wake_error, None);
    *sleeper.fail_suspend.lock().unwrap() = None;

    // A failed resume: `wake failed`, its reason, and a line in the pane.
    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::WakeFailed);
    let view = launch.view();
    assert_eq!(view.badge(), "Substrate · wake failed");
    assert_eq!(
        view.wake_error.as_deref(),
        Some("the cluster has no room for the agent")
    );
    read_until(
        &mut reader,
        &mut seen,
        "the agent could not be woken: the cluster has no room for the agent",
    );
    let resumes = sleeper.count("resume");

    // Mail inside the backoff does not retry; a person does, at once.
    launch.wake(WakeTrigger::Delivery);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        sleeper.count("resume"),
        resumes,
        "mail waits out the backoff"
    );
    launch.wake(WakeTrigger::Person);
    wait_calls(&sleeper, "resume", resumes + 1);
    wait_link(&launch, LinkState::WakeFailed);

    // A long reason of Substrate's: the record, which `daemon status` prints
    // to an agent, keeps it framed though it is cut; the pane shows a person
    // the words alone.
    let long = format!("SENTINEL {}", "x".repeat(400));
    let why = crate::untrusted_text::mark_substrate_text(&long);
    *sleeper.fail_resume.lock().unwrap() = Some(format!("no room: {why}"));
    launch.wake(WakeTrigger::Person);
    wait_calls(&sleeper, "resume", resumes + 2);
    read_until(
        &mut reader,
        &mut seen,
        "could not be woken: no room: SENTINEL x",
    );
    let recorded = launch.view().wake_error.expect("the wake failed");
    assert!(
        recorded.starts_with("no room: [UNTRUSTED-SUBSTRATE-TEXT: SENTINEL x")
            && recorded.ends_with("x :END-UNTRUSTED-SUBSTRATE-TEXT]"),
        "{recorded}"
    );
    assert!(!seen.contains("UNTRUSTED"), "{seen}");

    // Past the backoff, mail retries, and a resume that works reconnects.
    *sleeper.fail_resume.lock().unwrap() = None;
    std::thread::sleep(super::WAKE_RETRY_MAX + Duration::from_millis(100));
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(launch.view().wake_error, None);
    drop((child, writer, reader));
}

/// Scenario: Mail is handed to a sleeping agent's inbox waiter, which wakes it once, and that wake fails; a second batch arrives while the wake waits out its backoff. Nothing else asks for a wake, as the batches are no longer queued, yet once the backoff ends the link tries again by itself and, the cluster having room now, the agent wakes and reconnects (Qodo finding 2).
#[test]
fn a_failed_delivery_wake_is_retried_after_its_backoff_without_another_ask() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);

    // The batch's one wake fails.
    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(sleeper.count("resume"), 1);
    // A second batch inside the backoff is held back, as before.
    launch.wake(WakeTrigger::Delivery);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sleeper.count("resume"), 1, "mail waits out the backoff");

    // Past the backoff the link retries with no further ask.
    *sleeper.fail_resume.lock().unwrap() = None;
    let deadline = Instant::now() + super::WAKE_RETRY_FIRST + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the delivery's wake was never retried: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 2);
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep, and the suspend's answer is lost (it errs) although the host did go to sleep. The link asks whether the host is asleep anyway; told it is, it shows the agent asleep and does not dial it, and the next wake resumes it. When a wake was asked while that suspend ran, it is kept: the host is resumed as soon as the suspend returns (Qodo finding 9).
#[test]
fn a_suspend_whose_answer_was_lost_but_committed_is_asleep_and_keeps_its_wake() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    *sleeper.fail_suspend.lock().unwrap() = Some("DeadlineExceeded: the call took too long".into());
    sleeper.answer_after_failed_suspend(crate::agent_link::transport::AfterFailedSuspend::Asleep);

    // The answer is lost, the host is asleep: asleep, and no dial.
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    assert_eq!(sleeper.count("reconcile"), 1);
    let dials = transport.dials.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(launch.link_state(), LinkState::Asleep);
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials,
        "a host that may be asleep is not dialled"
    );
    assert_eq!(sleeper.count("resume"), 0);
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 1, "woken by a resume");

    // A wake asked while that suspend ran is kept.
    sleeper.close_gate();
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "suspend-start", 2);
    launch.wake(WakeTrigger::Delivery);
    sleeper.release();
    wait_calls(&sleeper, "resume", 2);
    wait_link(&launch, LinkState::Connected);

    // Told the host is awake, a failed suspend leaves it awake, as before.
    sleeper.answer_after_failed_suspend(crate::agent_link::transport::AfterFailedSuspend::Awake);
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "reconcile", 3);
    wait_link(&launch, LinkState::Connected);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sleeper.count("resume"), 2, "nothing to resume");
    drop((child, writer, reader));
}

/// Scenario: A person's wake of a sleeping agent fails, and mail is handed to the agent's inbox waiter while that wake waits out its backoff, so the mail's one wake is held back. Nothing asks again, yet once the backoff ends the link retries by itself and the agent wakes (review R8-2).
#[test]
fn a_delivery_inside_a_person_wakes_backoff_is_retried_after_it() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);

    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    launch.wake(WakeTrigger::Person);
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(sleeper.count("resume"), 1);
    launch.wake(WakeTrigger::Delivery);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(sleeper.count("resume"), 1, "mail waits out the backoff");

    *sleeper.fail_resume.lock().unwrap() = None;
    let deadline = Instant::now() + super::WAKE_RETRY_FIRST + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the mail's wake was never retried: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 2);
    drop((child, writer, reader));
}

/// Scenario: A person's wake of a sleeping agent is in flight when mail is handed to the agent's inbox waiter, and then that wake fails. The mail still needs the host, so once the backoff ends the link retries by itself and the agent wakes (review R8-2, audit A7-2).
#[test]
fn a_delivery_while_a_person_wake_is_in_flight_is_retried_if_that_wake_fails() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);

    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    sleeper.hold_resumes();
    launch.wake(WakeTrigger::Person);
    wait_calls(&sleeper, "resume", 1);
    wait_link(&launch, LinkState::Waking);
    launch.wake(WakeTrigger::Delivery);
    sleeper.release_resumes();
    wait_link(&launch, LinkState::WakeFailed);

    *sleeper.fail_resume.lock().unwrap() = None;
    let deadline = Instant::now() + super::WAKE_RETRY_FIRST + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the mail's wake was never retried: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 2);
    drop((child, writer, reader));
}

/// Scenario: Mail's wake of a sleeping agent fails, and during the backoff the mail is retired (cancelled), so no work for the agent needs its host any more. The backoff ends without the link retrying the wake. Later another piece of work that does need the host asks again; its wake fails too, and that one is retried by the link once its backoff ends, and the agent wakes (audit A7-3).
#[test]
fn a_retired_delivery_disarms_the_links_wake_retries() {
    use super::LinkState;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);

    let needed = Arc::new(AtomicBool::new(true));
    let need: super::DeliveryNeed = {
        let needed = Arc::clone(&needed);
        Arc::new(move || needed.load(Ordering::SeqCst))
    };
    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    launch.wake_for_delivery(Arc::clone(&need));
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(sleeper.count("resume"), 1);

    // The mail is retired: past the backoff, nothing is retried.
    needed.store(false, Ordering::SeqCst);
    std::thread::sleep(super::WAKE_RETRY_FIRST + Duration::from_secs(1));
    assert_eq!(
        sleeper.count("resume"),
        1,
        "a wake nothing needs was retried: {:?}",
        sleeper.calls()
    );
    assert_eq!(launch.link_state(), LinkState::WakeFailed);

    // Work that needs the host asks again (past the backoff, so at once);
    // its failed wake is retried by the link.
    needed.store(true, Ordering::SeqCst);
    launch.wake_for_delivery(Arc::clone(&need));
    wait_calls(&sleeper, "resume", 2);
    wait_link(&launch, LinkState::WakeFailed);
    *sleeper.fail_resume.lock().unwrap() = None;
    let deadline = Instant::now() + super::WAKE_RETRY_MAX + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the live delivery's wake was never retried: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 3);
    drop((child, writer, reader));
}

/// Scenario: Mail's wake of a sleeping agent fails, and during the backoff that mail is retired. As the backoff ends, while the link is checking whether anything still needs the host, another batch is handed to the agent's inbox waiter and asks for a wake, and that wake fails too. The new batch's need is kept, so once the next backoff ends the link retries by itself and the agent wakes (review R9-1).
#[test]
fn a_delivery_arriving_while_the_link_checks_a_retired_one_is_still_retried() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);

    let core = Arc::downgrade(&launch.live_session().expect("a live session").core);
    let needed = Arc::new(AtomicBool::new(true));
    let interject = Arc::new(AtomicBool::new(false));
    let need: super::DeliveryNeed = {
        let needed = Arc::clone(&needed);
        let interject = Arc::clone(&interject);
        Arc::new(move || {
            let answer = needed.load(Ordering::SeqCst);
            if interject.swap(false, Ordering::SeqCst) {
                // A new batch's wake lands after this answer was read and
                // before the link acts on it.
                needed.store(true, Ordering::SeqCst);
                if let Some(core) = core.upgrade() {
                    core.wake(WakeTrigger::Delivery);
                }
            }
            answer
        })
    };
    *sleeper.fail_resume.lock().unwrap() = Some("the cluster has no room for the agent".into());
    launch.wake_for_delivery(need);
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(sleeper.count("resume"), 1);

    // The first batch is retired; the second arrives as the backoff ends.
    needed.store(false, Ordering::SeqCst);
    interject.store(true, Ordering::SeqCst);
    wait_calls(&sleeper, "resume", 2);
    wait_link(&launch, LinkState::WakeFailed);
    assert!(!interject.load(Ordering::SeqCst), "the batch arrived");

    // The second batch still needs the host: its failed wake is retried.
    *sleeper.fail_resume.lock().unwrap() = None;
    let deadline = Instant::now() + super::WAKE_RETRY_MAX + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the new batch's wake was never retried: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 3);
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep, its suspend errs and whether the host is asleep cannot be read, so the link asks again later, and that later question hangs, as a stalled control plane's would. A person shows the pane meanwhile: the host is resumed and reconnected at once, without waiting for the hanging question (review R9-4).
#[test]
fn a_persons_wake_does_not_wait_for_a_hanging_state_question() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    *sleeper.fail_suspend.lock().unwrap() = Some("DeadlineExceeded: the call took too long".into());
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);

    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    sleeper.hold_reconciles();
    wait_calls(&sleeper, "reconcile", 2);

    // The question hangs; a person's wake goes ahead of it.
    launch.wake(WakeTrigger::Person);
    let deadline = Instant::now() + Duration::from_secs(5);
    while launch.link_state() != LinkState::Connected {
        assert!(
            Instant::now() < deadline,
            "the wake waited for the hanging question: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sleeper.count("resume"), 1, "woken by a resume");
    sleeper.release_reconciles();
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep, its suspend errs, and whether the host is asleep cannot be read either. The link shows the agent asleep and does not dial it, and asks again later; told then that the host is awake, it dials it with no resume. When it cannot be read again, a person's wake still resumes the host and reconnects (audit A7-1).
#[test]
fn a_suspend_whose_outcome_cannot_be_read_is_not_dialled_and_is_asked_again() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    *sleeper.fail_suspend.lock().unwrap() = Some("DeadlineExceeded: the call took too long".into());
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);

    // Unknown: shown asleep, not dialled, and asked again.
    let dials = transport.dials.load(Ordering::SeqCst);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    wait_calls(&sleeper, "reconcile", 2);
    assert_eq!(launch.link_state(), LinkState::Asleep);
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials,
        "a host that may be asleep is not dialled"
    );
    assert_eq!(sleeper.count("resume"), 0);

    // Read as awake at last: dialled, with no resume.
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Awake);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 0, "nothing to resume");

    // Unknown again: a person's wake resumes it.
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);
    let reconciles = sleeper.count("reconcile");
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "reconcile", reconciles + 1);
    wait_link(&launch, LinkState::Asleep);
    launch.wake(WakeTrigger::Person);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 1, "woken by a resume");
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep after the deck lost its control endpoint, so the suspend errs and whether the host is asleep cannot be read, while the router still reaches the running host. The link shows the agent asleep and dials nothing until a wake is asked; then the resume fails too, and one attach through the router restores the link: connected, awake, with no wake error, and typing reaches the agent (Qodo finding 4884343857).
#[test]
fn a_wake_reaches_a_running_host_through_the_router_when_the_control_plane_is_gone() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        mut writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    let gone = "Unavailable: the control endpoint cannot be reached".to_string();
    *sleeper.fail_suspend.lock().unwrap() = Some(gone.clone());
    *sleeper.fail_resume.lock().unwrap() = Some(gone);
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);

    // No connection is attempted before a wake is asked.
    let dials = transport.dials.load(Ordering::SeqCst);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    wait_calls(&sleeper, "reconcile", 2);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(launch.link_state(), LinkState::Asleep);
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials,
        "a host whose state is unknown is not dialled before a wake is asked"
    );
    assert_eq!(sleeper.count("resume"), 0);

    // A wake: the resume fails, and one attach through the router restores
    // the link.
    launch.wake(WakeTrigger::Person);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 1, "the resume is tried first");
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials + 1,
        "one attach through the router"
    );
    assert_eq!(launch.wake_error(), None, "no wake error once attached");
    assert!(!launch.sleeping(), "the agent reads awake");
    writer.write_all(b"typed-after-wake\n").unwrap();
    writer.flush().unwrap();
    read_until(&mut reader, &mut seen, "typed-after-wake");
    let reconciles = sleeper.count("reconcile");
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        sleeper.count("reconcile"),
        reconciles,
        "a host reached is no longer asked about"
    );
    assert_eq!(launch.link_state(), LinkState::Connected);
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep after the deck lost its control endpoint, and the router cannot reach the host either. Mail asks for a wake: the resume fails, one attach through the router fails, and the agent reads `wake failed` with the resume's reason. More mail inside the backoff is held back; once the backoff ends the link retries by itself, again with one attach; when the router reaches the host again, a person's wake restores the link (Qodo finding 4884343857).
#[test]
fn a_wake_that_neither_the_control_plane_nor_the_router_can_perform_fails_and_is_retried() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    let gone = "Unavailable: the control endpoint cannot be reached".to_string();
    *sleeper.fail_suspend.lock().unwrap() = Some(gone.clone());
    *sleeper.fail_resume.lock().unwrap() = Some(gone);
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);
    transport.refuse.store(true, Ordering::SeqCst);

    let dials = transport.dials.load(Ordering::SeqCst);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    wait_calls(&sleeper, "reconcile", 2);
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials);

    // Mail's wake: the resume fails, one attach fails, `wake failed`.
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(sleeper.count("resume"), 1);
    assert_eq!(
        transport.dials.load(Ordering::SeqCst),
        dials + 1,
        "one bounded attach through the router"
    );
    let why = launch.wake_error().expect("the wake failure is kept");
    assert!(why.contains("control endpoint"), "{why}");

    // More mail inside the backoff is held back: no resume, no dial.
    launch.wake(WakeTrigger::Delivery);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sleeper.count("resume"), 1, "held back by the backoff");
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials + 1);

    // The backoff ends: the link retries by itself, again with one attach.
    wait_calls(&sleeper, "resume", 2);
    let deadline = Instant::now() + Duration::from_secs(20);
    while transport.dials.load(Ordering::SeqCst) < dials + 2 {
        assert!(Instant::now() < deadline, "the retry made no attach");
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_link(&launch, LinkState::WakeFailed);
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials + 2);

    // The router reaches the host again: a person's wake restores the link.
    transport.refuse.store(false, Ordering::SeqCst);
    launch.wake(WakeTrigger::Person);
    wait_link(&launch, LinkState::Connected);
    assert_eq!(launch.wake_error(), None);
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host is put to sleep after the deck lost its control endpoint, so the suspend errs and whether the host is asleep cannot be read; meanwhile the host restarts, losing the agent. A wake's resume fails and its one attach through the router reaches the restarted host: the link reads failed with the restart as its reason, the agent's generation ends, and nothing retries the wake (review R10-2, audit A9-1).
#[test]
fn a_wake_that_reaches_a_restarted_host_through_the_router_fails_for_good() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        mut child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    let gone = "Unavailable: the control endpoint cannot be reached".to_string();
    *sleeper.fail_suspend.lock().unwrap() = Some(gone.clone());
    *sleeper.fail_resume.lock().unwrap() = Some(gone);
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    wait_calls(&sleeper, "reconcile", 2);

    // The host restarts: the router now reaches a host with another boot.
    let restarted = serve_host();
    *transport.elsewhere.lock().unwrap() = Some(DirectTransport::Unix(restarted.socket.clone()));
    let dials = transport.dials.load(Ordering::SeqCst);
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::Failed);
    assert_eq!(sleeper.count("resume"), 1);
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials + 1);

    // The agent's generation ends with the restart's reason.
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the generation never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).unwrap();
    seen.push_str(&String::from_utf8_lossy(&rest));
    assert!(seen.contains("restarted"), "{seen}");

    // Nothing retries: no resume, no dial, past the wake backoff.
    launch.wake(WakeTrigger::Person);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(sleeper.count("resume"), 1, "a failed session is not woken");
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials + 1);
    assert_eq!(launch.link_state(), LinkState::Failed);
    drop((child, writer, reader, restarted));
}

/// Scenario: An agent on an in-process host is put to sleep, its suspend errs, and the question that follows (whether the host is asleep anyway) hangs, as a stalled control plane's would. The link dials nothing while it hangs; a person shows the pane meanwhile, and the wake goes ahead within the bounded wait: the host is resumed and reconnected without the question's answer (Qodo finding 4884343857, review R9-4).
#[test]
fn a_wake_during_the_first_question_after_a_failed_suspend_goes_ahead() {
    use super::{LinkState, WakeTrigger};
    use crate::agent_link::transport::AfterFailedSuspend;
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    *sleeper.fail_suspend.lock().unwrap() = Some("DeadlineExceeded: the call took too long".into());
    sleeper.answer_after_failed_suspend(AfterFailedSuspend::Unknown);

    // The first question hangs; nothing is dialled meanwhile.
    sleeper.hold_reconciles();
    let dials = transport.dials.load(Ordering::SeqCst);
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "reconcile", 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(transport.dials.load(Ordering::SeqCst), dials);
    assert_eq!(sleeper.count("resume"), 0);

    // A person's wake goes ahead of it, within the bounded wait.
    // (The link reads connected until the host is taken for asleep, so the
    // resume and the new dial are what show the wake went ahead.)
    launch.wake(WakeTrigger::Person);
    let deadline = Instant::now() + Duration::from_secs(5);
    while sleeper.count("resume") < 1 || transport.dials.load(Ordering::SeqCst) <= dials {
        assert!(
            Instant::now() < deadline,
            "the wake waited for the hanging question: {:?}, {:?}",
            launch.link_state(),
            sleeper.calls()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_link(&launch, LinkState::Connected);
    assert_eq!(sleeper.count("resume"), 1, "woken by a resume");
    assert_eq!(launch.wake_error(), None);
    assert!(!launch.sleeping());
    sleeper.release_reconciles();
    drop((child, writer, reader));
}

/// Scenario: An agent on an in-process host with a mailbox is put to sleep while its suspend is held. As soon as the link stops carrying frames for the sleep, a long message's copy no longer counts down its wait, though the suspend has not returned; once the agent is woken and reconnected, it counts again (review R8-4).
#[test]
fn a_copys_wait_stops_once_the_connection_closes_for_a_sleep() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let mut start = start_command("echo ready; exec cat");
    start.env = vec![
        ("DOT_AGENT_DECK_PANE_ID".into(), "p-r84".into()),
        ("DOT_AGENT_DECK_AGENT_ID".into(), "agent-r84".into()),
    ];
    let crate::agent_pty::AgentPty {
        child,
        writer,
        mut reader,
        ..
    } = launch.start(start).expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    let session = launch.session.lock().unwrap().upgrade().unwrap();
    let link_down = |session: &super::LinkSession| {
        session
            .core
            .mails
            .lock()
            .unwrap()
            .values()
            .next()
            .expect("the generation has a mailbox")
            .link_down()
    };
    assert!(!link_down(&session), "connected: the wait runs");

    sleeper.close_gate();
    assert!(launch.try_sleep());
    wait_calls(&sleeper, "suspend-start", 1);
    assert!(
        link_down(&session),
        "the connection is closed for the sleep: the wait does not run"
    );
    sleeper.release();
    wait_link(&launch, LinkState::Asleep);
    assert!(link_down(&session));
    launch.wake(WakeTrigger::Person);
    wait_link(&launch, LinkState::Connected);
    assert!(!link_down(&session), "reconnected: the wait runs again");
    drop(session);
    drop((child, writer, reader));
}

/// The link starts carrying frames to the host, as its pump does once
/// connected.
fn link_comes_up(core: &super::Core) {
    core.set_pump_up(true);
}

/// Scenario: A generation's mailbox is adopted by the link at the moment the link comes up: the adoption has read the link as down, and the link comes up before the adoption tells the mailbox. The mailbox ends up told the link is up, so a long message's copy waits for its host only as long as it should (review R8-3).
#[test]
fn a_mailbox_adopted_as_the_link_comes_up_is_told_it_is_up() {
    let session = super::LinkSession::open(
        Arc::new(NeverAnswers),
        None,
        None,
        Box::new(|| {}),
        (24, 80),
        Arc::new(std::sync::Mutex::new(None)),
        None,
        None,
        Arc::new(super::NetState::default()),
    )
    .expect("the session opens");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let core = Arc::clone(&session.core);
    let raced = Arc::new(std::sync::Mutex::new(None));
    let racer = Arc::clone(&raced);
    *session.core.adopt_hook.lock().unwrap() = Some(Box::new(move || {
        // The link comes up on another thread; the adoption goes on once
        // that is done, or once it is plainly waiting for the adoption.
        let thread = std::thread::spawn(move || {
            link_comes_up(&core);
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(Duration::from_millis(500));
        *racer.lock().unwrap() = Some(thread);
    }));
    let _first = session
        .start_generation(
            identity_spec(1, "p-r83", "agent-r83", "token-r83"),
            None,
            true,
        )
        .expect("generation 1 starts");
    raced
        .lock()
        .unwrap()
        .take()
        .expect("the hook ran")
        .join()
        .unwrap();
    let down = session.core.mails.lock().unwrap()[&1].link_down();
    assert!(!down, "the link is up, but the mailbox was told it is down");
    session.end();
}

/// Scenario: Put an agent on an in-process host to sleep through a fake sleeper, then stop it, and separately restart a sleeping agent while a restart holds its session. The stop ends the agent at once without waking the host and the session's cleanup runs; the restart wakes the host, and the next generation runs on it.
#[spec("substrate/sleep/004")]
#[test]
fn sleep_004_a_stop_while_asleep_does_not_wake_and_a_restart_does() {
    use super::LinkState;
    // A stop: the generation ends now, with no resume, and the cleanup runs.
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        mut child,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    let session = launch.session.lock().unwrap().upgrade().unwrap();
    let asked = Instant::now();
    assert!(session.signal(1, libc::SIGTERM));
    let status = child.try_wait().unwrap().expect("ended at once");
    assert!(
        asked.elapsed() < super::KILL_CONFIRM_LIMIT,
        "no wait for a confirmation"
    );
    assert!(!status.success(), "{status:?}");
    drop(session);
    drop((child, reader));
    let deadline = Instant::now() + Duration::from_secs(10);
    assert_eq!(super::wait_for_cleanups(deadline), 0);
    assert!(cleaned.load(Ordering::SeqCst), "the cleanup ran");
    assert_eq!(sleeper.count("resume"), 0, "a stop does not wake the agent");

    // A restart: the hold makes the signal a wake, and the next generation
    // runs on the woken host.
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        mut child,
        mut reader,
        process_group,
        ..
    } = launch
        .start(start_command("echo first-generation; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "first-generation");
    wait_link(&launch, LinkState::Connected);
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    let hold = launch.hold().expect("a sleeping session can be held");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    wait_calls(&sleeper, "resume", 1);
    drop((child, reader));
    let crate::agent_pty::AgentPty {
        child, mut reader, ..
    } = launch
        .start(start_command("echo second-generation; exec cat"))
        .expect("the next generation starts on the woken host");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "second-generation");
    wait_link(&launch, LinkState::Connected);
    assert!(!cleaned.load(Ordering::SeqCst));
    drop(hold);
    drop((child, reader));
}

/// Scenario: Start an agent on an in-process host whose launch can sleep, let it be quiet, and then wake it while it is awake, as showing its pane or mail does; separately, end its generation while a restart holds the session, put the session to sleep, and start the next generation. The wake restarts its quiet time, so a sleep due before it is not taken; the new generation wakes the sleeping host and runs on it.
#[spec("substrate/sleep/018")]
#[test]
fn sleep_018_a_wake_or_a_restart_counts_as_activity() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        mut child,
        mut reader,
        process_group,
        ..
    } = launch
        .start(start_command("echo first-generation; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "first-generation");
    wait_link(&launch, LinkState::Connected);

    // Review R5-1: a wake of an awake agent is activity.
    std::thread::sleep(Duration::from_millis(500));
    assert!(launch.quiet_for().unwrap() >= Duration::from_millis(500));
    launch.wake(WakeTrigger::Person);
    assert!(
        launch.quiet_for().unwrap() < Duration::from_millis(300),
        "a shown pane restarts the quiet time: {:?}",
        launch.quiet_for()
    );
    std::thread::sleep(Duration::from_millis(500));
    launch.wake(WakeTrigger::Delivery);
    assert!(
        launch.quiet_for().unwrap() < Duration::from_millis(300),
        "mail on its way restarts it too: {:?}",
        launch.quiet_for()
    );

    // Review R5-1: a woken host's quiet time starts when it is awake.
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    std::thread::sleep(Duration::from_millis(500));
    launch.wake(WakeTrigger::Delivery);
    wait_link(&launch, LinkState::Connected);
    assert!(
        launch.quiet_for().unwrap() < Duration::from_millis(400),
        "{:?}",
        launch.quiet_for()
    );

    // Review R5-7: the old generation is gone, the session sleeps, and the
    // restart's next generation wakes it.
    let hold = launch.hold().expect("held for the restart");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    drop((child, reader));
    assert!(launch.try_sleep());
    wait_link(&launch, LinkState::Asleep);
    let resumes = sleeper.count("resume");
    let crate::agent_pty::AgentPty {
        child, mut reader, ..
    } = launch
        .start(start_command("echo second-generation; exec cat"))
        .expect("the next generation starts");
    wait_calls(&sleeper, "resume", resumes + 1);
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "second-generation");
    wait_link(&launch, LinkState::Connected);
    drop(hold);
    drop((child, reader));
}

/// Scenario: Start an agent on an in-process host whose launch can sleep, and have the deck decide it may sleep, then, before the deck asks, show its pane, hand it mail, hide its pane, or type into it. Each of those refuses the sleep decided before it, and nothing is suspended; a decision with nothing happening since is taken, and the agent sleeps.
#[spec("substrate/sleep/021")]
#[test]
fn sleep_021_a_sleep_decided_before_activity_is_refused() {
    use super::{LinkState, WakeTrigger};
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let cleaned = Arc::new(AtomicBool::new(false));
    let (launch, _transport) = sleeping_launch(&served, &sleeper, &cleaned);
    let crate::agent_pty::AgentPty {
        child,
        mut writer,
        mut reader,
        ..
    } = launch
        .start(start_command("echo ready; exec cat"))
        .expect("starts");
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);

    let mark = launch.activity_mark().expect("running");
    launch.wake(WakeTrigger::Person);
    assert!(!launch.try_sleep_since(mark), "a pane shown since");
    let mark = launch.activity_mark().unwrap();
    launch.wake(WakeTrigger::Delivery);
    assert!(!launch.try_sleep_since(mark), "mail since");
    let mark = launch.activity_mark().unwrap();
    launch.note_activity();
    assert!(!launch.try_sleep_since(mark), "a pane hidden since");
    let mark = launch.activity_mark().unwrap();
    writer.write_all(b"typed\n").unwrap();
    // Both the terminal's echo and `cat`'s copy, so none is still to come.
    read_until(&mut reader, &mut seen, "typed\r\ntyped\r\n");
    assert!(!launch.try_sleep_since(mark), "keystrokes since");
    assert_eq!(sleeper.count("suspend-start"), 0, "nothing was suspended");
    assert_eq!(launch.link_state(), LinkState::Connected);

    let mark = launch.activity_mark().unwrap();
    assert!(launch.try_sleep_since(mark), "nothing since");
    let deadline = Instant::now() + Duration::from_secs(20);
    while launch.link_state() != LinkState::Asleep {
        assert!(Instant::now() < deadline, "the quiet host never slept");
        // Queued output can cancel an accepted request before suspension.
        launch.try_sleep();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(sleeper.count("suspend-end"), 1);
    drop((child, writer, reader));
}

/// Wait until `cond` holds, or fail with `what`.
fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !cond() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An agent on an in-process host whose launch can sleep, with a daemon hook
/// socket that holds every connection it is given and never answers on its
/// own, and two relays inside the generation: one for a waiter, one for a
/// command, each with its own opener. Linux only, as the tests that use
/// it are.
#[cfg(target_os = "linux")]
struct WaiterRig {
    // Dropped in this order: the agent, its launch, then the host's dir.
    _pty: (
        Box<dyn portable_pty::Child + Send + Sync>,
        Box<dyn std::io::Write + Send>,
        Box<dyn std::io::Read + Send>,
    ),
    launch: RemoteLaunch,
    held: Arc<std::sync::Mutex<Vec<std::os::unix::net::UnixStream>>>,
    waiter_relay: std::path::PathBuf,
    command_relay: std::path::PathBuf,
    waiter_pid: u32,
    command_pid: u32,
    _served: Served,
}

#[cfg(target_os = "linux")]
const WAIT_LINE: &[u8] =
    b"{\"message_type\":\"inbox_receipt_wait\",\"mode\":\"once\",\"component\":\"claude_waiter\"}\n";
#[cfg(target_os = "linux")]
const REGISTERED_LINE: &[u8] =
    b"{\"registered\":{\"rx\":1,\"slot\":\"claude_waiter\",\"keepalive_ms\":30000}}\n";

#[cfg(target_os = "linux")]
fn waiter_rig() -> WaiterRig {
    use super::LinkState;
    let served = serve_host();
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    let held = Arc::new(std::sync::Mutex::new(Vec::new()));
    let held_by = Arc::clone(&held);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            held_by.lock().unwrap().push(stream);
        }
    });
    let sleeper = FakeSleeper::new();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        Some(daemon_hooks),
        Box::new(|| {}),
    )
    .with_sleeper(Arc::clone(&sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>);
    let waiter_relay = served.dir.path().join("waiter-hook.sock");
    let command_relay = served.dir.path().join("command-hook.sock");
    let hook = served.dir.path().join("run").join("h.sock");
    let command = format!(
        "{}w=$!; {}c=$!; echo \"waiter=$w command=$c\"; echo ready; exec cat",
        crate::agent_host::test_support::relays(&[(&waiter_relay, &hook)]),
        crate::agent_host::test_support::relays(&[(&command_relay, &hook)]),
    );
    let pty = launch
        .start(RemoteStart {
            agent_type: Some("claude_code".into()),
            command: Some(command),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![
                ("DOT_AGENT_DECK_PANE_ID".into(), "remote-1".into()),
                ("DOT_AGENT_DECK_PANE_CAPABILITY".into(), "t".into()),
            ],
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .expect("starts");
    let crate::agent_pty::AgentPty {
        child,
        mut reader,
        writer,
        ..
    } = pty;
    let mut seen = String::new();
    read_until(&mut reader, &mut seen, "ready");
    wait_link(&launch, LinkState::Connected);
    let pid_of = |name: &str| -> u32 {
        let at = seen.find(&format!("{name}=")).expect("the relay pids") + name.len() + 1;
        seen[at..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .unwrap()
            .parse()
            .unwrap()
    };
    let (waiter_pid, command_pid) = (pid_of("waiter"), pid_of("command"));
    WaiterRig {
        _pty: (child, writer, reader),
        launch,
        held,
        waiter_relay,
        command_relay,
        waiter_pid,
        command_pid,
        _served: served,
    }
}

#[cfg(target_os = "linux")]
impl WaiterRig {
    /// Open a waiter's connection as Claude Code's native waiter does, and
    /// wait until it reaches the daemon's socket.
    fn park_waiter(&self) -> std::os::unix::net::UnixStream {
        let mut waiter = crate::agent_host::test_support::connect_blocking(&self.waiter_relay);
        waiter.write_all(WAIT_LINE).unwrap();
        let n = self.held.lock().unwrap().len() + 1;
        wait_for("the waiter reaches the daemon's socket", || {
            self.held.lock().unwrap().len() >= n
        });
        waiter
    }

    /// The daemon's inbox answers the waiter it holds first: admitted.
    fn admit_waiter(&self) {
        self.held.lock().unwrap()[0]
            .write_all(REGISTERED_LINE)
            .unwrap();
    }
}

/// Scenario: Start an agent on an in-process host whose launch can sleep, and from inside it open a hook connection that asks the deck for an inbox waiter (`inbox_receipt_wait`), as Claude Code's native waiter does after every turn, and leave it parked. Until the deck's inbox answers with a registration the connection counts as a command in flight; once it is admitted, the link does not read busy and names the waiter's process (as the host attested it) as the deck's own; a second connection carrying an ordinary command and held open does make the link busy, and its process is not named.
// Linux only: the host vouches for a waiter's processes by their start
// times in `/proc`, which macOS does not have, so there a waiter stays a
// command in flight and the agent stays awake.
#[cfg(target_os = "linux")]
#[spec("substrate/sleep/015")]
#[test]
fn sleep_015_the_decks_own_inbox_waiter_does_not_keep_the_agent_awake() {
    let rig = waiter_rig();
    let launch = &rig.launch;
    assert!(!launch.link_busy(), "nothing open yet");

    // The waiter parks. Review A5-2: asking is not being admitted.
    let waiter = rig.park_waiter();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        launch.link_busy(),
        "a waiter the deck has not admitted is a command in flight"
    );
    assert!(
        launch.deck_waiter_pids().is_empty(),
        "nothing is vouched for before the deck admits the waiter: {:?}",
        launch.deck_waiter_pids()
    );

    // Admitted, it is the agent waiting for mail, not its work.
    rig.admit_waiter();
    wait_for("an admitted waiter does not keep the link busy", || {
        !launch.link_busy()
    });
    wait_for("the link names the waiter", || {
        launch.deck_waiter_pids().contains(&rig.waiter_pid)
    });
    assert!(
        !launch.deck_waiter_pids().contains(&rig.command_pid),
        "only the waiter is named: {:?}",
        launch.deck_waiter_pids()
    );

    // A command in flight still does, and is not the deck's waiter.
    let mut busy = crate::agent_host::test_support::connect_blocking(&rig.command_relay);
    busy.write_all(b"{\"message_type\":\"list_targets\"}\n")
        .unwrap();
    wait_for("the command reaches the daemon's socket", || {
        rig.held.lock().unwrap().len() == 2
    });
    wait_for("a command in flight makes the link busy", || {
        launch.link_busy()
    });
    assert!(
        !launch.deck_waiter_pids().contains(&rig.command_pid),
        "a command's opener is never the waiter: {:?}",
        launch.deck_waiter_pids()
    );
    drop(busy);
    rig.held.lock().unwrap().remove(1);
    wait_for("the command's end frees the link", || !launch.link_busy());

    // The daemon's side of the waiter ends (superseded, say): it vouches
    // for nothing any more.
    rig.held.lock().unwrap().remove(0);
    wait_for("an ended waiter is not named", || {
        launch.deck_waiter_pids().is_empty()
    });
    drop(waiter);
}

/// Scenario: Park and admit Claude Code's native inbox waiter on an agent whose launch can sleep, let the pane stay quiet, then let the waiter's connection end, as its five-minute lifetime ends it. The agent's quiet time keeps counting through the waiter's end, so the end does not push its sleep out by another delay.
// Linux only: the host vouches for a waiter's processes by their start
// times in `/proc`, which macOS does not have, so there a waiter stays a
// command in flight and the agent stays awake.
#[cfg(target_os = "linux")]
#[spec("substrate/sleep/023")]
#[test]
fn sleep_023_the_end_of_the_decks_own_waiter_is_not_activity() {
    let rig = waiter_rig();
    let launch = &rig.launch;
    let waiter = rig.park_waiter();
    rig.admit_waiter();
    wait_for("the waiter is admitted", || {
        launch.deck_waiter_pids().contains(&rig.waiter_pid)
    });
    std::thread::sleep(Duration::from_millis(600));
    let before = launch.quiet_for().expect("running");
    assert!(before >= Duration::from_millis(600), "{before:?}");
    // The host ends the waiter's connection, as its lifetime ends it.
    drop(waiter);
    std::thread::sleep(Duration::from_millis(300));
    rig.held.lock().unwrap().clear();
    wait_for("the waiter's connection is gone", || {
        launch.deck_waiter_pids().is_empty() && !launch.link_busy()
    });
    std::thread::sleep(Duration::from_millis(200));
    let after = launch.quiet_for().expect("running");
    assert!(
        after >= before,
        "the waiter's end restarted the quiet time: {before:?} then {after:?}"
    );
}

/// Scenario: Park and admit an inbox waiter that stays connected, as the one of OpenCode's plugin does, on an agent whose launch can sleep, and have it answer the deck's keepalive with what it holds. The agent's quiet time keeps counting through the answer, and starts again when the waiter says it handed a message over.
// Linux only, as for `substrate/sleep/015`.
#[cfg(target_os = "linux")]
#[spec("substrate/sleep/032")]
#[test]
fn sleep_032_a_waiters_answer_to_a_keepalive_is_not_activity() {
    let rig = waiter_rig();
    let launch = &rig.launch;
    let mut waiter = rig.park_waiter();
    rig.admit_waiter();
    wait_for("the waiter is admitted", || {
        launch.deck_waiter_pids().contains(&rig.waiter_pid)
    });
    std::thread::sleep(Duration::from_millis(600));
    let before = launch.quiet_for().expect("running");
    waiter
        .write_all(b"{\"possess\":{\"seq\":2,\"seen\":1,\"held\":[]}}\n")
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let after = launch.quiet_for().expect("running");
    assert!(
        after >= before + Duration::from_millis(400),
        "the answer restarted the quiet time: {before:?} then {after:?}"
    );
    waiter
        .write_all(b"{\"handed\":[{\"id\":\"m-1\",\"a\":1,\"e\":1}]}\n")
        .unwrap();
    wait_for("a hand-over restarts the quiet time", || {
        launch.quiet_for().expect("running") < after
    });
}

/// A transport whose dial never finishes: the session it serves never
/// pumps, so nothing but the test drives its sleep.
#[derive(Debug)]
struct NeverDials;

impl crate::agent_link::transport::LinkTransport for NeverDials {
    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(std::future::pending())
    }

    fn describe(&self) -> String {
        "never".into()
    }
}

/// Scenario: Ask an agent's link to sleep while a frame the host sent just before the ask (a hook event, a line of output, or a `dot-agent-deck` command opening) has been taken off the connection but not yet handled. The link does not suspend the host: it stays awake, because something happened since the sleep was decided.
#[spec("substrate/sleep/024")]
#[test]
fn sleep_024_a_frame_already_admitted_when_the_sleep_is_taken_keeps_it_awake() {
    use super::{Inlet, LinkSession, LinkState, Slept};
    use crate::agent_link::frame::{ConnKind, Event, Sequenced};
    use crate::agent_link::session::{self, Inbound};
    let admitted = [
        Inbound::Seq(Sequenced::Event(Event::hook(
            1,
            b"{\"status\":\"working\"}\n",
        ))),
        Inbound::Seq(Sequenced::Out {
            generation: 1,
            bytes: b"working\r\n".to_vec(),
        }),
        Inbound::Seq(Sequenced::ConnOpen {
            conn: 7,
            kind: ConnKind::Hook,
            generation: 1,
        }),
    ];
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for frame in admitted {
        let sleeper = FakeSleeper::new();
        let session = LinkSession::open(
            Arc::new(NeverDials),
            None,
            None,
            Box::new(|| {}),
            (24, 80),
            Arc::new(std::sync::Mutex::new(None)),
            None,
            Some(Arc::clone(&sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>),
            Arc::new(super::NetState::default()),
        )
        .expect("a session");
        let core = Arc::clone(&session.core);
        core.set_link(LinkState::Connected);
        assert!(
            core.ask_sleep(core.activity_mark()),
            "nothing happened since the decision"
        );
        // The pump admitted `frame` and stopped for the sleep; the consumer
        // has not run yet.
        let (tx, rx) = session::deliver_queue();
        tx.try_send(frame.clone()).unwrap();
        let inlet = Inlet::new(rx);
        // Asleep, it would wait for a wake: bounded, so a sleep fails here.
        let slept = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), core.sleep_and_wake(&inlet)).await
        });
        assert_eq!(
            sleeper.calls(),
            Vec::<&str>::new(),
            "{frame:?} was admitted before the sleep was taken: nothing is suspended"
        );
        assert!(
            matches!(slept, Ok(Slept::Awake)),
            "{frame:?}: the link stays awake"
        );
        session.end();
    }
}

/// Scenario: A worker is restarted on its project: its START goes to a host that has not answered yet. Until the host says the agent started, or the start ends, the deck counts the project as on its way and does not put the agent to sleep; a start with no project counts nothing.
#[spec("substrate/work/001")]
#[test]
fn work_001_an_agent_is_not_put_to_sleep_while_its_project_is_checked_out() {
    let session = super::LinkSession::open(
        Arc::new(NeverAnswers),
        None,
        None,
        Box::new(|| {}),
        (24, 80),
        Arc::new(std::sync::Mutex::new(None)),
        None,
        None,
        Arc::new(super::NetState::default()),
    )
    .expect("the session opens");
    let mut spec = identity_spec(1, "pane", "agent", "token");
    let _plain = session.start_generation(spec.clone(), None, true).unwrap();
    assert!(!session.core.checking_out());
    spec.generation = 2;
    spec.checkout = Some(crate::agent_link::frame::Checkout {
        name: "project".into(),
        url: "https://github.com/o/project.git".into(),
        branch: None,
        subdir: None,
        commit: None,
        new_branches: None,
    });
    let _checkout = session.start_generation(spec, None, true).unwrap();
    assert!(session.core.checking_out());
    assert!(!session.core.link_quiet());
    session
        .core
        .finish(2, portable_pty::ExitStatus::with_exit_code(1), None);
    assert!(!session.core.checking_out());
    session.end();
}

/// PRD #2662 M9a: a transport whose `prepare` (for Substrate, the request
/// that makes the actor) copies the deck's saved state as it is on disk at
/// that moment, which is what a daemon killed then leaves, says so, and then
/// never gets its answer.
#[derive(Debug)]
struct AskedForAnActor {
    state: std::path::PathBuf,
    killed: std::path::PathBuf,
    asked: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

impl crate::agent_link::transport::LinkTransport for AskedForAnActor {
    fn prepare(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            for name in [
                crate::substrate::cluster_state::FORMAT_FILE,
                crate::substrate::cluster_state::MAP_FILE,
            ] {
                let _ = std::fs::copy(self.state.join(name), self.killed.join(name));
            }
            if let Some(asked) = self.asked.lock().unwrap().take() {
                let _ = asked.send(());
            }
            std::future::pending::<Result<(), String>>().await
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async { Err(std::io::Error::other("never made")) })
    }

    fn describe(&self) -> String {
        "asked-for-an-actor".into()
    }
}

/// Scenario: A cluster deck starts an agent, and the daemon is killed while Substrate is still making its actor: the deck's saved state is copied at that moment. The next daemon process, reading that copy, takes the start for one that failed, saves that first, and hands it on as such, which deletes the actor it asked for (`substrate/start/018`), so no actor is left behind.
#[spec("substrate/restart/011")]
#[test]
fn restart_011_a_daemon_killed_while_substrate_makes_the_actor_leaves_no_stray_actor() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};

    let dir = crate::test_temp::tempdir().unwrap();
    let state = dir.path().join("state");
    let killed = dir.path().join("killed");
    std::fs::create_dir_all(&killed).unwrap();
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let actor = "deck-1-p-killed-0123456789".to_string();
    let launch = RemoteLaunch::new(
        Arc::new(AskedForAnActor {
            state: state.clone(),
            killed: killed.clone(),
            asked: std::sync::Mutex::new(Some(asked_tx)),
        }),
        false,
        None,
        Box::new(|| {}),
    )
    .with_session_key("ab".repeat(32))
    .with_saved_host(SavedHost::Actor {
        name: actor.clone(),
    });
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.set_cluster_state(ClusterState::open(&state).unwrap());
    registry.run_next_agent_on(launch);
    registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "killed".into())],
            ..SpawnOptions::default()
        })
        .expect("the start is under way");
    asked
        .recv_timeout(Duration::from_secs(20))
        .expect("Substrate was asked for the actor");

    // The next daemon process, on what the killed one left.
    let next = ClusterState::open(&killed).unwrap();
    let saved = next.agents();
    assert_eq!(
        saved.len(),
        1,
        "the start was written before Substrate was asked"
    );
    assert!(!saved[0].started);
    assert_eq!(
        saved[0].host,
        SavedHost::Actor {
            name: actor.clone()
        }
    );
    let mut listed = Vec::new();
    crate::agent_pty::adopt_or_remove(
        &next,
        |_| panic!("it stays listed until a person closes it"),
        |saved| {
            listed.push(saved.failed.clone().map(|failed| failed.why));
            Ok(String::new())
        },
    );
    let why = Some(crate::agent_pty::RESTARTED_BEFORE_IT_STARTED.to_string());
    assert_eq!(listed, vec![why.clone()]);
    drop(next);
    let kept = ClusterState::open(&killed).unwrap().agents();
    assert_eq!(kept[0].failed.clone().map(|failed| failed.why), why);
    registry.shutdown_all();
}

/// Scenario: A cluster deck starts an agent whose start carries an API key, a database password and an unrelated setting beside its pane id. The actor map, read as it is on disk once Substrate is asked for the actor, keeps the pane id and none of the three: it keeps only what the agent's sandbox is started with.
#[spec("substrate/restart/016")]
#[test]
fn restart_016_the_actor_map_keeps_no_value_the_sandbox_does_not_get() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};

    let dir = crate::test_temp::tempdir().unwrap();
    let state = dir.path().join("state");
    let killed = dir.path().join("killed");
    std::fs::create_dir_all(&killed).unwrap();
    let (asked_tx, asked) = std::sync::mpsc::channel();
    let launch = RemoteLaunch::new(
        Arc::new(AskedForAnActor {
            state: state.clone(),
            killed: killed.clone(),
            asked: std::sync::Mutex::new(Some(asked_tx)),
        }),
        false,
        None,
        Box::new(|| {}),
    )
    .with_session_key("cd".repeat(32))
    .with_saved_host(SavedHost::Actor {
        name: "deck-1-p-env-0123456789".into(),
    });
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.set_cluster_state(ClusterState::open(&state).unwrap());
    registry.run_next_agent_on(launch);
    let key = format!("sk-ant-{}", "Z".repeat(90));
    registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![
                ("DOT_AGENT_DECK_PANE_ID".into(), "env-pane".into()),
                ("ANTHROPIC_API_KEY".into(), key.clone()),
                ("DATABASE_PASSWORD".into(), "fabricated-password".into()),
                ("SOME_SETTING".into(), "unrelated".into()),
            ],
            ..SpawnOptions::default()
        })
        .expect("the start is under way");
    asked
        .recv_timeout(Duration::from_secs(20))
        .expect("Substrate was asked for the actor");
    let saved = ClusterState::open(&killed).unwrap().agents();
    assert_eq!(saved.len(), 1);
    let env = &saved[0].env;
    assert!(
        env.contains(&("DOT_AGENT_DECK_PANE_ID".into(), "env-pane".into())),
        "{env:?}"
    );
    let on_disk =
        std::fs::read_to_string(killed.join(crate::substrate::cluster_state::MAP_FILE)).unwrap();
    for leaked in [key.as_str(), "fabricated-password", "unrelated"] {
        assert!(!on_disk.contains(leaked), "{leaked} was saved");
    }
    registry.shutdown_all();
}

/// PRD #2662 M9a: a plain start on `served`'s host for the adoption tests.
fn plain_start(command: &str) -> RemoteStart {
    RemoteStart {
        agent_type: None,
        command: Some(command.into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "adopted".into())],
        rows: 24,
        cols: 80,
        role: None,
        receipt_spool: None,
    }
}

/// PRD #2662 M9a: adopt `boot`'s host as `generation` and read the pane to
/// its end, within a bound: what a refused adoption shows.
fn adopted_until_refused(launch: &RemoteLaunch, generation: u32, boot: &str) -> String {
    let mut pty = launch
        .adopt(generation, boot.to_string(), plain_start("exec cat"))
        .unwrap();
    let _ = pty.writer.write_all(b"typed-after-refusal\n");
    let mut reader = std::mem::replace(&mut pty.reader, Box::new(std::io::empty()));
    let (shown_tx, shown) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = reader.read_to_string(&mut text);
        let _ = shown_tx.send(text);
    });
    shown
        .recv_timeout(Duration::from_secs(20))
        .expect("the pane ends when its adoption is refused")
}

/// Wait up to ten seconds for a refused adoption's launch to be cleaned up.
/// The session ends the pane first and runs the launch's cleanup after, on
/// its own thread, so the pane's end does not mean the cleanup has run yet.
fn cleaned_up_within(cleaned: &AtomicBool, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !cleaned.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Scenario: A daemon starts an agent on a host, restarts it in its pane (the host now runs its second start) and leaves it running. The next daemon process adopts that host twice with a saved start the host is not running, once behind it (the map was not updated before the daemon died) and once ahead of it (the map was updated but the host never got the start): each time the pane ends saying the agent cannot be taken back, the launch is cleaned up, and nothing typed reaches the agent. Adopting it with the start it runs works: what is typed reaches the agent, and a pane restart after it starts the agent again.
#[spec("substrate/restart/017")]
#[test]
fn restart_017_a_host_running_another_generation_is_not_adopted() {
    let served = serve_host();
    let key = "ef".repeat(32);
    let launch = |cleaned: Arc<AtomicBool>| {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(move || cleaned.store(true, Ordering::SeqCst)),
        )
        .with_session_key(key.clone())
    };
    let received = served.dir.path().join("received");
    let agent = |name: &str| {
        plain_start(&format!(
            "stty -echo; echo {name}-ready; while read l; do echo \"$l\" >> {}; echo \"{name}-got:$l\"; done",
            received.display()
        ))
    };
    let first = launch(Arc::new(AtomicBool::new(false)));
    let (boot_tx, boot) = std::sync::mpsc::channel();
    first.on_first_attach(Box::new(move |id| {
        let _ = boot_tx.send(id.to_string());
        Ok(())
    }));
    let mut pty = first.start(agent("first")).unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, "first-ready");
    let boot = boot.recv_timeout(Duration::from_secs(20)).unwrap();
    let mut pty = first.start(agent("second")).unwrap();
    read_until(&mut pty.reader, &mut seen, "second-ready");
    first.leave();
    drop(pty);

    for (saved, window) in [(1, "behind the host"), (3, "ahead of the host")] {
        let cleaned = Arc::new(AtomicBool::new(false));
        let refused = adopted_until_refused(&launch(Arc::clone(&cleaned)), saved, &boot);
        assert!(
            refused.contains("cannot be taken back"),
            "{window}: {refused}"
        );
        assert!(!refused.contains("got:"), "{window}: {refused}");
        cleaned_up_within(&cleaned, &format!("{window}: not cleaned up"));
    }

    let control = launch(Arc::new(AtomicBool::new(false)));
    let mut pty = control.adopt(2, boot, plain_start("exec cat")).unwrap();
    let mut adopted = String::new();
    assert!(
        restarted_within(&control, Duration::from_secs(20)).is_some(),
        "the adoption is reported as taken back"
    );
    pty.writer.write_all(b"typed-after-adoption\n").unwrap();
    read_until(
        &mut pty.reader,
        &mut adopted,
        "second-got:typed-after-adoption",
    );
    let got = std::fs::read_to_string(&received).unwrap_or_default();
    assert!(!got.contains("typed-after-refusal"), "{got}");
    let mut pty = control.start(agent("third")).unwrap();
    let mut restarted = String::new();
    read_until(&mut pty.reader, &mut restarted, "third-ready");
    control.leave();
}

/// Whether `launch` reports its agent taken back after a restart within
/// `limit` ([`RemoteLaunch::restarted`]).
fn restarted_within(
    launch: &RemoteLaunch,
    limit: Duration,
) -> Option<crate::agent_pty::RestartedView> {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if let Some(restarted) = launch.restarted() {
            return Some(restarted);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Scenario: A daemon starts an agent on a host and leaves it running with one message it had not confirmed. The next daemon process adopts it, but registering the adopted pane is held while the host could already greet the adoption. During the hold the launch reports nothing; once the pane is registered it reports the agent taken back, naming the message, and the agent's terminal output says nothing of it.
#[spec("substrate/restart/040")]
#[test]
fn restart_040_an_adoption_is_reported_taken_back_once_registered() {
    let served = serve_host();
    let key = "40".repeat(32);
    let launch = || {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key.clone())
    };
    let first = launch();
    let (boot_tx, boot) = std::sync::mpsc::channel();
    first.on_first_attach(Box::new(move |id| {
        let _ = boot_tx.send(id.to_string());
        Ok(())
    }));
    let mut pty = first
        .start(plain_start("stty -echo; echo ready; exec cat"))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, "ready");
    let boot = boot.recv_timeout(Duration::from_secs(20)).unwrap();
    first.leave();
    drop(pty);

    let next = Arc::new(launch().with_unconfirmed(vec!["m-unconfirmed-040".into()]));
    let watched = Arc::clone(&next);
    let reported_while_held = Arc::new(AtomicBool::new(false));
    let noted = Arc::clone(&reported_while_held);
    // Long enough for the host to greet an adoption that does not wait.
    next.hold_registration(Box::new(move || {
        let early = restarted_within(&watched, Duration::from_secs(3)).is_some();
        noted.store(early, Ordering::SeqCst);
    }));
    let mut pty = next.adopt(1, boot, plain_start("exec cat")).unwrap();
    assert!(
        !reported_while_held.load(Ordering::SeqCst),
        "the restart was reported before the pane was registered"
    );
    let restarted = restarted_within(&next, Duration::from_secs(20))
        .expect("the adoption is reported taken back");
    assert_eq!(restarted.unconfirmed, ["m-unconfirmed-040"]);
    assert_eq!(next.view().restarted, Some(restarted));
    pty.writer.write_all(b"typed-after-adoption\n").unwrap();
    let mut output = String::new();
    read_until(&mut pty.reader, &mut output, "typed-after-adoption");
    assert!(!output.contains("DOT Deck restarted"), "{output}");
    drop(pty);
    next.leave();
}

/// Scenario: A daemon starts an agent on a host and leaves it running. The next daemon process adopts it while nothing can reach the host, as when Substrate's router is down, for longer than a new start is given. The pane does not end: the agent reads as reconnecting, like a running agent that lost its connection, and its sandbox is not deleted. Once the host can be reached again the agent is taken back, and what is typed reaches it.
#[spec("substrate/restart/058")]
#[test]
fn restart_058_an_adopted_agent_out_of_reach_is_kept_and_taken_back_later() {
    let served = serve_host();
    let key = "58".repeat(32);
    let launch = |socket: std::path::PathBuf, deleted: Arc<AtomicBool>| {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(socket)),
            false,
            None,
            Box::new(move || deleted.store(true, Ordering::SeqCst)),
        )
        .with_session_key(key.clone())
    };
    let first = launch(served.socket.clone(), Arc::default());
    let (boot_tx, boot) = std::sync::mpsc::channel();
    first.on_first_attach(Box::new(move |id| {
        let _ = boot_tx.send(id.to_string());
        Ok(())
    }));
    let mut pty = first
        .start(plain_start(
            "stty -echo; echo ready; while read l; do echo \"got:$l\"; done",
        ))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, "ready");
    let boot = boot.recv_timeout(Duration::from_secs(20)).unwrap();
    first.leave();
    drop(pty);

    // The way to the host: nothing there until the test links the socket.
    let way = served.dir.path().join("way.sock");
    let deleted = Arc::new(AtomicBool::new(false));
    let next = launch(way.clone(), Arc::clone(&deleted));
    let mut pty = next.adopt(1, boot, plain_start("exec cat")).unwrap();
    let outage = Instant::now() + super::FIRST_ATTACH_LIMIT + Duration::from_secs(3);
    while Instant::now() < outage {
        assert_eq!(next.link_state(), super::LinkState::Reconnecting);
        assert!(
            pty.child.try_wait().unwrap().is_none(),
            "the adopted agent's pane ended while its host was out of reach"
        );
        assert!(
            !deleted.load(Ordering::SeqCst),
            "the sandbox of a running agent was deleted"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    std::os::unix::fs::symlink(&served.socket, &way).unwrap();
    assert!(
        restarted_within(&next, Duration::from_secs(40)).is_some(),
        "the agent is taken back once its host can be reached"
    );
    wait_for("the link reads connected", || {
        next.link_state() == super::LinkState::Connected
    });
    pty.writer.write_all(b"typed-after-outage\n").unwrap();
    let mut output = String::new();
    read_until(&mut pty.reader, &mut output, "got:typed-after-outage");
    assert!(!deleted.load(Ordering::SeqCst));
    next.leave();
}

/// Scenario: A daemon starts an agent on a host whose dot-agent-deck is older than adoption, and leaves it running. The next daemon process tries to adopt it: the pane ends saying the image is too old for the agent to be taken back, the launch is cleaned up, and nothing typed reaches the agent.
#[spec("substrate/restart/018")]
#[test]
fn restart_018_a_host_older_than_adoption_is_not_adopted() {
    let served = serve_host();
    std::fs::write(
        served
            .dir
            .path()
            .join("state")
            .join(crate::agent_host::E2E_BEFORE_ADOPTION_FILE),
        "",
    )
    .unwrap();
    let key = "ab".repeat(32);
    let launch = |cleaned: Arc<AtomicBool>| {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(move || cleaned.store(true, Ordering::SeqCst)),
        )
        .with_session_key(key.clone())
    };
    let received = served.dir.path().join("received");
    let first = launch(Arc::new(AtomicBool::new(false)));
    let (boot_tx, boot) = std::sync::mpsc::channel();
    first.on_first_attach(Box::new(move |id| {
        let _ = boot_tx.send(id.to_string());
        Ok(())
    }));
    let mut pty = first
        .start(plain_start(&format!(
            "stty -echo; echo ready; while read l; do echo \"$l\" >> {}; done",
            received.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, "ready");
    let boot = boot.recv_timeout(Duration::from_secs(20)).unwrap();
    first.leave();
    drop(pty);

    let cleaned = Arc::new(AtomicBool::new(false));
    let refused = adopted_until_refused(&launch(Arc::clone(&cleaned)), 1, &boot);
    assert!(refused.contains("too old to be taken back"), "{refused}");
    cleaned_up_within(&cleaned, "the launch is cleaned up");
    std::thread::sleep(Duration::from_millis(300));
    let got = std::fs::read_to_string(&received).unwrap_or_default();
    assert!(!got.contains("typed-after-refusal"), "{got}");
}

/// Scenario: A cluster deck starts an agent on a host, then its state directory stops taking writes. Restarting the agent's pane fails with a message saying the actor map could not be written, the saved entry still names the agent that was running, and nothing new starts on the host.
#[spec("substrate/restart/019")]
#[test]
fn restart_019_a_pane_restart_the_map_cannot_keep_fails() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};
    use std::os::unix::fs::PermissionsExt;

    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let state = ClusterState::open(&state_dir).unwrap();
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.set_cluster_state(Arc::clone(&state));
    registry.run_next_agent_on(
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key("12".repeat(32))
        .with_saved_host(SavedHost::Actor {
            name: "deck-1-p-restart-019".into(),
        }),
    );
    let started = served.dir.path().join("starts");
    let command = format!("echo x >> {}; exec cat", started.display());
    registry
        .spawn_agent(SpawnOptions {
            command: Some(&command),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r019".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().all(|a| a.started) || !started.exists() {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Past the id the restart is given, so only its entry needs writing.
    state.note_agent_id("50").unwrap();
    let saved = state.agents();
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let restarted = runtime.block_on(registry.respawn_agent_for_pane("r019", &command));
    // Read while the map still refuses writes: the restart is refused
    // before the running agent is stopped (restart_064), so its entry stays.
    let kept = state.agents();
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let error = restarted.expect_err("the restart fails").to_string();
    assert!(error.contains("actor map could not be written"), "{error}");
    assert_eq!(kept, saved);
    // The running agent's entry, never one naming the restart.
    let after = state.agents();
    assert!(
        after.iter().all(|a| (a.agent_id.as_str(), a.generation)
            == (saved[0].agent_id.as_str(), saved[0].generation)),
        "{after:?}"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        std::fs::read_to_string(&started).unwrap().lines().count(),
        1
    );
    registry.shutdown_all();
}

/// Scenario: A cluster deck starts an agent whose sandbox Substrate will not delete, and the person closes it. The deck keeps the agent in its actor map with Substrate's reason, and its Substrate settings show it as a problem. At the next daemon start the deck deletes it again instead of taking it back; while that fails it stays, with the newer reason, and once it works the agent is forgotten.
#[spec("substrate/restart/020")]
#[test]
fn restart_020_a_sandbox_that_could_not_be_deleted_is_kept_and_deleted_again() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};

    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let state = ClusterState::open(&state_dir).unwrap();
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.set_cluster_state(Arc::clone(&state));
    registry.run_next_agent_on(
        RemoteLaunch::new_checked(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| Err("Substrate refused: fabricated outage".to_string())),
        )
        .with_session_key("34".repeat(32))
        .with_saved_host(SavedHost::Actor {
            name: "deck-1-p-restart-020".into(),
        }),
    );
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r020".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().all(|a| a.started) {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    registry.close_agent(&id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().any(|a| a.not_deleted.is_some()) {
        assert!(
            Instant::now() < deadline,
            "the closed agent was not kept: {:?}",
            state.agents()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let shown = state.not_deleted();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].contains("deck-1-p-restart-020") && shown[0].contains("fabricated outage"),
        "{}",
        shown[0]
    );
    registry.shutdown_all();
    drop(registry);
    drop(state);

    let next = ClusterState::open(&state_dir).unwrap();
    let mut adopted = 0;
    crate::agent_pty::adopt_or_remove(
        &next,
        |_| Err("still refused".to_string()),
        |_| {
            adopted += 1;
            Ok(String::new())
        },
    );
    assert_eq!(adopted, 0, "a closed agent is not taken back");
    let kept = next.agents();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].not_deleted.as_deref(), Some("still refused"));
    drop(next);

    let last = ClusterState::open(&state_dir).unwrap();
    crate::agent_pty::adopt_or_remove(&last, |_| Ok(()), |_| unreachable!());
    drop(last);
    assert!(ClusterState::open(&state_dir).unwrap().agents().is_empty());
}

/// Scenario: A cluster deck adopts an agent after a daemon restart while its sandbox cannot be reached; the deck's state directory is then made read-only, and only after that does the deck reach the sandbox, which restarted meanwhile and refuses it, so the session ends on its own. The deck deletes nothing, leaves the saved entry as it was, and its Substrate settings say the sandbox was kept; closing the agent once the directory is writable deletes it.
#[spec("substrate/restart/038")]
#[test]
fn restart_038_a_sandbox_that_restarted_is_kept_while_the_state_is_read_only() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicUsize;

    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let key = "38".repeat(32);
    let actor = || SavedHost::Actor {
        name: "deck-1-p-restart-038".into(),
    };

    let first = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    first.set_cluster_state(Arc::clone(&state));
    first.run_next_agent_on(
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key.clone())
        .with_saved_host(actor()),
    );
    first
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r038".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().all(|a| a.started) {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    first.shutdown_all();
    drop(first);
    drop(state);

    // The next daemon adopts it over a way to its host that leads nowhere
    // yet, so the session keeps trying; once the state is read-only, the way
    // leads to a host that has since restarted, which refuses it, and the
    // session ends on its own.
    let restarted = serve_host();
    let way = served.dir.path().join("way-038.sock");
    let deleted = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&deleted);
    let next = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    next.set_cluster_state(Arc::clone(&state));
    next.adopt_next_on(
        RemoteLaunch::new_checked(
            Arc::new(DirectTransport::Unix(way.clone())),
            false,
            None,
            Box::new(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        )
        .with_session_key(key.clone())
        .with_saved_host(actor()),
    );
    next.adopt_saved_agents();
    let ids = next.agent_ids();
    assert_eq!(ids.len(), 1, "the agent is adopted");
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::os::unix::fs::symlink(&restarted.socket, &way).unwrap();

    let deadline = Instant::now() + Duration::from_secs(20);
    while state.not_deleted().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the session's end was not shown as a kept sandbox; deletions: {}",
            deleted.load(Ordering::SeqCst)
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        deleted.load(Ordering::SeqCst),
        0,
        "the actor was deleted without a record"
    );
    let shown = state.not_deleted();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].contains("deck-1-p-restart-038")
            && shown[0].contains("was kept")
            && shown[0].contains("restarted")
            && shown[0].contains("Close the agent"),
        "{}",
        shown[0]
    );
    let map: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(state_dir.join("actor-map.json")).unwrap())
            .unwrap();
    assert_eq!(
        map["agents"][0]["started"],
        serde_json::json!(true),
        "{map}"
    );
    assert_ne!(
        map["agents"][0]["closing"],
        serde_json::json!(true),
        "{map}"
    );

    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    next.close_agent(&ids[0])
        .expect("the close is recorded now");
    let deadline = Instant::now() + Duration::from_secs(20);
    while deleted.load(Ordering::SeqCst) == 0 || !state.agents().is_empty() {
        assert!(
            Instant::now() < deadline,
            "the close did not delete the kept sandbox: {:?}",
            state.agents()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    assert!(state.not_deleted().is_empty());
    next.shutdown_all();
}

/// Scenario: A cluster deck folds two reports of one agent, Thinking and then Idle, but the save of the first finishes after the second's. The actor map keeps Idle, as the card last showed. After the pane restarts its agent, a save the deck read for the agent before the restart is not kept for the new one, whether it looks the agent up after the restart or had already found its launch before it.
#[spec("substrate/restart/039")]
#[test]
fn restart_039_card_status_saves_keep_the_order_the_deck_folded_them() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::event::{AgentType, EventType};
    use crate::substrate::cluster_state::{
        ClusterState, SavedHost, SavedStatus, next_status_revision,
    };

    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let state = ClusterState::open(&state_dir).unwrap();
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.set_cluster_state(Arc::clone(&state));
    registry.run_next_agent_on(
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key("39".repeat(32))
        .with_saved_host(SavedHost::Actor {
            name: "deck-1-p-restart-039".into(),
        }),
    );
    let first = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r039".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().all(|a| a.started) {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = |session: &str, event_type: EventType| SavedStatus {
        session_id: session.into(),
        agent_type: AgentType::ClaudeCode,
        event_type,
        timestamp: chrono::Utc::now(),
        blocked: None,
    };
    let saved = || {
        state.agents()[0]
            .status
            .clone()
            .map(|s| (s.session_id, s.event_type))
    };

    // Folded Thinking, then Idle; Idle's save finishes first.
    let (thinking, idle) = (next_status_revision(), next_status_revision());
    registry.save_card_status(&first, idle, &status("s-1", EventType::Idle));
    registry.save_card_status(&first, thinking, &status("s-1", EventType::Thinking));
    assert_eq!(
        saved(),
        Some(("s-1".into(), EventType::Idle)),
        "the older fold is not saved over the newer"
    );

    // A save for the agent that already found its launch, then paused.
    let resolved = registry
        .remote_launch_of(&first)
        .expect("the agent runs on a host");
    // The pane restarts its agent; a save read for the agent before it is dropped.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(registry.respawn_agent_for_pane("r039", "exec cat"))
        .expect("the pane restarts");
    let next = registry
        .pane_current_agent_id("r039")
        .expect("the pane runs an agent");
    assert_ne!(next, first);
    let late = next_status_revision();
    registry.save_card_status(&first, late, &status("s-1", EventType::Thinking));
    assert_ne!(
        saved(),
        Some(("s-1".into(), EventType::Thinking)),
        "the replaced agent's status is not saved"
    );
    resolved.save_status(
        next_status_revision(),
        &first,
        &status("s-old", EventType::Thinking),
    );
    assert_ne!(
        saved(),
        Some(("s-old".into(), EventType::Thinking)),
        "a save that found the launch before the restart is not kept for the next agent"
    );
    registry.save_card_status(
        &next,
        next_status_revision(),
        &status("s-2", EventType::WaitingForInput),
    );
    assert_eq!(saved(), Some(("s-2".into(), EventType::WaitingForInput)));
    registry.shutdown_all();
}

/// A launch on a host nobody serves, whose deletions `deleted` counts and
/// whose step before its cleanup is `first` (recheck of M9a, R1).
fn kept_back_launch(
    dir: &std::path::Path,
    deleted: &Arc<std::sync::atomic::AtomicUsize>,
    first: super::BeforeCleanup,
) -> Arc<RemoteLaunch> {
    let counted = Arc::clone(deleted);
    let launch = RemoteLaunch::new_checked(
        Arc::new(DirectTransport::Unix(dir.join("nobody.sock"))),
        false,
        None,
        Box::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    );
    launch.before_cleanup(first);
    Arc::new(launch)
}

/// Scenario: An agent's session gives up on its host and the deck cannot record that the agent is closing, but a close records it while the session is still deciding to keep the sandbox. The close waits for that decision, finds the held-back deletion and runs it: the sandbox is deleted once, not left behind with nothing to delete it.
#[spec("substrate/restart/041")]
#[test]
fn restart_041_a_close_during_the_hold_back_still_deletes_the_sandbox() {
    let dir = crate::test_temp::tempdir().unwrap();
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (paused_tx, paused) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let launch = kept_back_launch(
        dir.path(),
        &deleted,
        Box::new(move || {
            let _ = paused_tx.send(());
            let _ = released.recv();
            Err("the deck could not record that it is closing".into())
        }),
    );
    let _pty = launch.start(plain_start("exec cat")).unwrap();
    paused
        .recv_timeout(super::FIRST_ATTACH_LIMIT + Duration::from_secs(20))
        .expect("the session gives up and its cleanup asks to record the close");

    // The close, recorded meanwhile, looks for the held-back deletion.
    let closer = Arc::clone(&launch);
    let (ended_tx, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = ended_tx.send(closer.end_withheld());
    });
    assert!(
        ended.recv_timeout(Duration::from_millis(500)).is_err(),
        "the close did not wait for the session's decision"
    );
    release.send(()).unwrap();
    assert!(
        ended.recv_timeout(Duration::from_secs(20)).unwrap(),
        "the close found the held-back deletion"
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while deleted.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the sandbox was not deleted");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
}

/// Scenario: An agent's session gives up on its host and its deletion is held back because the deck could not record the close. When the close comes and no thread can be started for the deletion, the close runs it itself: the sandbox is deleted once before the close returns.
#[spec("substrate/restart/042")]
#[test]
fn restart_042_a_held_back_deletion_runs_on_the_close_when_no_thread_starts() {
    let dir = crate::test_temp::tempdir().unwrap();
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let launch = kept_back_launch(
        dir.path(),
        &deleted,
        Box::new(|| Err("the deck could not record that it is closing".into())),
    );
    let mut pty = launch.start(plain_start("exec cat")).unwrap();
    let deadline = Instant::now() + super::FIRST_ATTACH_LIMIT + Duration::from_secs(20);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the session never gave up");
        std::thread::sleep(Duration::from_millis(20));
    }
    super::REFUSE_CLEANUP_THREAD.store(true, Ordering::SeqCst);
    let mut ran = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ran {
        assert!(
            Instant::now() < deadline,
            "the deletion was never held back"
        );
        ran = launch.end_withheld();
        std::thread::sleep(Duration::from_millis(20));
    }
    super::REFUSE_CLEANUP_THREAD.store(false, Ordering::SeqCst);
    assert_eq!(
        deleted.load(Ordering::SeqCst),
        1,
        "the close ran the deletion itself"
    );
}

/// Scenario: A cluster deck starts an agent on a repository's branch in a subdirectory of its clone, over a link that does not pass the deck's folder, as an actor's does. The daemon leaves and the next one adopts the agent from its actor map; restarting the agent's pane then starts it again in the same subdirectory of the clone, not in the host's work directory.
#[spec("substrate/restart/022")]
#[test]
fn restart_022_a_pane_restart_after_adoption_starts_in_the_clone() {
    use crate::agent_link::frame::Checkout;
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, SavedHost};

    let served = serve_host();
    // The clone as the host left it: a restart keeps it.
    let inside = served.dir.path().join("work/widgets/packages/app");
    std::fs::create_dir_all(&inside).unwrap();
    let state_dir = served.dir.path().join("deck-state");
    let key = "56".repeat(32);
    let host = || {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key.clone())
        .with_saved_host(SavedHost::Actor {
            name: "deck-1-p-restart-022".into(),
        })
    };
    let cwds = served.dir.path().join("cwds");
    let command = format!("pwd >> {}; exec cat", cwds.display());
    let lines = |count: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let text = std::fs::read_to_string(&cwds).unwrap_or_default();
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            if lines.len() >= count {
                return lines;
            }
            assert!(Instant::now() < deadline, "{count} starts: {text:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    let first = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    first.set_cluster_state(Arc::clone(&state));
    first.run_next_agent_on(host().with_checkout(Checkout {
        name: "widgets".into(),
        url: "https://example.test/team/widgets.git".into(),
        branch: Some("feature".into()),
        subdir: Some("packages/app".into()),
        commit: None,
        new_branches: None,
    }));
    first
        .spawn_agent(SpawnOptions {
            command: Some(&command),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r022".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let deadline = Instant::now() + Duration::from_secs(20);
    while !state.agents().iter().all(|a| a.started) {
        assert!(Instant::now() < deadline, "the agent never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    let inside = inside.canonicalize().unwrap();
    assert_eq!(lines(1), [inside.display().to_string()]);
    first.shutdown_all();
    drop(first);
    drop(state);

    let next = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    next.set_cluster_state(Arc::clone(&state));
    next.adopt_next_on(host());
    next.adopt_saved_agents();
    assert_eq!(state.agents().len(), 1, "the agent is adopted");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(next.respawn_agent_for_pane("r022", &command))
        .expect("the pane restarts");
    assert_eq!(
        lines(2),
        [inside.display().to_string(), inside.display().to_string()],
        "the restart starts in the clone's subdirectory"
    );
    next.shutdown_all();
}

/// Scenario: An agent taken back after the deck restarted had seven messages it had not confirmed, one of them not shaped as a message id. The clients' lines say the deck restarted, then name the first three messages and count the rest, leaving the malformed one out; with one message they name it alone, and with none there is only the first line.
#[spec("substrate/restart/026")]
#[test]
fn restart_026_the_restart_lines_name_at_most_three_messages() {
    use crate::agent_pty::{PlacementView, RESTARTED_LINE, RestartedView};
    let id = |n: u64| format!("m-k3xzq2ab-{n:016x}");
    let lines = |unconfirmed: Vec<String>| {
        PlacementView {
            restarted: Some(RestartedView { unconfirmed }),
            ..PlacementView::default()
        }
        .restart_lines()
    };
    let mut ids: Vec<String> = (1..=6).map(id).collect();
    ids.insert(1, "m-1\x1b[2J".to_string());
    let seven = lines(ids);
    assert_eq!(seven[0], RESTARTED_LINE);
    assert_eq!(
        seven[1],
        format!(
            "May not have arrived, not sent again: {}, {}, {} (+3 more)",
            id(1),
            id(2),
            id(3)
        )
    );
    assert_eq!(
        lines(vec![id(9)])[1],
        format!("May not have arrived, not sent again: {}", id(9))
    );
    assert_eq!(lines(Vec::new()), [RESTARTED_LINE]);
    assert!(PlacementView::default().restart_lines().is_empty());
}

/// A transport whose host cannot be made: Substrate refused its actor.
#[derive(Debug)]
struct Refused(&'static str);

impl crate::agent_link::transport::LinkTransport for Refused {
    fn prepare(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { Err(self.0.to_string()) })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async { Err(std::io::Error::other("never dialled")) })
    }

    fn describe(&self) -> String {
        "refused".into()
    }
}

/// Scenario: A cluster deck starts an agent, and Substrate refuses its sandbox because no worker has room. The pane's last line gives that reason and the agent ends; its link reads that its start failed, not that the link was lost, and its placement keeps the reason and the card line both clients show, `Did not start:` and the same words.
#[spec("substrate/start/005")]
#[test]
fn start_005_a_start_the_cluster_refuses_reads_start_failed_with_its_reason() {
    const NO_ROOM: &str = "the cluster has no room for the agent: no worker has room for the actor";
    let launch = RemoteLaunch::new(Arc::new(Refused(NO_ROOM)), false, None, Box::new(|| {}));
    let mut pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("true".into()),
            shell: None,
            cwd: None,
            env: Vec::new(),
            rows: 24,
            cols: 80,
            role: None,
            receipt_spool: None,
        })
        .unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, NO_ROOM);
    let deadline = Instant::now() + Duration::from_secs(10);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the agent never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(launch.link_state(), super::LinkState::StartFailed);
    let view = launch.view();
    assert_eq!(view.link, crate::agent_pty::LinkView::StartFailed);
    assert_eq!(view.badge(), "Substrate · start failed");
    assert_eq!(view.start_error.as_deref(), Some(NO_ROOM));
    assert_eq!(
        view.start_failed_line().as_deref(),
        Some(format!("Did not start: {NO_ROOM}").as_str())
    );
}

/// Scenario: A deck starts an agent from a repository on an in-process agent host, and the host cannot make its checkout. The pane says the agent did not start, its pane's agent is listed to the clients with its start failed and git's reason until it is closed, and an attach stream opened to it, before or after, ends once it has sent what the pane showed; closing it removes it from the list.
#[spec("substrate/start/006")]
#[test]
fn start_006_a_clone_that_fails_ends_the_pane_as_a_start_that_failed() {
    use crate::agent_link::frame::Checkout;
    use crate::agent_pty::{AgentPtyRegistry, LinkView, SpawnOptions};

    let served = serve_host();
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.run_next_agent_on(
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        // Not one plain folder name, so the host refuses the checkout before
        // it runs git: in-process, its git would be this test binary.
        .with_checkout(Checkout {
            name: "../widgets".into(),
            url: "https://example.test/team/widgets.git".into(),
            branch: None,
            subdir: None,
            commit: None,
            new_branches: None,
        }),
    );
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "s006".into())],
            ..SpawnOptions::default()
        })
        .expect("the pane opens");
    let before = registry.subscribe(&id).expect("attach while it starts");
    let deadline = Instant::now() + Duration::from_secs(60);
    let listed = loop {
        if let Some(record) = registry.failed_start_records().into_iter().next() {
            break record;
        }
        assert!(Instant::now() < deadline, "the start never failed");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(listed.id, id);
    assert!(registry.agent_records().is_empty(), "no live agent");
    let placement = listed.placement.expect("its placement");
    assert_eq!(placement.link, LinkView::StartFailed);
    let line = placement.start_failed_line().expect("the card line");
    assert!(line.starts_with("Did not start: "), "{line}");
    assert!(
        String::from_utf8_lossy(&registry.snapshot(&id).unwrap())
            .contains("the agent did not start on its host"),
        "the pane says so"
    );
    let mut ended = before.streams_ended;
    assert!(*ended.borrow_and_update(), "the open stream ends");
    let after = registry.subscribe(&id).expect("attach after it failed");
    assert!(*after.streams_ended.borrow(), "a later stream ends too");

    registry.close_agent(&id).expect("it closes");
    assert!(registry.failed_start_records().is_empty());
}

/// Scenario: Substrate refuses an agent's sandbox because no worker has room, so its pane's one line says so and nothing will draw it again. A client whose pane is another size attaches afterwards, then one of a third size, and each is still sent that line.
#[spec("substrate/start/010")]
#[test]
fn start_010_a_failed_starts_reason_outlives_a_client_of_another_size() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    const NO_ROOM: &str = "the cluster has no room for the agent: no worker has room for the actor";
    let registry = Arc::new(AgentPtyRegistry::new());
    registry.run_next_agent_on(RemoteLaunch::new(
        Arc::new(Refused(NO_ROOM)),
        false,
        None,
        Box::new(|| {}),
    ));
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "s010".into())],
            ..SpawnOptions::default()
        })
        .expect("the pane opens");
    let deadline = Instant::now() + Duration::from_secs(60);
    while registry.failed_start_records().is_empty() {
        assert!(Instant::now() < deadline, "the start never failed");
        std::thread::sleep(Duration::from_millis(20));
    }
    for size in [(30, 90), (45, 160)] {
        let attached = registry
            .subscribe_with_viewport(&id, Some(size), true)
            .expect("a client attaches");
        assert_eq!((attached.pty_rows, attached.pty_cols), size);
        let shown = String::from_utf8_lossy(&attached.snapshot).into_owned();
        assert!(shown.contains(NO_ROOM), "at {size:?}: {shown:?}");
        registry.release_viewer(&id, attached.viewer.as_deref().expect("a viewer"));
    }
    registry.close_agent(&id).expect("it closes");
}

/// An agent opened as `pane` in `registry`, on `launch`.
fn opened(
    registry: &Arc<crate::agent_pty::AgentPtyRegistry>,
    launch: RemoteLaunch,
    pane: &str,
    command: &str,
) -> String {
    registry.run_next_agent_on(launch);
    registry
        .spawn_agent(crate::agent_pty::SpawnOptions {
            command: Some(command),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.into())],
            ..Default::default()
        })
        .expect("the pane opens")
}

/// What a client whose pane is `size` is sent when it attaches.
fn shown_at(registry: &crate::agent_pty::AgentPtyRegistry, id: &str, size: (u16, u16)) -> String {
    let attached = registry
        .subscribe_with_viewport(id, Some(size), true)
        .expect("a client attaches");
    assert_eq!((attached.pty_rows, attached.pty_cols), size);
    registry.release_viewer(id, attached.viewer.as_deref().expect("a viewer"));
    String::from_utf8_lossy(&attached.snapshot).into_owned()
}

/// Scenario: A client of another size attaches to an agent that is still starting, and just as its size is being applied Substrate refuses the sandbox and the pane's line says why. The client is still sent that line, and so is one of a third size that attaches after it.
#[spec("substrate/start/011")]
#[test]
fn start_011_a_start_that_fails_while_a_client_resizes_still_says_why() {
    use crate::agent_pty::AgentPtyRegistry;
    let open = Arc::new(AtomicBool::new(false));
    let launch = RemoteLaunch::new(
        Arc::new(RefusedOnce(Arc::clone(&open))),
        false,
        None,
        Box::new(|| {}),
    );
    let registry = Arc::new(AgentPtyRegistry::new());
    let id = opened(&registry, launch, "s011", "exec cat");
    registry.before_next_resize(&id, move |bus| {
        open.store(true, Ordering::SeqCst);
        wait_for("the pane's line", || {
            String::from_utf8_lossy(&bus.snapshot()).contains("no room")
        });
    });
    let first = shown_at(&registry, &id, (30, 90));
    assert!(first.contains("no room"), "the resizing client: {first:?}");
    wait_for("the failed start is listed", || {
        !registry.failed_start_records().is_empty()
    });
    let second = shown_at(&registry, &id, (45, 160));
    assert!(second.contains("no room"), "the next client: {second:?}");
    registry.close_agent(&id).expect("it closes");
}

/// A transport whose host is refused once the test allows it.
#[derive(Debug)]
struct RefusedOnce(Arc<AtomicBool>);

impl crate::agent_link::transport::LinkTransport for RefusedOnce {
    fn prepare(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            while !self.0.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Err("the cluster has no room for the agent".into())
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        Box::pin(async { Err(std::io::Error::other("never dialled")) })
    }

    fn describe(&self) -> String {
        "refused once allowed".into()
    }
}

/// Scenario: An agent's command does not exist on its host, so its start fails and its pane says so; restarting the pane with a command that does exist runs the agent in the same host. The clients are then told the agent is running rather than that its start failed, with no reason left, and a client of another size is sent none of what the agent drew at the old one. A second missing command after the first reads as a failed start again, with its own reason.
#[spec("substrate/start/012")]
#[test]
fn start_012_a_restart_that_runs_is_no_longer_a_failed_start() {
    use crate::agent_pty::{AgentPtyRegistry, LinkView};
    let served = serve_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let registry = Arc::new(AgentPtyRegistry::new());
    opened(&registry, launch, "s012", "/no/such/first");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let failed = |command: &str| {
        wait_for("the failed start is listed", || {
            !registry.failed_start_records().is_empty()
        });
        let record = registry.failed_start_records().remove(0);
        let placement = record.placement.expect("its placement");
        assert_eq!(placement.link, LinkView::StartFailed);
        let why = placement.start_error.expect("its reason");
        assert!(why.contains(command), "{why}");
    };
    failed("/no/such/first");
    runtime
        .block_on(registry.respawn_agent_for_pane("s012", "/no/such/second"))
        .expect("the pane restarts");
    failed("/no/such/second");

    let id = runtime
        .block_on(registry.respawn_agent_for_pane("s012", "echo drawn-at-24x80; exec cat"))
        .expect("the pane restarts");
    wait_for("the agent runs", || {
        String::from_utf8_lossy(&registry.snapshot(&id).unwrap()).contains("drawn-at-24x80")
    });
    assert!(registry.failed_start_records().is_empty());
    let record = registry.agent_records().remove(0);
    assert_eq!(record.id, id);
    let placement = record.placement.expect("its placement");
    assert_eq!(placement.link, LinkView::Connected);
    assert_eq!(placement.start_error, None);
    assert_eq!(placement.start_failed_line(), None);
    let resized = shown_at(&registry, &id, (30, 90));
    assert!(!resized.contains("drawn-at-24x80"), "{resized:?}");
    registry.shutdown_all();
}

/// Scenario: An agent runs and prints, and then its host reports that it ended but not how, because asking failed. Its pane says the agent ended, not that it did not start, its placement is not a failed start, and a client of another size is sent the deck's line without what the agent drew at the old size.
#[spec("substrate/start/013")]
#[test]
fn start_013_an_agent_that_ran_and_ended_with_an_error_did_start() {
    use crate::agent_pty::AgentPtyRegistry;
    let served = serve_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let registry = Arc::new(AgentPtyRegistry::new());
    let id = opened(&registry, launch, "s013", "echo drawn-at-24x80; exec cat");
    let launch = registry.remote_launch_of(&id).expect("its launch");
    let shown = || String::from_utf8_lossy(&registry.snapshot(&id).unwrap()).into_owned();
    wait_for("the agent runs", || shown().contains("drawn-at-24x80"));
    let core = Arc::clone(&launch.live_session().expect("its session").core);
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(core.exited(1, None, None, Some("No child processes".into())));
    wait_for("the pane's line", || shown().contains("No child processes"));
    let whole = shown();
    assert!(!whole.contains("did not start"), "{whole:?}");
    assert_eq!(launch.start_error(), None);
    assert_eq!(launch.link_state(), super::LinkState::Connected);
    let resized = shown_at(&registry, &id, (30, 90));
    assert!(!resized.contains("drawn-at-24x80"), "{resized:?}");
    assert!(resized.contains("No child processes"), "{resized:?}");
    registry.shutdown_all();
}

/// Scenario: Substrate refuses an agent's sandbox so early that the link has already told every pane it knew of when this agent's pane is registered, and the link's end then closes what is left. The pane still gets the one line saying why, and reads that its start failed.
#[spec("substrate/start/014")]
#[test]
fn start_014_a_pane_registered_as_its_link_ends_is_told_why() {
    use super::StartStep;
    use std::sync::atomic::AtomicU8;
    const NO_ROOM: &str = "the cluster has no room for the agent";
    // 1: the link ended; 2: the generation is registered; 3: the link's end
    // closed it. Each side waits for the other's step.
    let at = Arc::new(AtomicU8::new(0));
    let reached = {
        let at = Arc::clone(&at);
        move |step: u8| wait_for("the other side", || at.load(Ordering::SeqCst) >= step)
    };
    let launch = RemoteLaunch::new(Arc::new(Refused(NO_ROOM)), false, None, Box::new(|| {}))
        .with_start_steps(Arc::new(move |step| match step {
            StartStep::Registering => reached(1),
            StartStep::Registered => {
                at.store(2, Ordering::SeqCst);
                reached(3);
            }
            StartStep::LinkEnded => {
                at.store(1, Ordering::SeqCst);
                reached(2);
            }
            StartStep::Swept => at.store(3, Ordering::SeqCst),
        }));
    let mut pty = launch.start(start_command("true")).unwrap();
    let mut shown = String::new();
    pty.reader.read_to_string(&mut shown).unwrap();
    assert_eq!(shown.matches(NO_ROOM).count(), 1, "{shown:?}");
    assert!(pty.child.try_wait().unwrap().is_some(), "it ended");
    assert_eq!(launch.link_state(), super::LinkState::StartFailed);
}

/// A host that answers each frame a daemon sends it with what `answer`
/// gives, and acknowledges the sequenced ones.
fn serve_scripted_host(
    answer: impl Fn(&crate::agent_link::frame::Frame) -> Vec<crate::agent_link::frame::Frame>
    + Send
    + 'static,
) -> (tempfile::TempDir, std::path::PathBuf) {
    use crate::agent_link::frame::Frame;
    use crate::agent_link::session;
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("host.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                let stream = crate::agent_link::transport::Metered::new(stream);
                let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
                    continue;
                };
                while let Ok(frame) = session::recv(&mut ws).await {
                    let mut answers = answer(&frame);
                    if let Frame::Seq(seq, _) = frame {
                        answers.push(Frame::Ack(seq));
                    }
                    for frame in &answers {
                        if session::send(&mut ws, frame).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
    });
    (dir, socket)
}

/// The greeting of a scripted host running generation 1.
fn scripted_hello(ran: Option<bool>) -> crate::agent_link::frame::Frame {
    scripted_hello_of(1, crate::agent_link::frame::HostState::Running, ran)
}

/// The greeting of a scripted host whose newest generation is `generation`.
fn scripted_hello_of(
    generation: u32,
    state: crate::agent_link::frame::HostState,
    ran: Option<bool>,
) -> crate::agent_link::frame::Frame {
    use crate::agent_link::frame::{Frame, Hello, HostInput, LINK_VERSION};
    Frame::Hello(Hello {
        link: LINK_VERSION,
        host_version: "scripted".into(),
        boot_id: "scripted-boot".into(),
        state,
        generation,
        out_head: 0,
        out_tail: 0,
        in_applied: 0,
        input: Some(HostInput::default()),
        ran,
        reads_repositories: false,
    })
}

/// Generation 1's exit with `error`, as a host that could not start it says.
fn scripted_exit(error: &str) -> crate::agent_link::frame::Frame {
    scripted_exit_of(1, error)
}

fn scripted_exit_of(generation: u32, error: &str) -> crate::agent_link::frame::Frame {
    use crate::agent_link::frame::{Event, Frame, Sequenced};
    Frame::Seq(
        1,
        Sequenced::Event(Event::Exited {
            generation,
            code: None,
            signal: None,
            error: Some(error.into()),
        }),
    )
}

/// Scenario: A new daemon takes back an agent started from a repository. Its host says the clone is still under way, or is too old to say: the daemon sends it no signal, does not let it sleep, and a clone that then fails ends the pane as a start that failed, with git's reason. A host that says the agent ran is asked for one redraw, its agent may sleep, and an error in its end is not a failed start.
#[spec("substrate/restart/057")]
#[test]
fn restart_057_an_adopted_agent_is_asked_to_redraw_only_once_it_ran() {
    use crate::agent_link::frame::{Checkout, Frame, Sequenced};
    for ran in [None, Some(false), Some(true)] {
        let signals = Arc::new(std::sync::Mutex::new(Vec::new()));
        let heard = Arc::clone(&signals);
        let (_dir, socket) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) => vec![scripted_hello(ran)],
            Frame::Seq(_, Sequenced::Signal { signo, .. }) => {
                heard.lock().unwrap().push(*signo);
                Vec::new()
            }
            // Typed after the greeting, so after any signal it led to.
            Frame::Seq(_, Sequenced::In(_)) => vec![scripted_exit("git clone: fatal: no")],
            _ => Vec::new(),
        });
        let next = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(socket)),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key("ab".repeat(32))
        .with_checkout(Checkout {
            name: "widgets".into(),
            url: "https://example.test/team/widgets.git".into(),
            branch: None,
            subdir: None,
            commit: None,
            new_branches: None,
        });
        let mut pty = next
            .adopt(1, "scripted-boot".into(), plain_start("exec cat"))
            .unwrap();
        wait_for("it is taken back", || next.restarted().is_some());
        let core = Arc::clone(&next.live_session().expect("its session").core);
        assert_eq!(core.checking_out(), ran != Some(true), "{ran:?}");
        pty.writer.write_all(b"go on").unwrap();
        let mut shown = String::new();
        pty.reader.read_to_string(&mut shown).unwrap();
        assert!(shown.contains("git clone: fatal: no"), "{ran:?}: {shown:?}");
        let signals = signals.lock().unwrap().clone();
        if ran == Some(true) {
            assert_eq!(signals, [libc::SIGWINCH]);
            assert_eq!(next.start_error(), None);
        } else {
            assert_eq!(signals, [0; 0], "{ran:?}");
            assert_eq!(next.link_state(), super::LinkState::StartFailed);
            assert_eq!(next.start_error().as_deref(), Some("git clone: fatal: no"));
        }
        assert_eq!(shown.contains("did not start"), ran != Some(true));
    }
}

/// Scenario: An agent's pane was restarted before the deck was, and the new run could not start on its host, which the next daemon learns once it took the agent back: from the host's next report, or because the run had already ended. The agent ran before the pane was restarted, so its card says that it ended and its sandbox is kept, and it is not a start that failed. An agent whose pane was never restarted is one.
#[spec("substrate/start/031")]
#[test]
fn start_031_an_agent_that_ran_before_a_pane_restart_is_no_failed_start() {
    use crate::agent_link::frame::{Frame, HostState, Sequenced};
    for (generation, state) in [
        (1, HostState::Running),
        (1, HostState::Exited),
        (2, HostState::Running),
        (2, HostState::Exited),
    ] {
        let (_dir, socket) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) => vec![scripted_hello_of(generation, state, Some(false))],
            Frame::Seq(_, Sequenced::In(_)) => {
                vec![scripted_exit_of(generation, "no such command")]
            }
            _ => Vec::new(),
        });
        let next = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(socket)),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key("ab".repeat(32));
        let failed = Arc::new(std::sync::Mutex::new(Vec::new()));
        let saved = Arc::clone(&failed);
        next.on_start_failed(Box::new(move |why, _| {
            saved.lock().unwrap().push(why.to_string());
            None
        }));
        next.keep_unless_closed(Box::new(|_| {}));
        let mut pty = next
            .adopt(generation, "scripted-boot".into(), plain_start("exec cat"))
            .unwrap();
        wait_for("it is taken back", || next.restarted().is_some());
        let _ = pty.writer.write_all(b"go on");
        let mut shown = String::new();
        pty.reader.read_to_string(&mut shown).unwrap();
        let never_ran = generation == 1;
        assert_eq!(next.start_error().is_some(), never_ran, "{shown:?}");
        assert_eq!(failed.lock().unwrap().len(), usize::from(never_ran));
        assert_eq!(next.kept().is_some(), !never_ran, "{shown:?}");
    }
}

/// Scenario: A host ends an agent's start, or refuses the deck's session, with a reason that holds terminal control sequences, marks that reorder text, a line break, what looks like a token, and far more text than a reason has. The pane's last line is the reason the agent's record carries, word for word: one short printable line with the token hidden. A client of another size that attaches afterwards is sent that same line.
#[spec("substrate/start/015")]
#[test]
fn start_015_a_hosts_reason_is_cleaned_once_for_the_record_and_the_pane() {
    use crate::agent_link::frame::{Frame, LinkError, Sequenced};
    use crate::agent_pty::AgentPtyRegistry;
    // Made up, and split so that no scanner takes it for one.
    let token = format!("{}_{}", "ghp", "Zz19".repeat(9));
    let hostile = format!(
        "REASON\x1b]0;title\x07\x1b[2J\u{202e}one\r\ntwo {token} {}",
        "long ".repeat(50_000)
    );
    for (lead, refused) in [("the agent did not start on its host: ", false), ("", true)] {
        let why = hostile.clone();
        let (_dir, socket) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) if refused => vec![Frame::Error(LinkError {
                code: LinkError::UNAUTHORIZED.into(),
                message: why.clone(),
            })],
            Frame::Attach(_) => vec![scripted_hello(Some(false))],
            Frame::Seq(_, Sequenced::Start(_)) => vec![scripted_exit(&why)],
            _ => Vec::new(),
        });
        let launch = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(socket)),
            false,
            None,
            Box::new(|| {}),
        );
        let registry = Arc::new(AgentPtyRegistry::new());
        let id = opened(&registry, launch, "s015", "exec cat");
        wait_for("the failed start is listed", || {
            !registry.failed_start_records().is_empty()
        });
        let placement = registry.failed_start_records().remove(0).placement.unwrap();
        let why = placement.start_error.expect("its reason");
        assert!(why.contains("REASON") && why.contains("one two"), "{why:?}");
        assert!(!why.contains(char::is_control), "{why:?}");
        assert!(!why.contains('\u{202e}'), "{why:?}");
        assert!(!why.contains("Zz19"), "{why:?}");
        assert_eq!(why.chars().count(), super::REASON_CHARS);
        let line = format!("\r\n[dot-agent-deck] {lead}{why}\r\n");
        assert_eq!(
            String::from_utf8_lossy(&registry.snapshot(&id).unwrap()),
            line
        );
        assert_eq!(shown_at(&registry, &id, (30, 90)), line);
        registry.close_agent(&id).expect("it closes");
    }
}

/// A transport that dials only once `open` is set, letting the test act
/// before the host greets (recheck 6 of M9a, R1).
#[derive(Debug)]
struct HeldUntil {
    inner: DirectTransport,
    open: Arc<AtomicBool>,
}

impl crate::agent_link::transport::LinkTransport for HeldUntil {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            while !self.open.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(())
        })
    }

    fn dial(
        &self,
    ) -> crate::agent_link::transport::BoxFuture<
        '_,
        std::io::Result<Box<dyn crate::agent_link::transport::LinkIo>>,
    > {
        self.inner.dial()
    }

    fn describe(&self) -> String {
        "held until opened".into()
    }
}

/// Scenario: A daemon starts an agent and leaves it with one message it had not confirmed; the next daemon adopts it, and its pane is restarted. Restarted after the host greeted the adoption, the old run is reported taken back until the new one starts, which is not. Restarted before the host greets it, the new run is not reported taken back even once the greeting comes and the new run is printing.
#[spec("substrate/restart/048")]
#[test]
fn restart_048_a_pane_restarted_before_the_adoption_greeting_is_not_reported_taken_back() {
    for early in [false, true] {
        let served = serve_host();
        let key = if early { "48" } else { "84" }.repeat(32);
        let first = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key.clone());
        let (boot_tx, boot) = std::sync::mpsc::channel();
        first.on_first_attach(Box::new(move |id| {
            let _ = boot_tx.send(id.to_string());
            Ok(())
        }));
        let mut pty = first
            .start(plain_start("stty -echo; echo GEN-ONE; exec cat"))
            .unwrap();
        let mut seen = String::new();
        read_until(&mut pty.reader, &mut seen, "GEN-ONE");
        let boot = boot.recv_timeout(Duration::from_secs(20)).unwrap();
        first.leave();
        drop(pty);

        let open = Arc::new(AtomicBool::new(!early));
        let next = RemoteLaunch::new(
            Arc::new(HeldUntil {
                inner: DirectTransport::Unix(served.socket.clone()),
                open: Arc::clone(&open),
            }),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key)
        .with_unconfirmed(vec!["m-k3xzq2ab-0f3c9a71d2e4b850".into()]);
        let adopted = next.adopt(1, boot, plain_start("exec cat")).unwrap();
        if !early {
            assert!(
                restarted_within(&next, Duration::from_secs(20)).is_some(),
                "the adopted run is reported taken back"
            );
        }
        let hold = next.hold().expect("the session is open");
        let mut second = next
            .start(plain_start("stty -echo; echo GEN-TWO; exec cat"))
            .unwrap();
        open.store(true, Ordering::SeqCst);
        let mut output = String::new();
        read_until(&mut second.reader, &mut output, "GEN-TWO");
        let deadline = Instant::now() + Duration::from_secs(20);
        while next.link_state() != super::LinkState::Connected {
            assert!(Instant::now() < deadline, "the link never connected");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(next.last_generation(), Some(2));
        assert_eq!(
            restarted_within(&next, Duration::from_secs(2)),
            None,
            "the new run is not reported taken back (pane restarted {} the greeting)",
            if early { "before" } else { "after" }
        );
        assert_eq!(next.view().restarted, None);
        drop((second, adopted, hold));
        next.leave();
    }
}

/// Scenario: A daemon starts a dispatcher, which has one message it had not confirmed when the daemon goes; the next daemon takes it back and names the message, then its pane is restarted. The deck's saved state no longer holds the message, a count read before the restart cannot put it back, and the daemon after that takes the new run back naming nothing, as an ordinary agent.
#[spec("substrate/restart/049")]
#[test]
fn restart_049_a_pane_restart_retires_the_old_runs_unconfirmed_messages() {
    use crate::agent_pty::{AgentPtyRegistry, SpawnOptions};
    use crate::substrate::cluster_state::{ClusterState, MAP_FILE, SavedHost};

    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let key = "49".repeat(32);
    let old = "m-k3xzq2ab-0f3c9a71d2e4b850";
    let actor = || SavedHost::Actor {
        name: "deck-1-p-restart-049".into(),
    };
    let launch = || {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(served.socket.clone())),
            false,
            None,
            Box::new(|| {}),
        )
        .with_session_key(key.clone())
        .with_saved_host(actor())
    };
    let wait = |what: &str, mut done: Box<dyn FnMut() -> bool + '_>| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let restarted_of = |registry: &AgentPtyRegistry| {
        registry
            .agent_records()
            .into_iter()
            .find_map(|record| record.placement.and_then(|p| p.restarted))
    };

    let first = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    first.set_cluster_state(Arc::clone(&state));
    first.run_next_agent_on(launch());
    first
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            authoring_kind: Some(crate::authoring_seeds::AuthoringKind::Dispatcher),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "r049".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    wait(
        "the agent never started",
        Box::new(|| state.agents().iter().all(|a| a.started)),
    );
    // What the first daemon's inbox left unconfirmed.
    state
        .update(&key, |kept| kept.unconfirmed = vec![old.into()])
        .unwrap();
    first.shutdown_all();
    drop(first);
    drop(state);

    let next = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    next.set_cluster_state(Arc::clone(&state));
    next.adopt_next_on(launch());
    next.adopt_saved_agents();
    wait(
        "the adopted run was never reported taken back",
        Box::new(|| restarted_of(&next).is_some()),
    );
    assert_eq!(restarted_of(&next).unwrap().unconfirmed, [old]);
    let kind_of = |registry: &AgentPtyRegistry| registry.agent_records()[0].authoring_kind;
    assert!(kind_of(&next).is_some());
    let before = state.agents()[0].clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(next.respawn_agent_for_pane("r049", "exec cat"))
        .expect("the pane restarts");
    let after = state.agents()[0].clone();
    assert_eq!(after.generation, before.generation + 1);
    assert!(after.unconfirmed.is_empty(), "{:?}", after.unconfirmed);
    let disk = std::fs::read_to_string(state_dir.join(MAP_FILE)).unwrap();
    assert!(!disk.contains(old), "the map on disk still names {old}");
    assert_eq!(restarted_of(&next), None, "the new run is not taken back");
    // A count read for the run before the restart is not kept for this one.
    state
        .keep_unconfirmed(&key, &before.agent_id, before.generation, vec![old.into()])
        .unwrap();
    assert!(state.agents()[0].unconfirmed.is_empty());
    next.shutdown_all();
    drop(next);
    drop(state);

    let third = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&state_dir).unwrap();
    third.set_cluster_state(Arc::clone(&state));
    third.adopt_next_on(launch());
    third.adopt_saved_agents();
    wait(
        "the new run was never taken back by the next daemon",
        Box::new(|| restarted_of(&third).is_some()),
    );
    assert!(
        kind_of(&third).is_none(),
        "a restarted dispatcher is an ordinary agent"
    );
    assert!(
        restarted_of(&third).unwrap().unconfirmed.is_empty(),
        "the new run is not told the old run's messages"
    );
    for id in third.agent_ids() {
        let _ = third.close_agent(&id);
    }
    third.shutdown_all();
}

/// Scenario: An agent is taken back with twenty messages it had not confirmed, oldest first. Its listing carries the newest sixteen, a client reading a listing of twenty keeps only the newest sixteen, and one of exactly sixteen keeps them all. The clients' line names three of the kept ones and counts the other thirteen.
#[spec("substrate/restart/051")]
#[test]
fn restart_051_the_listing_and_its_readers_keep_the_newest_sixteen() {
    use crate::agent_pty::{PlacementView, RestartedView, UNCONFIRMED_CAP};
    let id = |n: u64| format!("m-k3xzq2ab-{n:016x}");
    let twenty: Vec<String> = (0..20).map(id).collect();
    let view = RestartedView::new(&twenty);
    assert_eq!(view.unconfirmed, twenty[20 - UNCONFIRMED_CAP..]);
    let sixteen = RestartedView::new(&twenty[..UNCONFIRMED_CAP]);
    assert_eq!(sixteen.unconfirmed, twenty[..UNCONFIRMED_CAP]);

    let read: RestartedView =
        serde_json::from_value(serde_json::json!({ "unconfirmed": twenty })).unwrap();
    assert_eq!(read.unconfirmed, twenty[20 - UNCONFIRMED_CAP..]);
    let read: RestartedView =
        serde_json::from_value(serde_json::json!({ "unconfirmed": twenty[..16] })).unwrap();
    assert_eq!(read.unconfirmed, twenty[..16]);
    assert!(
        serde_json::from_value::<RestartedView>(serde_json::json!({ "unconfirmed": "m-1" }))
            .is_err()
    );

    // Sent unbounded, as an older or broken daemon might.
    let lines = PlacementView {
        restarted: Some(RestartedView {
            unconfirmed: twenty.clone(),
        }),
        ..PlacementView::default()
    }
    .restart_lines();
    assert_eq!(
        lines[1],
        format!(
            "May not have arrived, not sent again: {}, {}, {} (+13 more)",
            id(4),
            id(5),
            id(6)
        )
    );
}

/// A launch on `socket` whose sandbox is `name`, kept in the deck's actor map
/// under `key`, and whose deletions `deleted` counts.
fn kept_launch(
    socket: &std::path::Path,
    key: &str,
    name: &str,
    deleted: &Arc<std::sync::atomic::AtomicUsize>,
) -> RemoteLaunch {
    let deleted = Arc::clone(deleted);
    RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket.to_path_buf())),
        false,
        None,
        Box::new(move || {
            deleted.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .with_session_key(key.to_string())
    .with_saved_host(crate::substrate::cluster_state::SavedHost::Actor { name: name.into() })
}

/// A daemon of a cluster deck whose state is in `state_dir`.
fn cluster_daemon(
    state_dir: &std::path::Path,
) -> (
    Arc<crate::agent_pty::AgentPtyRegistry>,
    Arc<crate::substrate::cluster_state::ClusterState>,
) {
    // A daemon before it in the same test lets the state go once its last
    // thread does, as a daemon process does when it exits.
    let deadline = Instant::now() + Duration::from_secs(20);
    let state = loop {
        match crate::substrate::cluster_state::ClusterState::open(state_dir) {
            Ok(state) => break state,
            Err(e) if Instant::now() < deadline && e.contains("Another DOT Deck process") => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => panic!("the deck's state: {e}"),
        }
    };
    let registry = Arc::new(crate::agent_pty::AgentPtyRegistry::new());
    registry.set_cluster_state(Arc::clone(&state));
    (registry, state)
}

/// An agent that answers each line it is typed with `got:<line>`.
const ANSWERS: &str = "stty -echo; echo ready; while read l; do echo \"got:$l\"; done";

/// Type `text` into `pane`, as a person would.
fn typed(registry: &crate::agent_pty::AgentPtyRegistry, pane: &str, id: &str, text: &str) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(registry.write_user_bytes(pane, id, text.as_bytes()))
        .expect("typed");
}

/// What `id`'s pane shows.
fn shown_in(registry: &crate::agent_pty::AgentPtyRegistry, id: &str) -> String {
    String::from_utf8_lossy(&registry.snapshot(id).unwrap_or_default()).into_owned()
}

/// Scenario: A cluster deck's agent runs in its sandbox when the deck is upgraded, and the new version cannot take it back: the agent's image speaks another version of the link, or refuses this one, or is too old, or runs another start of the agent, or its sandbox restarted. Each time the sandbox is not deleted. The agent stays listed with its pane saying why and that the sandbox was kept, the deck's settings say so too, a restart of the pane is refused and leaves it listed, and the deck's saved record is left as it was. Going back to the version before takes the running agent back, which answers what is typed; closing it then deletes the sandbox.
#[spec("substrate/restart/061")]
#[test]
fn restart_061_an_agent_an_upgrade_cannot_take_back_keeps_its_sandbox() {
    use crate::agent_link::frame::{Frame, HostState, LINK_VERSION, LinkError};
    use crate::agent_pty::LinkView;

    let hello = |change: fn(&mut crate::agent_link::frame::Hello)| {
        let Frame::Hello(mut hello) = scripted_hello(Some(true)) else {
            unreachable!()
        };
        change(&mut hello);
        Frame::Hello(hello)
    };
    let refused = |code: &str, message: &str| {
        Frame::Error(LinkError {
            code: code.into(),
            message: message.into(),
        })
    };
    let cases: Vec<(&str, Frame, &str)> = vec![
        (
            "a newer link",
            hello(|h| h.link = LINK_VERSION + 1),
            "version of DOT Deck that started it",
        ),
        (
            "a host that refuses this link",
            refused(LinkError::INCOMPATIBLE, "this agent host speaks link 0"),
            "version of DOT Deck that started it",
        ),
        (
            "an image from before adoption",
            hello(|h| h.input = None),
            "too old",
        ),
        (
            "another start of the agent",
            hello(|h| h.generation = 7),
            "did not save which start",
        ),
        (
            "a restarted sandbox",
            hello(|h| {
                h.generation = 0;
                h.state = HostState::Empty;
            }),
            "restarted",
        ),
        (
            "a host that refuses the deck's key",
            refused(LinkError::UNAUTHORIZED, "another session key claimed it"),
            "refused this deck",
        ),
    ];
    for (n, (what, answer, why)) in cases.into_iter().enumerate() {
        let served = serve_host();
        let state_dir = served.dir.path().join("deck-state");
        let key = "61".repeat(32);
        let sandbox = format!("deck-1-p-restart-061-{n}");
        let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (first, state) = cluster_daemon(&state_dir);
        let id = opened(
            &first,
            kept_launch(&served.socket, &key, &sandbox, &deleted),
            "r061",
            ANSWERS,
        );
        wait_for("the agent runs", || {
            state.agents().iter().all(|a| a.started) && shown_in(&first, &id).contains("ready")
        });
        first.shutdown_all();
        drop(first);
        drop(state);
        let on_disk = || std::fs::read_to_string(state_dir.join("actor-map.json")).unwrap();
        let record = || {
            let map: serde_json::Value = serde_json::from_str(&on_disk()).unwrap();
            map["agents"][0].clone()
        };
        let saved = record();

        let (_dir, newer) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) => vec![answer.clone()],
            _ => Vec::new(),
        });
        let (next, state) = cluster_daemon(&state_dir);
        next.adopt_next_on(kept_launch(&newer, &key, &sandbox, &deleted));
        next.adopt_saved_agents();
        wait_for(&format!("{what}: the kept sandbox is a problem"), || {
            assert_eq!(
                deleted.load(Ordering::SeqCst),
                0,
                "{what}: the sandbox was deleted"
            );
            !state.not_deleted().is_empty()
        });
        let problem = state.not_deleted().remove(0);
        for words in [sandbox.as_str(), "was kept", why, "Close the agent"] {
            assert!(problem.contains(words), "{what}: no {words:?} in {problem}");
        }
        // The problem is recorded before the agent is listed as over, and
        // before its pane says why: wait for each rather than read it once.
        wait_for(&format!("{what}: it stays listed"), || {
            next.failed_start_records().len() == 1
        });
        let listed = next.failed_start_records();
        assert_eq!(listed.len(), 1, "{what}: it stays listed");
        assert_eq!(listed[0].id, id, "{what}");
        assert_eq!(
            listed[0].placement.as_ref().map(|p| p.link),
            Some(LinkView::Failed),
            "{what}"
        );
        wait_for(&format!("{what}: its pane says why"), || {
            let shown = shown_in(&next, &id);
            [why, "sandbox was kept", "Close the agent"]
                .iter()
                .all(|words| shown.contains(words))
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(next.respawn_agent_for_pane("r061", ANSWERS))
            .expect_err("an agent out of reach is not restarted");
        assert_eq!(next.failed_start_records().len(), 1, "{what}: still listed");
        assert_eq!(deleted.load(Ordering::SeqCst), 0, "{what}");
        assert_eq!(record(), saved, "{what}: the saved record changed");
        next.shutdown_all();
        drop(next);
        drop(state);
        assert_eq!(record(), saved, "{what}: the saved record changed");

        let (back, state) = cluster_daemon(&state_dir);
        back.adopt_next_on(kept_launch(&served.socket, &key, &sandbox, &deleted));
        back.adopt_saved_agents();
        typed(&back, "r061", &id, "typed-after-going-back\r");
        wait_for(&format!("{what}: the version before has it back"), || {
            shown_in(&back, &id).contains("got:typed-after-going-back")
        });
        assert!(state.not_deleted().is_empty(), "{what}");
        assert_eq!(deleted.load(Ordering::SeqCst), 0, "{what}");
        back.close_agent(&id).expect("closed");
        wait_for(&format!("{what}: a close deletes the sandbox"), || {
            deleted.load(Ordering::SeqCst) == 1 && state.agents().is_empty()
        });
        back.shutdown_all();
    }
}

/// Scenario: An agent in Substrate works, and its host is another one when the deck reconnects: the sandbox restarted under it. The agent is gone, but Substrate can bring a sandbox back with its files, so it is kept: the agent stays listed, its pane says the sandbox restarted and was kept, and closing the agent deletes it.
#[spec("substrate/restart/062")]
#[test]
fn restart_062_a_sandbox_that_restarted_under_its_agent_is_kept() {
    let served = serve_host();
    let restarted = serve_host();
    let way = served.dir.path().join("way.sock");
    std::os::unix::fs::symlink(&served.socket, &way).unwrap();
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, state) = cluster_daemon(&served.dir.path().join("deck-state"));
    let id = opened(
        &registry,
        kept_launch(&way, &"62".repeat(32), "deck-1-p-restart-062", &deleted),
        "r062",
        ANSWERS,
    );
    wait_for("the agent runs", || {
        shown_in(&registry, &id).contains("ready")
    });
    std::fs::remove_file(&way).unwrap();
    std::os::unix::fs::symlink(&restarted.socket, &way).unwrap();
    // The host serves one link at a time: this one ends the deck's, which
    // then reaches the restarted sandbox.
    let saved = state.agents().remove(0);
    let other = kept_launch(
        &served.socket,
        &saved.session_key,
        "deck-1-p-restart-062",
        &Arc::default(),
    );
    let pty = other
        .adopt(1, saved.boot_id.expect("saved"), plain_start("exec cat"))
        .unwrap();
    wait_for("the kept sandbox is a problem", || {
        assert_eq!(deleted.load(Ordering::SeqCst), 0, "the sandbox was deleted");
        !state.not_deleted().is_empty()
    });
    // The problem is recorded before the agent is listed as over, and before
    // its pane says why: wait for each rather than read it once.
    wait_for("it stays listed", || {
        registry.failed_start_records().len() == 1
    });
    wait_for("its pane says why", || {
        let shown = shown_in(&registry, &id);
        shown.contains("restarted") && shown.contains("sandbox was kept")
    });
    registry.close_agent(&id).expect("closed");
    wait_for("a close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1 && state.agents().is_empty()
    });
    assert!(state.not_deleted().is_empty());
    other.leave();
    drop(pty);
    registry.shutdown_all();
}

/// Scenario: An agent in Substrate ends by itself, as when a person types exit in it. Its sandbox is not deleted: the agent stays listed, ended, so a client that attaches later can still find and close it. A new daemon lists it as ended too, not as running. Closing it deletes the sandbox.
#[spec("substrate/restart/063")]
#[test]
fn restart_063_an_agent_that_ends_by_itself_stays_until_it_is_closed() {
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let key = "63".repeat(32);
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let launch = || kept_launch(&served.socket, &key, "deck-1-p-restart-063", &deleted);
    let (first, state) = cluster_daemon(&state_dir);
    let id = opened(&first, launch(), "r063", "echo ready; read l; exit 0");
    wait_for("the agent runs", || {
        state.agents().iter().all(|a| a.started) && shown_in(&first, &id).contains("ready")
    });
    typed(&first, "r063", &id, "exit\r");
    wait_for("the agent ends", || first.agent_records().is_empty());
    assert_eq!(
        first
            .failed_start_records()
            .iter()
            .map(|r| r.id.clone())
            .collect::<Vec<_>>(),
        std::slice::from_ref(&id),
        "the ended agent stays listed"
    );
    // Its end has been taken from the host, which does not say it again.
    std::thread::sleep(Duration::from_millis(300));
    first.shutdown_all();
    drop(first);
    drop(state);

    let (next, state) = cluster_daemon(&state_dir);
    next.adopt_next_on(launch());
    next.adopt_saved_agents();
    wait_for("the new daemon knows it ended", || {
        next.agent_records().is_empty()
    });
    assert_eq!(next.failed_start_records().len(), 1);
    assert_eq!(deleted.load(Ordering::SeqCst), 0);
    next.close_agent(&id).expect("closed");
    wait_for("a close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1 && state.agents().is_empty()
    });
    next.shutdown_all();
}

/// Scenario: A person restarts an agent's pane while the deck's state volume takes no writes. The restart is refused before anything is stopped: the agent goes on running and answers what is typed, and its sandbox is not deleted.
#[spec("substrate/restart/064")]
#[test]
fn restart_064_a_pane_restart_the_map_cannot_keep_leaves_the_agent_running() {
    use std::os::unix::fs::PermissionsExt;
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, state) = cluster_daemon(&state_dir);
    let id = opened(
        &registry,
        kept_launch(
            &served.socket,
            &"64".repeat(32),
            "deck-1-p-restart-064",
            &deleted,
        ),
        "r064",
        ANSWERS,
    );
    wait_for("the agent runs", || {
        state.agents().iter().all(|a| a.started) && shown_in(&registry, &id).contains("ready")
    });
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let refused = runtime.block_on(registry.respawn_agent_for_pane("r064", ANSWERS));
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let refused = refused.expect_err("the restart is refused").to_string();
    assert!(refused.contains("was not restarted"), "{refused}");
    assert_eq!(
        registry.agent_ids(),
        std::slice::from_ref(&id),
        "the same agent"
    );
    typed(&registry, "r064", &id, "typed-after-refusal\r");
    wait_for("the same agent answers", || {
        shown_in(&registry, &id).contains("got:typed-after-refusal")
    });
    assert_eq!(deleted.load(Ordering::SeqCst), 0);
    registry.shutdown_all();
}

/// Scenario: A person restarts an agent's pane, and the deck's state volume stops taking writes once the old agent is already stopped, so the new one cannot start. The sandbox with the clone is not deleted: the agent stays listed as ended, and closing it deletes the sandbox.
#[spec("substrate/restart/065")]
#[test]
fn restart_065_a_pane_restart_that_fails_halfway_keeps_the_sandbox() {
    use std::os::unix::fs::PermissionsExt;
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let key = "65".repeat(32);
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let launch = || kept_launch(&served.socket, &key, "deck-1-p-restart-065", &deleted);
    let (registry, state) = cluster_daemon(&state_dir);
    let id = opened(&registry, launch(), "r065", ANSWERS);
    wait_for("the agent runs", || {
        state.agents().iter().all(|a| a.started) && shown_in(&registry, &id).contains("ready")
    });
    let frozen = state_dir.clone();
    registry.once_respawn_is_written(move |_| {
        std::fs::set_permissions(&frozen, std::fs::Permissions::from_mode(0o500)).unwrap();
    });
    registry.adopt_next_on(launch());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let failed = runtime.block_on(registry.respawn_agent_for_pane("r065", ANSWERS));
    failed.expect_err("the new agent cannot start");
    wait_for("the agent stays listed, ended", || {
        registry.failed_start_records().len() == 1
    });
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(deleted.load(Ordering::SeqCst), 0, "the sandbox was deleted");
    let listed = registry.failed_start_records().remove(0).id;
    registry.close_agent(&listed).expect("closed");
    wait_for("a close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1 && state.agents().is_empty()
    });
    registry.shutdown_all();
}

/// Scenario: An agent's sandbox is up, but the deck's state volume takes no writes when the deck would save that the agent started. A deck restart would then take it for one that never started and delete its work, so it is not started: its pane says the deck could not save it, and the host never runs its command.
#[spec("substrate/restart/066")]
#[test]
fn restart_066_an_agent_the_map_cannot_keep_is_not_started() {
    use crate::agent_pty::LinkView;
    use std::os::unix::fs::PermissionsExt;
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let way = served.dir.path().join("way.sock");
    let ran = served.dir.path().join("ran");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, _state) = cluster_daemon(&state_dir);
    let id = opened(
        &registry,
        kept_launch(&way, &"66".repeat(32), "deck-1-p-restart-066", &deleted),
        "r066",
        &format!("echo x >> {}; exec cat", ran.display()),
    );
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    std::os::unix::fs::symlink(&served.socket, &way).unwrap();
    wait_for("the start fails, or the agent runs", || {
        ran.exists() || !registry.failed_start_records().is_empty()
    });
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !ran.exists(),
        "an agent the deck could not save was started"
    );
    let record = registry.failed_start_records().remove(0);
    let placement = record.placement.expect("its placement");
    assert_eq!(placement.link, LinkView::StartFailed);
    let why = placement.start_error.expect("its reason");
    assert!(why.contains("could not save"), "{why}");
    registry.close_agent(&id).expect("closed");
    wait_for("a close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1
    });
    registry.shutdown_all();
}

/// Scenario: An agent in Substrate starts and runs, and then a start's automatic rollback (the one a start-agent runs when the agent's inbox refuses its first prompt) closes the agents it started. The agent's sandbox may hold work, so the rollback leaves it running and listed with its host; a person's close then deletes the sandbox. An agent whose host never greeted the deck never ran, and the same rollback deletes its sandbox at once.
#[spec("substrate/restart/067")]
#[test]
fn restart_067_a_rollback_keeps_an_agent_that_ran() {
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let way = served.dir.path().join("way.sock");
    let ran = served.dir.path().join("ran");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, _state) = cluster_daemon(&state_dir);
    let id = opened(
        &registry,
        kept_launch(&way, &"67".repeat(32), "deck-1-p-restart-067", &deleted),
        "r067",
        &format!("echo x >> {}; exec cat", ran.display()),
    );
    std::os::unix::fs::symlink(&served.socket, &way).unwrap();
    wait_for("the agent runs", || ran.exists());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let roll_back = |id: &str, pane: &str| {
        runtime.block_on(crate::spawn::close_started_agents(
            &registry,
            None,
            None,
            &[crate::spawn::SpawnedAgent {
                id: id.to_string(),
                pane_id: pane.to_string(),
                role_name: None,
            }],
        ))
    };
    assert_eq!(
        roll_back(&id, "r067"),
        crate::spawn::LeftRunning {
            kept: vec![id.clone()],
            not_closed: Vec::new(),
        },
        "the rollback says it kept the agent"
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        deleted.load(Ordering::SeqCst),
        0,
        "a rollback deleted the sandbox of an agent that ran"
    );
    assert!(
        registry
            .agent_records()
            .iter()
            .any(|record| record.id == id),
        "the agent the rollback kept is listed, for a person to close"
    );
    registry.close_agent(&id).expect("a person's close");
    wait_for("a person's close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1
    });

    // Control: a host that never greeted the deck ran nothing.
    let never = served.dir.path().join("never.sock");
    let gone = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let id = opened(
        &registry,
        kept_launch(&never, &"68".repeat(32), "deck-1-p-restart-067b", &gone),
        "r067b",
        "exec cat",
    );
    assert_eq!(
        roll_back(&id, "r067b"),
        crate::spawn::LeftRunning::default()
    );
    wait_for(
        "a rollback deletes the sandbox of an agent that never ran",
        || gone.load(Ordering::SeqCst) == 1,
    );
    registry.shutdown_all();
}

/// Scenario: A start's automatic rollback closes an agent whose host never greeted the deck, while the deck cannot write the file that records the close, so the close is refused. The agent stays listed with its sandbox, its pane keeps its session, and no client is told the pane is gone. Once the file can be written again, a person's close deletes the sandbox.
#[spec("substrate/restart/070")]
#[test]
fn restart_070_a_rollback_whose_close_is_refused_leaves_the_agent_as_it_was() {
    use std::os::unix::fs::PermissionsExt;
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let never = served.dir.path().join("never.sock");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, _state) = cluster_daemon(&state_dir);
    let id = opened(
        &registry,
        kept_launch(&never, &"70".repeat(32), "deck-1-p-restart-070", &deleted),
        "r070",
        "exec cat",
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let state: crate::state::SharedState =
        Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
    runtime.block_on(async { state.write().await.register_pane("r070".into()) });
    let (event_tx, mut events) = tokio::sync::broadcast::channel(64);
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let left = runtime.block_on(crate::spawn::close_started_agents(
        &registry,
        Some(&state),
        Some(&event_tx),
        &[crate::spawn::SpawnedAgent {
            id: id.clone(),
            pane_id: "r070".into(),
            role_name: None,
        }],
    ));
    std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        registry
            .agent_records()
            .iter()
            .any(|record| record.id == id),
        "the premise: the close was refused, so the agent is still listed"
    );
    assert!(left.kept.is_empty(), "{left:?}");
    let [(not_closed, why)] = left.not_closed.as_slice() else {
        panic!("the refused close is its own outcome: {left:?}");
    };
    assert_eq!(*not_closed, id);
    assert!(
        left.sentence()
            .is_some_and(|said| said.contains("may still be running")
                && said.contains(why.trim_end_matches('.'))),
        "{left:?}"
    );
    assert_eq!(deleted.load(Ordering::SeqCst), 0);
    let told: Vec<_> = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|message| {
            matches!(message, crate::event::BroadcastMsg::Event(event) if event.is_daemon_pane_closed())
        })
        .collect();
    assert!(
        told.is_empty(),
        "clients were told the pane is gone: {told:?}"
    );
    assert!(
        runtime.block_on(async { state.read().await.managed_pane_ids.contains("r070") }),
        "the pane of an agent that was not closed was unregistered"
    );
    assert!(!registry.is_pane_closing("r070"));
    registry.close_agent(&id).expect("a person's close");
    wait_for("a person's close deletes the sandbox", || {
        deleted.load(Ordering::SeqCst) == 1
    });
    registry.shutdown_all();
}

/// Scenario: A start's automatic rollback decides to close an agent whose host has not greeted the deck yet, and the host greets it before the close: the first attach is held open until the rollback has decided, and then let through. The agent is never started, so the sandbox the rollback then deletes held no work; an agent that had started before the decision would have been kept.
#[spec("substrate/restart/069")]
#[test]
fn restart_069_a_rollback_never_deletes_the_sandbox_of_an_agent_that_started() {
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let way = served.dir.path().join("way.sock");
    let ran = served.dir.path().join("ran");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (registry, _state) = cluster_daemon(&state_dir);
    let id = opened(
        &registry,
        kept_launch(&way, &"69".repeat(32), "deck-1-p-restart-069", &deleted),
        "r069",
        &format!("echo x >> {}; exec cat", ran.display()),
    );
    let settled = Arc::new(std::sync::atomic::AtomicBool::new(false));
    registry.once_a_rollback_is_decided({
        let (registry, ran, settled) = (Arc::clone(&registry), ran.clone(), Arc::clone(&settled));
        let (socket, way) = (served.socket.clone(), way.clone());
        move || {
            std::os::unix::fs::symlink(&socket, &way).unwrap();
            wait_for("the agent starts, or its start is refused", || {
                ran.exists() || !registry.failed_start_records().is_empty()
            });
            settled.store(true, Ordering::SeqCst);
        }
    });
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(crate::spawn::close_started_agents(
        &registry,
        None,
        None,
        &[crate::spawn::SpawnedAgent {
            id: id.clone(),
            pane_id: "r069".into(),
            role_name: None,
        }],
    ));
    assert!(settled.load(Ordering::SeqCst), "the host greeted the deck");
    wait_for(
        "the rollback deletes the sandbox, or keeps the agent",
        || {
            deleted.load(Ordering::SeqCst) == 1
                || registry
                    .agent_records()
                    .iter()
                    .any(|record| record.id == id)
        },
    );
    assert!(
        !(ran.exists() && deleted.load(Ordering::SeqCst) > 0),
        "a rollback deleted the sandbox of an agent that had started"
    );
    // The rollback decided first, so the agent did not start and is gone.
    assert!(!ran.exists(), "the agent the rollback closes was started");
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    registry.shutdown_all();
}

/// A launch whose sandbox `name` Substrate refuses to make, for `why`.
fn refused_launch(
    why: &'static str,
    key: &str,
    name: &str,
    deleted: &Arc<std::sync::atomic::AtomicUsize>,
) -> RemoteLaunch {
    let deleted = Arc::clone(deleted);
    RemoteLaunch::new(
        Arc::new(Refused(why)),
        false,
        None,
        Box::new(move || {
            deleted.fetch_add(1, Ordering::SeqCst);
        }),
    )
    .with_session_key(key.to_string())
    .with_saved_host(crate::substrate::cluster_state::SavedHost::Actor { name: name.into() })
}

/// The failed start `registry` lists as `id`, for `why`.
fn is_listed_as_failed(registry: &crate::agent_pty::AgentPtyRegistry, id: &str, why: &str) {
    wait_for("the failed start is listed", || {
        !registry.failed_start_records().is_empty()
    });
    let listed = registry.failed_start_records();
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].id, id);
    let placement = listed[0].placement.clone().expect("its placement");
    assert_eq!(placement.link, crate::agent_pty::LinkView::StartFailed);
    assert_eq!(
        placement.start_failed_line().as_deref(),
        Some(format!("Did not start: {why}").as_str())
    );
    assert_eq!(placement.kept, None);
    assert!(registry.agent_records().is_empty(), "no live agent");
}

/// Scenario: Substrate refuses an agent's sandbox, and the deck's daemon is replaced twice. Each new daemon lists the agent under its id with the same `Did not start:` line, asks nothing of Substrate again and names no problem in its settings. The person closes it, and the next daemon lists nothing.
#[spec("substrate/start/017")]
#[test]
fn start_017_a_failed_start_stays_listed_until_it_is_closed() {
    const NO_ROOM: &str = "no worker has room for the actor";
    let dir = crate::test_temp::tempdir().unwrap();
    let state_dir = dir.path().join("deck-state");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (first, state) = cluster_daemon(&state_dir);
    let id = opened(
        &first,
        refused_launch(NO_ROOM, &"17".repeat(32), "deck-1-p-start-017", &deleted),
        "s017",
        "exec cat",
    );
    is_listed_as_failed(&first, &id, NO_ROOM);
    wait_for("the sandbox is deleted", || {
        deleted.load(Ordering::SeqCst) == 1
    });
    first.shutdown_all();
    drop(first);
    drop(state);

    for _ in 0..2 {
        let (next, state) = cluster_daemon(&state_dir);
        assert!(next.adopt_saved_agents().is_empty(), "it has no status");
        is_listed_as_failed(&next, &id, NO_ROOM);
        assert!(shown_in(&next, &id).contains(NO_ROOM), "its pane says why");
        assert!(state.not_deleted().is_empty(), "{:?}", state.not_deleted());
        next.shutdown_all();
        drop(next);
        drop(state);
    }

    let (last, state) = cluster_daemon(&state_dir);
    last.adopt_saved_agents();
    is_listed_as_failed(&last, &id, NO_ROOM);
    last.close_agent(&id).expect("closed");
    assert!(last.failed_start_records().is_empty());
    assert!(state.agents().is_empty(), "a close forgets it at once");
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    last.shutdown_all();
    drop(last);
    drop(state);
    let (after, _state) = cluster_daemon(&state_dir);
    after.adopt_saved_agents();
    assert!(after.failed_start_records().is_empty());
}

/// Scenario: A deck stops between each pair of writes it makes for an agent that did not start: before its reason was saved, before its sandbox was being deleted, before the deletion was confirmed, and after it; and for one whose repository could not be cloned. The next daemon deletes a sandbox that may be left, once, and lists the agent with its reason; the daemon after that finds nothing more to delete. A deletion that fails is named in the settings and tried again by the next daemon, with the agent listed meanwhile.
#[spec("substrate/start/018")]
#[test]
fn start_018_a_failed_start_survives_a_stop_between_any_two_writes() {
    use crate::substrate::cluster_state::{FailedStart, SavedAgent};
    const NO_ROOM: &str = "no worker has room for the actor";
    let failed = |host_gone| {
        Some(FailedStart {
            why: NO_ROOM.into(),
            no_room: false,
            host_gone,
        })
    };
    type Change = Box<dyn Fn(&mut SavedAgent)>;
    let cuts: Vec<(&str, Change, &str, usize)> = vec![
        (
            "no reason saved",
            Box::new(|_| {}),
            crate::agent_pty::RESTARTED_BEFORE_IT_STARTED,
            1,
        ),
        (
            "the reason saved",
            Box::new(move |a| a.failed = failed(false)),
            NO_ROOM,
            1,
        ),
        (
            "being deleted",
            Box::new(move |a| {
                a.failed = failed(false);
                a.closing = true;
            }),
            NO_ROOM,
            1,
        ),
        (
            "deleted",
            Box::new(move |a| {
                a.failed = failed(true);
                a.closing = true;
            }),
            NO_ROOM,
            0,
        ),
        (
            "a clone that failed",
            Box::new(move |a| {
                a.failed = failed(false);
                a.started = true;
            }),
            NO_ROOM,
            1,
        ),
    ];
    for (n, (what, change, why, deletions)) in cuts.into_iter().enumerate() {
        let dir = crate::test_temp::tempdir().unwrap();
        let state_dir = dir.path().join("deck-state");
        let key = format!("{n:02}").repeat(32);
        let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let launch = || refused_launch(NO_ROOM, &key, "deck-1-p-start-018", &deleted);
        let (first, state) = cluster_daemon(&state_dir);
        let id = opened(&first, launch(), "s018", "exec cat");
        is_listed_as_failed(&first, &id, NO_ROOM);
        wait_for("the first daemon settled it", || {
            deleted.load(Ordering::SeqCst) == 1
                && state
                    .agents()
                    .iter()
                    .all(|a| a.failed.as_ref().is_some_and(|failed| failed.host_gone))
        });
        let mut saved = state.agents().pop().expect("kept by the map");
        first.shutdown_all();
        saved.failed = None;
        saved.closing = false;
        saved.started = false;
        change(&mut saved);
        state.save(saved).unwrap();
        drop(first);
        drop(state);
        deleted.store(0, Ordering::SeqCst);

        // A deletion that fails first, where there is one to make.
        if deletions > 0 {
            let (next, state) = cluster_daemon(&state_dir);
            next.adopt_next_on(
                RemoteLaunch::new_checked(
                    Arc::new(Refused("never dialled")),
                    false,
                    None,
                    Box::new(|| Err("Substrate refused: fabricated outage".into())),
                )
                .with_session_key(key.clone()),
            );
            next.adopt_saved_agents();
            is_listed_as_failed(&next, &id, why);
            wait_for(&format!("{what}: the failed deletion is a problem"), || {
                state
                    .not_deleted()
                    .iter()
                    .any(|problem| problem.contains("fabricated outage"))
            });
            next.shutdown_all();
            drop(next);
            drop(state);
        }
        for _ in 0..2 {
            let (next, state) = cluster_daemon(&state_dir);
            next.adopt_next_on(launch());
            next.adopt_saved_agents();
            is_listed_as_failed(&next, &id, why);
            wait_for(&format!("{what}: its sandbox is deleted once"), || {
                deleted.load(Ordering::SeqCst) == deletions
                    && state
                        .agents()
                        .iter()
                        .all(|a| a.failed.as_ref().is_some_and(|failed| failed.host_gone))
            });
            assert!(state.not_deleted().is_empty(), "{what}");
            next.shutdown_all();
            drop(next);
            drop(state);
        }
        assert_eq!(deleted.load(Ordering::SeqCst), deletions, "{what}");
    }
}

/// Scenario: A person closes an agent whose repository could not be cloned, and the deck stops before its sandbox is deleted. The next daemon deletes the sandbox and lists nothing: a close that was recorded is not undone by the reason the agent had failed for.
#[spec("substrate/start/019")]
#[test]
fn start_019_a_recorded_close_of_a_failed_start_is_finished_after_a_restart() {
    use crate::agent_link::frame::Checkout;
    let served = serve_host();
    let state_dir = served.dir.path().join("deck-state");
    let killed = served.dir.path().join("killed");
    let key = "19".repeat(32);
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (first, state) = cluster_daemon(&state_dir);
    let (from, to) = (state_dir.clone(), killed.clone());
    // What the map holds on disk as the sandbox's deletion begins.
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(move || {
            std::fs::create_dir_all(&to).unwrap();
            for file in ["actor-map.json", "cluster-state-format"] {
                std::fs::copy(from.join(file), to.join(file)).unwrap();
            }
        }),
    )
    .with_session_key(key.clone())
    .with_saved_host(crate::substrate::cluster_state::SavedHost::Actor {
        name: "deck-1-p-start-019".into(),
    })
    // Not one plain folder name, so the host refuses the checkout.
    .with_checkout(Checkout {
        name: "../widgets".into(),
        url: "https://example.test/team/widgets.git".into(),
        branch: None,
        subdir: None,
        commit: None,
        new_branches: None,
    });
    let id = opened(&first, launch, "s019", "exec cat");
    wait_for("the clone fails", || {
        first.failed_start_records().len() == 1
    });
    let why = state.agents()[0]
        .failed
        .clone()
        .expect("its reason is kept with its sandbox")
        .why;
    let line = first.failed_start_records()[0]
        .placement
        .as_ref()
        .and_then(|p| p.start_failed_line())
        .unwrap();
    assert_eq!(line, format!("Did not start: {why}"));
    assert!(!killed.exists(), "the sandbox stays until the close");
    first.close_agent(&id).expect("closed");
    wait_for("the close deletes the sandbox", || {
        state.agents().is_empty()
    });
    first.shutdown_all();

    let (next, state) = cluster_daemon(&killed);
    next.adopt_next_on(kept_launch(
        &served.socket,
        &key,
        "deck-1-p-start-019",
        &deleted,
    ));
    next.adopt_saved_agents();
    assert_eq!(deleted.load(Ordering::SeqCst), 1);
    assert!(next.failed_start_records().is_empty());
    assert!(state.agents().is_empty());
}

/// Scenario: A role of a team in a cluster deck does not start because Substrate refuses its sandbox, and the deck's daemon is replaced. The new daemon lists the role as ended in its team's place, with the same reason.
#[spec("substrate/start/020")]
#[test]
fn start_020_a_roles_failed_start_is_listed_after_a_restart() {
    use crate::agent_pty::{SpawnOptions, TabMembership};
    const NO_ROOM: &str = "no worker has room for the actor";
    let dir = crate::test_temp::tempdir().unwrap();
    let state_dir = dir.path().join("deck-state");
    let deleted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (first, state) = cluster_daemon(&state_dir);
    first.run_next_agent_on(refused_launch(
        NO_ROOM,
        &"20".repeat(32),
        "deck-1-p-start-020",
        &deleted,
    ));
    first
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "s020".into())],
            tab_membership: Some(TabMembership::Orchestration {
                name: "feature".into(),
                role_index: 1,
                role_name: "coder".into(),
                is_start_role: false,
                orchestration_cwd: Some("/work".into()),
                orchestration_id: Some("orch-020".into()),
                display_title: None,
            }),
            ..SpawnOptions::default()
        })
        .expect("the pane opens");
    let ended = |registry: &crate::agent_pty::AgentPtyRegistry| {
        wait_for("the role is listed as ended", || {
            !registry.ended_roles().is_empty()
        });
        let role = registry.ended_roles().remove(0);
        let line = role.placement.and_then(|p| p.start_failed_line());
        (role.pane_id, role.role_name, role.orchestration_id, line)
    };
    let before = ended(&first);
    assert_eq!(
        before.3.as_deref(),
        Some("Did not start: no worker has room for the actor")
    );
    wait_for("the sandbox is deleted", || {
        deleted.load(Ordering::SeqCst) == 1
    });
    first.shutdown_all();
    drop(first);
    drop(state);
    let (next, _state) = cluster_daemon(&state_dir);
    next.adopt_saved_agents();
    assert_eq!(ended(&next), before);
}

/// A launch of `size` on a host that greets the deck and runs, or whose links
/// are cut and refused once `refuse` is set on its transport.
fn watched_launch(socket: std::path::PathBuf) -> (RemoteLaunch, Arc<CountingDials>) {
    let transport = Arc::new(CountingDials {
        inner: DirectTransport::Unix(socket),
        dials: std::sync::atomic::AtomicUsize::new(0),
        refuse: AtomicBool::new(false),
        elsewhere: std::sync::Mutex::new(None),
        ended: std::sync::Mutex::new(None),
        asked: std::sync::atomic::AtomicUsize::new(0),
    });
    let mut size = crate::substrate::sizes::AgentSize::default();
    let named = crate::substrate::settings::SizeSettings {
        cpu: Some("2".into()),
        memory: Some("8Gi".into()),
        image: None,
    };
    size.over(&named, crate::substrate::sizes::GivenBy::Person);
    let launch = RemoteLaunch::new(
        Arc::clone(&transport) as Arc<dyn crate::agent_link::transport::LinkTransport>,
        false,
        None,
        Box::new(|| {}),
    )
    .with_session_key("ab".repeat(32))
    .with_size(size.clone());
    launch.on_lost(Box::new(move |end| end.sentence(&size, false)));
    (launch, transport)
}

/// Scenario: A new agent's sandbox cannot be reached yet, and the deck tries again without asking Substrate how it ended. Another agent's connection drops while Substrate says nothing of its sandbox, and the deck goes on reconnecting. Then Substrate says that the sandbox was stopped at its memory limit, failed with words of its own, or was deleted. The deck stops reconnecting: the card and the pane's last line say which, with the size it had, that what was not pushed is lost, and nothing of a sandbox that was kept. Substrate's words are framed as outside text.
#[spec("substrate/memory/002")]
#[test]
fn memory_002_a_lost_agent_says_how_its_sandbox_ended() {
    use crate::agent_link::frame::{Frame, HostState};
    let served = serve_host();
    let (new, transport) = watched_launch(served.socket.clone());
    transport.refuse.store(true, Ordering::SeqCst);
    *transport.ended.lock().unwrap() = Some(HostEnd::Deleted);
    let pty = new.start(start_command("exec cat")).unwrap();
    wait_for("the first attach is tried again", || {
        transport.dials.load(Ordering::SeqCst) >= 3
    });
    assert_eq!(transport.asked.load(Ordering::SeqCst), 0);
    assert_eq!(new.link_state(), super::LinkState::Starting);
    drop((pty, new));

    let framed = crate::untrusted_text::mark_substrate_text("gVisor sandbox exited");
    let lost = "What it had not pushed is lost.";
    for (end, badge, line) in [
        (
            HostEnd::OutOfMemory,
            "Substrate · out of memory",
            format!("Stopped: it used more than its 8Gi of memory. {lost}"),
        ),
        (
            HostEnd::Crashed(framed.clone()),
            "Substrate · link lost",
            format!("Ended: its sandbox failed. Substrate says: gVisor sandbox exited. {lost}"),
        ),
        (
            HostEnd::Deleted,
            "Substrate · link lost",
            format!("Ended: its sandbox was deleted. {lost}"),
        ),
    ] {
        let cut = Arc::new(AtomicBool::new(false));
        let cutting = Arc::clone(&cut);
        let (_dir, socket) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) => vec![scripted_hello_of(1, HostState::Running, Some(true))],
            // A frame no host sends ends the connection.
            _ if cutting.load(Ordering::SeqCst) => vec![scripted_hello(Some(true))],
            _ => Vec::new(),
        });
        let (launch, transport) = watched_launch(socket);
        let kept = Arc::new(AtomicBool::new(false));
        let was_kept = Arc::clone(&kept);
        launch.keep_unless_closed(Box::new(move |_| was_kept.store(true, Ordering::SeqCst)));
        let mut pty = launch
            .adopt(1, "scripted-boot".into(), plain_start("exec cat"))
            .unwrap();
        wait_link(&launch, super::LinkState::Connected);
        transport.refuse.store(true, Ordering::SeqCst);
        cut.store(true, Ordering::SeqCst);
        let _ = pty.writer.write_all(b"x");
        wait_link(&launch, super::LinkState::Reconnecting);
        wait_for("it is asked again", || {
            transport.asked.load(Ordering::SeqCst) >= 2
        });
        assert_eq!(launch.link_state(), super::LinkState::Reconnecting);
        assert!(!launch.view().is_over());
        *transport.ended.lock().unwrap() = Some(end.clone());
        let mut shown = String::new();
        pty.reader.read_to_string(&mut shown).unwrap();
        let view = launch.view();
        assert_eq!(view.badge(), badge);
        assert_eq!(view.kept_line().as_deref(), Some(line.as_str()));
        assert!(view.is_over() && view.kept.is_none());
        assert_eq!(view.out_of_memory, end == HostEnd::OutOfMemory);
        let last = launch.view().lost.unwrap();
        assert!(
            shown.ends_with(&format!("[dot-agent-deck] {line}\r\n")),
            "{shown:?}"
        );
        assert_eq!(
            last.contains(&framed),
            end == HostEnd::Crashed(framed.clone())
        );
        assert!(
            !kept.load(Ordering::SeqCst),
            "the settings name no kept sandbox"
        );
        assert!(
            launch.keeps_host(),
            "a close still deletes what is left of it"
        );
    }
}

/// Scenario: An agent sleeps, and its sandbox fails while it is being woken. The card says how the sandbox ended, and typing in the pane does not ask for another wake.
#[spec("substrate/memory/003")]
#[test]
fn memory_003_a_wake_that_meets_a_sandbox_that_ended_is_not_tried_again() {
    let served = serve_host();
    let sleeper = FakeSleeper::new();
    let (launch, transport) = watched_launch(served.socket.clone());
    let launch =
        launch.with_sleeper(Arc::clone(&sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>);
    launch.keep_unless_closed(Box::new(|_| {}));
    let mut pty = launch.start(start_command("echo READY; exec cat")).unwrap();
    let mut seen = String::new();
    read_until(&mut pty.reader, &mut seen, "READY");
    assert!(launch.try_sleep());
    wait_link(&launch, super::LinkState::Asleep);
    *sleeper.fail_resume.lock().unwrap() = Some("the actor crashed".into());
    *transport.ended.lock().unwrap() = Some(HostEnd::OutOfMemory);
    launch.wake(super::WakeTrigger::Person);
    let mut shown = String::new();
    pty.reader.read_to_string(&mut shown).unwrap();
    assert!(launch.view().out_of_memory, "{shown:?}");
    assert!(!shown.contains("could not be woken"), "{shown:?}");
    launch.wake(super::WakeTrigger::Person);
    assert_eq!(sleeper.count("resume"), 1);
}

/// The answer of a scripted host whose agent is process 10, with `usage`.
fn scripted_procs(
    req: u32,
    usage: Option<crate::agent_link::frame::HostUse>,
) -> crate::agent_link::frame::Frame {
    use crate::agent_link::frame::{Frame, ProcInfo, ProcsReply};
    let agent = ProcInfo {
        pid: 10,
        ppid: 1,
        pgid: 10,
        sid: 10,
        state: "S".into(),
        comm: "agent".into(),
        start_ticks: 100,
        cpu_ticks: 3,
    };
    Frame::ProcsReply(ProcsReply {
        req,
        procs: vec![agent],
        agent_pgid: Some(10),
        host_pid: Some(1),
        deck_pids: None,
        usage,
    })
}

/// Scenario: An agent was given 2 processors and 8Gi, and its sandbox answers what it uses. The line is about the 8Gi it was given. A sandbox that says it uses nothing, or clearly more than the 8Gi, shows no line, one whose processors read as over the 2 shows 2, and a client is told each time the line goes or comes back.
#[spec("substrate/memory/016")]
#[test]
fn memory_016_a_use_is_shown_against_the_size_the_agent_was_given() {
    use crate::agent_link::frame::{Frame, HostState, HostUse};
    let says = Arc::new(std::sync::Mutex::new(None::<HostUse>));
    let said = Arc::clone(&says);
    let (_dir, socket) = serve_scripted_host(move |frame| match frame {
        Frame::Attach(_) => vec![scripted_hello_of(1, HostState::Running, Some(true))],
        Frame::Procs { req } => vec![scripted_procs(*req, *said.lock().unwrap())],
        _ => Vec::new(),
    });
    let (launch, _transport) = watched_launch(socket);
    let _pty = launch
        .adopt(1, "scripted-boot".into(), plain_start("exec cat"))
        .unwrap();
    wait_link(&launch, super::LinkState::Connected);
    let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hears = Arc::clone(&told);
    launch.watch_link(Box::new(move |_| {
        hears.fetch_add(1, Ordering::SeqCst);
    }));
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let read = |memory: u64, cpu_ticks: u64| {
        *says.lock().unwrap() = Some(HostUse { memory, cpu_ticks });
        let before = told.load(Ordering::SeqCst);
        runtime.block_on(launch.procs());
        let line = launch.view().usage.map(|used| used.line());
        (line, told.load(Ordering::SeqCst) > before)
    };
    let gib = 1u64 << 30;
    let shown = |line: &str| (Some(line.to_string()), true);
    assert_eq!(read(2 * gib, 100), shown("Using 2Gi of 8Gi"));
    assert_eq!(read(0, 100), (None, true), "nothing used");
    let close = "Using 7.5Gi of 8Gi: close to its limit";
    assert_eq!(read(15 * gib / 2, 100), shown(close));
    assert_eq!(read(10 * gib, 100), (None, true), "more than it has");
    assert_eq!(read(2 * gib, 100), shown("Using 2Gi of 8Gi"));
    std::thread::sleep(Duration::from_millis(1100));
    let busy = read(2 * gib, 1_000_000);
    // A share is taken over a moment, so a busy sandbox reads as over it.
    assert_eq!(busy, shown("Using 2 CPU, 2Gi of 8Gi"));
}

/// Scenario: Two idle agents may sleep, and the sandbox of one of them answers no question. The other is put to sleep in the same look, before the deck gives up on the silent one.
#[spec("substrate/memory/017")]
#[test]
fn memory_017_a_silent_sandbox_does_not_hold_up_the_sleep_of_another() {
    use crate::agent_link::frame::{Frame, HostState};
    use crate::substrate::sleep_monitor::{E2E_SLEEP_AFTER_ENV, Monitor};
    // SAFETY: nextest gives each test its own process, and no other thread
    // runs yet.
    unsafe { std::env::set_var(E2E_SLEEP_AFTER_ENV, "0") };
    let registry = Arc::new(crate::agent_pty::AgentPtyRegistry::new());
    let state = Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
    let mut dirs = Vec::new();
    let mut agents = Vec::new();
    for pane in ["silent", "healthy"] {
        let (dir, socket) = serve_scripted_host(move |frame| match frame {
            Frame::Attach(_) => vec![scripted_hello_of(1, HostState::Running, Some(true))],
            Frame::Procs { req } if pane == "healthy" => vec![scripted_procs(*req, None)],
            _ => Vec::new(),
        });
        dirs.push(dir);
        let sleeper = FakeSleeper::new();
        let (launch, _transport) = watched_launch(socket);
        registry.run_next_agent_on(
            launch.with_sleeper(
                Arc::clone(&sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>
            ),
        );
        let id = registry
            .spawn_agent(crate::agent_pty::SpawnOptions {
                command: Some("exec cat"),
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.into())],
                ..Default::default()
            })
            .expect("the pane opens");
        let launch = registry.remote_launch_of(&id).unwrap();
        wait_link(&launch, super::LinkState::Connected);
        let mut state = state.blocking_write();
        state.register_pane(pane.into());
        state.apply_event(
            serde_json::from_value(serde_json::json!({
                "session_id": pane, "agent_type": "pi", "event_type": "idle",
                "timestamp": chrono::Utc::now(), "pane_id": pane, "agent_id": id,
            }))
            .unwrap(),
        );
        assert!(crate::substrate::sleep::status_may_sleep(
            state.pane_status_of(pane).as_ref()
        ));
        agents.push((launch, sleeper));
    }
    let healthy = &agents[1].1;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let began = Instant::now();
    let look = runtime.spawn({
        let (registry, state) = (Arc::clone(&registry), Arc::clone(&state));
        async move { Monitor::default().tick(&registry, &state).await }
    });
    wait_for("the healthy agent sleeps", || {
        healthy.count("suspend-start") == 1 || look.is_finished()
    });
    let slept = began.elapsed();
    let decided = runtime.block_on(look).unwrap();
    assert_eq!(healthy.count("suspend-start"), 1, "{decided:?}");
    assert!(slept < super::procs::PROCS_LIMIT, "{slept:?}: {decided:?}");
    assert_eq!(agents[0].1.count("suspend-start"), 0);
    registry.shutdown_all();
}
