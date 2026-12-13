//! The daemon's remote PTY against an agent host served in-process: the
//! pieces the registry uses, driven as the registry drives them.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use spec::spec;

use super::{RemoteLaunch, RemoteStart};
use crate::agent_host::{HostOptions, LISTEN_ADDR_FILE, Listen};
use crate::agent_link::transport::DirectTransport;

struct Served {
    dir: tempfile::TempDir,
    socket: std::path::PathBuf,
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

fn read_until(reader: &mut dyn Read, seen: &mut String, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut buf = [0u8; 4096];
    while !seen.contains(needle) {
        assert!(Instant::now() < deadline, "no {needle:?} in {seen:?}");
        let n = reader.read(&mut buf).expect("reads");
        assert!(n > 0, "EOF before {needle:?}: {seen:?}");
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
}

/// Scenario: Start a Claude pane on an in-process agent host, resize it and type a command, then send its Thinking hook alongside a hook claiming to be Codex. Output and the genuine status arrive, no relayed status claims another agent type, and stopping the pane ends its output and cleans up the launch.
#[test]
fn a_remote_pty_runs_an_agent_on_its_host() {
    let served = serve_host();
    // The daemon's hook socket, as the relay sees it.
    let daemon_hooks = served.dir.path().join("daemon-hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&daemon_hooks).unwrap();
    let relayed = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = Vec::new();
        stream.read_to_end(&mut line).unwrap();
        stream.write_all(b"answered\n").unwrap();
        line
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
        mut reader,
        process_group,
        ..
    } = pty;
    assert_eq!(child.process_id(), None, "no local pid");
    assert!(child.try_wait().unwrap().is_none());

    let mut seen = String::new();
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "pane=remote-1");
    read_until(&mut *reader, &mut seen, "40 120");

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
    let mut answer = String::new();
    hook.read_to_string(&mut answer).unwrap();
    let got: Vec<serde_json::Value> = relayed
        .join()
        .unwrap()
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).expect("a status JSON line"))
        .collect();
    assert!(got.contains(&serde_json::from_str(&status).unwrap()));
    assert_eq!(answer, "answered\n");

    // The teardown's group kill goes over the link and the exit comes back.
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    assert!(child.try_wait().unwrap().is_some(), "exited");
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).expect("drains to EOF");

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
            let _ = stream.read_to_string(&mut got);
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
    read_until(&mut *reader, &mut seen, "ready");

    let host_hook = relay;
    let send = |line: String| {
        let mut hook = crate::agent_host::test_support::connect_blocking(&host_hook);
        hook.write_all(line.as_bytes()).unwrap();
        hook.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        hook.read_to_string(&mut answer).unwrap();
        answer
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
    read_until(&mut *reader, &mut seen, "ready");

    let host_hook = relay;
    let send = move |line: String| {
        let mut hook = crate::agent_host::test_support::connect_blocking(&host_hook);
        hook.write_all(line.as_bytes()).unwrap();
        hook.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answer = String::new();
        let _ = hook.read_to_string(&mut answer);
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
    let answer = send("{\"message_type\":\"dispatch\",\"pane_id\":\"remote-3\"}\n".into());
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
    read_until(&mut *reader, &mut seen, "ready");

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
    read_until(&mut *reader, &mut seen, "ready");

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
    read_until(&mut *reader, &mut seen, "first-generation");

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
    read_until(&mut *reader, &mut seen, "second-generation");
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

/// Scenario: Relay status hooks naming the link's pane, another pane, or no pane, with a temporary transcript path attached to an otherwise valid hook. Only the owner's statuses arrive with its identity, and no actor-supplied rollout path or turn identifier reaches the daemon's hook socket.
#[test]
fn relayed_status_is_bound_to_the_links_own_pane() {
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
            let _ = stream.read_to_string(&mut got);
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
    read_until(&mut *reader, &mut seen, "ready");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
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
    read_until(&mut *successor_pty.reader, &mut String::new(), "SUCCESSOR");
    let mut current = crate::agent_host::test_support::connect_blocking(&successor_relay);
    writeln!(current, "{}", status_line("remote-4")).unwrap();
    current.shutdown(std::net::Shutdown::Write).unwrap();
    current.read_to_end(&mut Vec::new()).unwrap();
    assert_eq!(
        received.lock().unwrap().len(),
        1,
        "the successor's positive control must reach the daemon"
    );
    received.lock().unwrap().clear();

    // The retired generation's host, reached from outside any generation it
    // runs: what a process the retired generation left behind would do.
    let host_hook = served.dir.path().join("run").join("h.sock");
    let mut hook = std::os::unix::net::UnixStream::connect(&host_hook).unwrap();
    let command = |token| {
        serde_json::json!({"message_type":"delegate",
        "pane_id":"remote-4", "token":token, "to":["worker"],
        "task":"RETIRED-LINK-MUST-NOT-DELEGATE", "timestamp":chrono::Utc::now()})
    };
    // The host may close it unread (audit M1), so the writes and the read
    // may fail; what counts is that nothing reaches the daemon.
    let _ = hook.write_all(
        format!(
            "{}\n{}\n{}\n",
            status_line("remote-4"),
            command("retired-token"),
            command("t")
        )
        .as_bytes(),
    );
    let _ = hook.shutdown(std::net::Shutdown::Write);
    let mut answer = String::new();
    let _ = hook.read_to_string(&mut answer);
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
/// the actor) runs.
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
    assert_eq!(launch.link_state(), super::LinkState::Failed);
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "READY");
    let typed = paste.clone();
    let typing = std::thread::spawn(move || writer.write_all(&typed).map(|()| writer));
    read_until(&mut *reader, &mut seen, "WROTE");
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
    read_until(&mut *reader, &mut seen, "READY");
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
    assert_eq!(launch.link_state(), super::LinkState::Failed);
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
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut request = String::new();
                stream.read_to_string(&mut request).unwrap();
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
        read_until(&mut *pty.reader, &mut String::new(), "READY");
        let mut command = crate::agent_host::test_support::connect_blocking(&relay);
        command
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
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
        let mut reply = String::new();
        command.read_to_string(&mut reply).unwrap();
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
        read_until(&mut *reader, &mut seen, "READY");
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

/// A transport whose `before_dial` leaves a cleanup in the background that
/// takes `stall` (an identity request's delete against a slow API server),
/// then dials a real host.
#[derive(Debug)]
struct StalledRequestDelete {
    inner: DirectTransport,
    stall: Duration,
}

impl crate::agent_link::transport::LinkTransport for StalledRequestDelete {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        let stall = self.stall;
        Box::pin(async move {
            crate::agent_link::spawn_cleanup(&tokio::runtime::Handle::current(), async move {
                tokio::time::sleep(stall).await;
            });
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
        "stalled request delete".into()
    }
}

/// A session that ends while a cleanup it left in the background is stuck
/// (deleting an identity request) still runs the launch's cleanup (for
/// Substrate, deleting the actor) at once, well within a daemon stop's few
/// seconds, rather than after that cleanup settles; the shutdown wait then
/// sees both finish.
#[test]
fn a_stalled_request_delete_does_not_hold_up_the_actor_delete() {
    let served = serve_host();
    let cleaned_at = Arc::new(std::sync::Mutex::new(None::<Instant>));
    let flag = Arc::clone(&cleaned_at);
    let stall = Duration::from_secs(6);
    let launch = RemoteLaunch::new(
        Arc::new(StalledRequestDelete {
            inner: DirectTransport::Unix(served.socket.clone()),
            stall,
        }),
        false,
        None,
        Box::new(move || *flag.lock().unwrap() = Some(Instant::now())),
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
    read_until(&mut *reader, &mut seen, "ready");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    let ended = Instant::now();
    drop((child, master, writer, reader, launch));
    // A daemon stop gives the cleanups less than five seconds.
    let stop_budget = Duration::from_secs(4);
    while cleaned_at.lock().unwrap().is_none() {
        assert!(
            ended.elapsed() < stop_budget,
            "the actor's delete waited for the stalled request delete"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let deadline = Instant::now() + stall + Duration::from_secs(10);
    assert_eq!(super::wait_for_cleanups(deadline), 0);
}

/// A session's thread waits long enough for the slowest background cleanup
/// it can be left with, an identity request whose create was never
/// confirmed, before dropping the runtime that cleanup runs on.
#[test]
fn the_settle_limit_covers_an_unconfirmed_requests_reconciliation() {
    use crate::substrate::cluster::{DELETE_TIMEOUT, RECONCILE_LIMIT};
    assert!(super::CLEANUP_SETTLE_LIMIT >= RECONCILE_LIMIT + DELETE_TIMEOUT);
}

/// A host speaking only link version 1: it greets, acknowledges every
/// sequenced frame at once, counts the keystroke bytes it receives, and
/// never sends `INPUT_DONE`.
fn serve_version_one_host() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    serve_old_host(1)
}

/// [`serve_version_one_host`], greeting with link version `link` (and no
/// older), and counting the starts it is sent.
fn serve_old_host(
    link: u32,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use crate::agent_link::frame::{Frame, Hello, HostState, Sequenced};
    use crate::agent_link::session;
    let dir = crate::test_temp::tempdir().expect("a scratch dir");
    let socket = dir.path().join("v1.sock");
    let received = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (bound_tx, bound_rx) = std::sync::mpsc::channel();
    let (path, counted) = (socket.clone(), Arc::clone(&received));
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
                let counted = Arc::clone(&counted);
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
                        link,
                        min_link: 1,
                        host_version: "old".into(),
                        boot_id: "v1-boot".into(),
                        state: HostState::Empty,
                        generation: 0,
                        out_head: 0,
                        out_tail: 0,
                        in_applied: 0,
                        features: Vec::new(),
                    });
                    if session::send(&mut ws, &hello).await.is_err() {
                        return;
                    }
                    while let Ok(frame) = session::recv(&mut ws).await {
                        if let Frame::Seq(seq, body) = frame {
                            if matches!(&body, Sequenced::Start(_)) {
                                started.fetch_add(1, Ordering::SeqCst);
                            }
                            if let Sequenced::In(bytes) = &body {
                                counted.fetch_add(bytes.len(), Ordering::SeqCst);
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
    (dir, socket, received, starts)
}

/// Scenario: Attach a terminal-only pane to a version-1 host and write more than the modern input window. The legacy host receives all keystrokes without waiting for an INPUT_DONE message it cannot send.
#[test]
fn a_version_one_host_gets_keystrokes_past_the_window() {
    let (_dir, socket, received, _starts) = serve_version_one_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket)),
        false,
        None,
        Box::new(|| {}),
    );
    let pty = launch.start(start_command("exec cat")).expect("starts");
    let crate::agent_pty::AgentPty {
        child, mut writer, ..
    } = pty;
    let total = (super::IN_WINDOW as usize) * 4;
    let chunk = vec![b'k'; super::IN_CHUNK];
    let started = Instant::now();
    let mut sent = 0;
    while sent < total {
        // A version-1 host's full log refuses a write rather than waiting
        // (its acks free it): try again.
        match writer.write(&chunk) {
            Ok(n) => sent += n,
            Err(e) => {
                assert!(e.to_string().contains("reconnecting"), "{e}");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{sent} of {total} written: the writer waited for a window"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while received.load(Ordering::SeqCst) < total {
        assert!(
            Instant::now() < deadline,
            "{} arrived",
            received.load(Ordering::SeqCst)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    drop((child, writer));
}

/// Scenario: Start an orchestration role against a host which advertises only the terminal-era link version. The role must fail with an instruction to rebuild the agent image before the old host receives a start command.
#[test]
fn an_old_host_refuses_a_command_capable_role_before_starting_it() {
    let (_dir, socket, _received, starts) = serve_version_one_host();
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket)),
        false,
        None,
        Box::new(|| {}),
    );
    let result = launch.start(RemoteStart {
        agent_type: Some("claude_code".into()),
        command: Some("must-not-start".into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "old-role".into())],
        rows: 24,
        cols: 80,
        role: Some(
            serde_json::json!({"kind":"orchestration", "name":"old-team",
            "role_name":"orchestrator", "role_index":0, "is_start_role":true}),
        ),
        receipt_spool: None,
    });
    let explanation = match result {
        Err(error) => error.to_string(),
        Ok(mut pty) => {
            let deadline = Instant::now() + Duration::from_secs(3);
            while pty.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                pty.child.try_wait().unwrap().is_some(),
                "an old image must refuse the role before start, not keep it running; link={:?}, starts={}",
                launch.link_state(),
                starts.load(Ordering::SeqCst)
            );
            assert!(
                !pty.child.try_wait().unwrap().unwrap().success(),
                "a refused old-image role must exit nonzero"
            );
            let mut output = String::new();
            pty.reader.read_to_string(&mut output).unwrap();
            output
        }
    };
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "version refusal must precede START"
    );
    let explanation = explanation.to_lowercase();
    assert!(
        explanation.contains("rebuild") && explanation.contains("image"),
        "old images need an actionable rebuild refusal: {explanation}"
    );
}

/// A role's start spec, as an orchestration role's pane sends it.
fn role_start(pane: &str) -> RemoteStart {
    RemoteStart {
        agent_type: Some("claude_code".into()),
        command: Some("must-not-start".into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), pane.into())],
        rows: 24,
        cols: 80,
        role: Some(
            serde_json::json!({"kind":"orchestration", "name":"old-team",
            "role_name":"worker", "role_index":1, "is_start_role":false}),
        ),
        receipt_spool: None,
    }
}

/// `substrate/host/005`: a role needs link version 4 (the deck's commands,
/// its mail and the doorbell's mode), so a version-3 host is refused before
/// it is sent the role's start (audit L1).
///
/// Scenario: Start an orchestration role against a host whose link speaks version 3, which carries the deck's commands but not its mail or terminal mode. The role fails with an instruction to rebuild the agent image, and the host never receives a start.
#[spec("substrate/host/005")]
#[test]
fn host_005_a_version_three_host_refuses_a_role_before_starting_it() {
    let (_dir, socket, _received, starts) = serve_old_host(3);
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket)),
        false,
        None,
        Box::new(|| {}),
    );
    let explanation = match launch.start(role_start("v3-role")) {
        Err(error) => error.to_string(),
        Ok(mut pty) => {
            let deadline = Instant::now() + Duration::from_secs(5);
            while pty.child.try_wait().unwrap().is_none() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                pty.child.try_wait().unwrap().is_some(),
                "a version-3 image must refuse the role, not keep it running"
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

/// `substrate/host/006`: a role started on a session whose host already
/// agreed a link too old for a role is refused before its start is sent
/// (review B1: the check no longer depends on the role being known before
/// the host's greeting arrives).
///
/// Scenario: Start a plain agent on a version-3 host, wait until the host has received its start, hold the session and start an orchestration role on it as the next generation. The role is refused with an instruction to rebuild the agent image, and the host receives no second start.
#[spec("substrate/host/006")]
#[test]
fn host_006_a_role_on_an_already_attached_old_host_is_refused_before_start() {
    let (_dir, socket, _received, starts) = serve_old_host(3);
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(socket)),
        false,
        None,
        Box::new(|| {}),
    );
    let first = launch
        .start(start_command("exec cat"))
        .expect("a plain agent starts on a version-3 host");
    let deadline = Instant::now() + Duration::from_secs(10);
    while starts.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "the plain agent's start arrives");
        std::thread::sleep(Duration::from_millis(10));
    }
    let hold = launch.hold().expect("a live session can be held");
    let refused = launch.start(role_start("v3-next-role"));
    let why = match refused {
        Err(error) => error.to_string().to_lowercase(),
        Ok(_) => panic!("a role on a version-3 session must be refused"),
    };
    assert!(why.contains("rebuild") && why.contains("image"), "{why}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "the old host is sent no start for the role"
    );
    drop((hold, first));
}

/// Requests to a task spawned on the session's runtime: a stand-in for a
/// connection the run opened (Substrate's control API channel) that the
/// launch's cleanup reuses.
type Asks = tokio::sync::mpsc::UnboundedSender<tokio::sync::oneshot::Sender<()>>;

/// A transport whose `before_dial` starts, on the session's runtime, a task
/// that answers [`Asks`], then dials a real host.
#[derive(Debug)]
struct ServesOnTheSessionRuntime {
    inner: DirectTransport,
    asks: Arc<std::sync::Mutex<Option<Asks>>>,
}

impl crate::agent_link::transport::LinkTransport for ServesOnTheSessionRuntime {
    fn before_dial(&self) -> crate::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let (tx, mut rx) =
                tokio::sync::mpsc::unbounded_channel::<tokio::sync::oneshot::Sender<()>>();
            tokio::spawn(async move {
                while let Some(reply) = rx.recv().await {
                    let _ = reply.send(());
                }
            });
            *self.asks.lock().unwrap() = Some(tx);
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
        "serves on the session runtime".into()
    }
}

/// The launch's cleanup can still use what the run left on the session's
/// runtime (a connection's tasks): that runtime keeps running until the
/// cleanup is done, so the cleanup's request is answered.
#[test]
fn the_cleanup_can_use_what_the_run_left_on_its_runtime() {
    let served = serve_host();
    let asks = Arc::new(std::sync::Mutex::new(None::<Asks>));
    let answered = Arc::new(std::sync::Mutex::new(None::<bool>));
    let (cleanup_asks, cleanup_answered) = (Arc::clone(&asks), Arc::clone(&answered));
    let launch = RemoteLaunch::new(
        Arc::new(ServesOnTheSessionRuntime {
            inner: DirectTransport::Unix(served.socket.clone()),
            asks: Arc::clone(&asks),
        }),
        false,
        None,
        Box::new(move || {
            // As Substrate's cleanup does: a runtime of its own.
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let ask = cleanup_asks.lock().unwrap().clone();
            let got = runtime.block_on(async move {
                let (reply, answer) = tokio::sync::oneshot::channel();
                ask.expect("the run started its task").send(reply).is_ok()
                    && tokio::time::timeout(Duration::from_secs(3), answer)
                        .await
                        .is_ok_and(|a| a.is_ok())
            });
            *cleanup_answered.lock().unwrap() = Some(got);
        }),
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
    read_until(&mut *reader, &mut seen, "ready");
    crate::platform::proc::force_kill_child_and_wait(&mut child, &process_group);
    drop((child, master, writer, reader, launch));
    let deadline = Instant::now() + Duration::from_secs(20);
    assert_eq!(super::wait_for_cleanups(deadline), 0);
    assert_eq!(
        *answered.lock().unwrap(),
        Some(true),
        "the cleanup's request to the session's runtime was answered"
    );
}

/// PRD #2662 with PRD #1886: a pane placed on an agent host is an agent's
/// pane whatever kind its start asked for, as a local agent's pane is. A
/// person's plain shell started in Substrate would otherwise be a
/// `PersonShell` pane; the registry's spawn forces it to `Agent` before the
/// host starts anything, and leaves a local spawn's kind as asked.
#[test]
fn a_pane_on_an_agent_host_is_spawned_as_an_agent_pane() {
    use crate::agent_pty::{AgentPtyRegistry, Placement, SpawnOptions};
    use crate::control_plane::PaneKind;

    let served = serve_host();
    let registry = Arc::new(AgentPtyRegistry::new());
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Unix(served.socket.clone())),
        false,
        None,
        Box::new(|| {}),
    );
    let remote = registry
        .spawn_agent(SpawnOptions {
            command: Some("exec cat"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "kind-remote".into())],
            placement: Placement::Remote(Arc::new(launch)),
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
            let _ = stream.read_to_string(&mut text);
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
        false,
        None,
        Arc::new(super::NetState::default()),
        None,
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
        .start_generation(identity_spec(1, "p-10", "agent-1", "token-1"), None)
        .expect("generation 1 starts");
    assert_eq!(
        bound_to(hook(Some(1))),
        generation(1),
        "control: the running generation's hook"
    );
    // Generation 2 starts before generation 1's exit arrives.
    let _second = session
        .start_generation(identity_spec(2, "p-10", "agent-2", "token-2"), None)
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
    assert_eq!(
        bound_to(hook(None)),
        generation(2),
        "an older host's untagged hook"
    );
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
        false,
        None,
        Arc::new(super::NetState::default()),
        None,
    )
    .expect("the session opens");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let _first = session
        .start_generation(identity_spec(1, "p-11", "agent-1", "token-1"), None)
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
        .start_generation(identity_spec(2, "p-11", "agent-2", "token-2"), None)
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

/// Review N-R2-2: a role refused on a session whose host already agreed a
/// link too old for one leaves the session's need for the deck's commands
/// as it was, so the plain session's next greeting is not refused for it.
#[test]
fn a_refused_role_does_not_raise_the_sessions_need_for_commands() {
    let session = super::LinkSession::open(
        Arc::new(NeverAnswers),
        None,
        None,
        Box::new(|| {}),
        (24, 80),
        Arc::new(std::sync::Mutex::new(None)),
        None,
        false,
        None,
        Arc::new(super::NetState::default()),
        None,
    )
    .expect("the session opens");
    session.core.link_version.store(3, Ordering::SeqCst);
    let mut spec = identity_spec(1, "p-n2", "agent-1", "token-1");
    spec.role = Some(serde_json::json!({"role_name": "worker"}));
    assert!(session.start_generation(spec, None).is_err(), "refused");
    assert!(
        !session.core.needs_commands.load(Ordering::SeqCst),
        "the refused role raised the session's need"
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

/// Scenario: Start an agent on an in-process host whose launch can sleep through a fake sleeper, ask it to sleep, then wake it by mail, by typing, while its suspend is still running, after a failed suspend, and after a failed resume. The link reads asleep and dials nothing while it sleeps, a wake resumes only after the suspend returned and then reconnects, a failed suspend leaves it awake, a failed resume shows `wake failed` with its reason and a line in the pane, and a person's retry goes at once while mail's waits out the backoff.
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "typed-while-asleep");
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
        &mut *reader,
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "typed-after-wake");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "ready");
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
        false,
        None,
        Arc::new(super::NetState::default()),
        None,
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
        .start_generation(identity_spec(1, "p-r83", "agent-r83", "token-r83"), None)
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "first-generation");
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
    read_until(&mut *reader, &mut seen, "second-generation");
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
    read_until(&mut *reader, &mut seen, "first-generation");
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
    read_until(&mut *reader, &mut seen, "second-generation");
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
    read_until(&mut *reader, &mut seen, "ready");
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
    read_until(&mut *reader, &mut seen, "typed");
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
#[cfg(target_os = "linux")]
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
    read_until(&mut *reader, &mut seen, "ready");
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
            false,
            Some(Arc::clone(&sleeper) as Arc<dyn crate::agent_link::transport::Sleeper>),
            Arc::new(super::NetState::default()),
            None,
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

/// Scenario: Start an agent on a project against a host on the newest link version that does not say it can check a project out (an image from before it could). The start is refused with an instruction to rebuild the image and the host receives no start, so the agent does not run in an empty folder; the same host takes an agent with no project.
#[spec("substrate/work/001")]
#[test]
fn work_001_a_host_that_cannot_check_out_is_refused_before_start() {
    use crate::substrate::work::CheckoutPlan;
    let spec = crate::agent_link::frame::Checkout {
        name: "project".into(),
        url: Some("https://github.com/o/project.git".into()),
        commit: "0123456789abcdef0123456789abcdef01234567".into(),
        branch: Some("main".into()),
        bundle: None,
        subdir: None,
    };
    let (_dir, socket, _received, starts) = serve_old_host(crate::agent_link::frame::LINK_VERSION);
    let launch = |checkout: Option<CheckoutPlan>| {
        let launch = RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(socket.clone())),
            false,
            None,
            Box::new(|| {}),
        );
        match checkout {
            Some(plan) => launch.with_checkout(plan),
            None => launch,
        }
    };
    let with = launch(Some(CheckoutPlan {
        spec,
        bundle: None,
        repo: std::path::PathBuf::from("/nowhere"),
    }));
    let mut pty = with.start(start_command("must-not-start")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while pty.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "it was not refused");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut output = String::new();
    pty.reader.read_to_string(&mut output).unwrap();
    assert!(
        output.contains("too old to work on a project") && output.contains("rebuild"),
        "{output}"
    );
    assert_eq!(starts.load(Ordering::SeqCst), 0, "refused before START");

    let without = launch(None);
    let _pty = without.start(start_command("cat")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while starts.load(Ordering::SeqCst) == 0 {
        assert!(Instant::now() < deadline, "control: a plain agent starts");
        std::thread::sleep(Duration::from_millis(10));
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
        false,
        None,
        Arc::new(super::NetState::default()),
        None,
    )
    .expect("the session opens");
    let mut spec = identity_spec(1, "pane", "agent", "token");
    let _plain = session.start_generation(spec.clone(), None).unwrap();
    assert!(!session.core.work_in_flight());
    spec.generation = 2;
    spec.checkout = Some(crate::agent_link::frame::Checkout {
        name: "project".into(),
        url: Some("https://github.com/o/project.git".into()),
        commit: "0123456789abcdef0123456789abcdef01234567".into(),
        branch: None,
        bundle: None,
        subdir: None,
    });
    let _checkout = session.start_generation(spec, None).unwrap();
    assert!(session.core.work_in_flight());
    assert!(!session.core.link_quiet());
    session
        .core
        .finish(2, portable_pty::ExitStatus::with_exit_code(1), None);
    assert!(!session.core.work_in_flight());
    session.end();
}

/// A session for an agent with a project, over a link that carries nothing
/// by itself: the test is the host. What the deck sends is in the link's
/// queues, and what the test puts in `host` is taken as the host's frames.
struct ProjectLink {
    session: Arc<super::LinkSession>,
    host: tokio::sync::mpsc::Sender<crate::agent_link::session::Inbound>,
    runtime: tokio::runtime::Runtime,
    root: std::path::PathBuf,
    _scratch: tempfile::TempDir,
}

/// Longer than any of these takes, and shorter than each limit of the deck's
/// that a frame taken wrongly would run into.
const SOON: Duration = Duration::from_secs(15);

impl ProjectLink {
    /// `bundle`: what the start has for the host to ask for.
    fn new(bundle: Option<std::fs::File>) -> Self {
        Self::with_sleeper(bundle, None)
    }

    /// [`Self::new`], with a host put to sleep and woken by `sleeper`.
    fn with_sleeper(
        bundle: Option<std::fs::File>,
        sleeper: Option<Arc<dyn crate::agent_link::transport::Sleeper>>,
    ) -> Self {
        Self::open(bundle, sleeper, None, None)
    }

    /// [`Self::new`], with a return's time to arrive and to be read in.
    fn with_limits(receive: Duration, import: Duration) -> Self {
        Self::open(None, None, Some((receive, import)), None)
    }

    /// [`Self::with_sleeper`], where a sleep takes the save asked for it
    /// when it ended less than `fresh` ago.
    fn for_sleep(sleeper: Arc<dyn crate::agent_link::transport::Sleeper>, fresh: Duration) -> Self {
        Self::open(None, Some(sleeper), None, Some(fresh))
    }

    /// [`Self::new`], where the work comes back by itself every `every`.
    fn with_return_every(every: Duration) -> Self {
        Self::build(None, None, None, None, Some(every))
    }

    fn open(
        bundle: Option<std::fs::File>,
        sleeper: Option<Arc<dyn crate::agent_link::transport::Sleeper>>,
        limits: Option<(Duration, Duration)>,
        fresh: Option<Duration>,
    ) -> Self {
        Self::build(bundle, sleeper, limits, fresh, None)
    }

    fn build(
        bundle: Option<std::fs::File>,
        sleeper: Option<Arc<dyn crate::agent_link::transport::Sleeper>>,
        limits: Option<(Duration, Duration)>,
        fresh: Option<Duration>,
        every: Option<Duration>,
    ) -> Self {
        use crate::agent_link::session;
        let scratch = crate::test_temp::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let repo = root.join("proj");
        std::fs::create_dir(&repo).unwrap();
        fixture(&repo, &root, &["init", "-q", "-b", "main"]);
        let commit = fixture_commit(&repo, &root, "a.txt");
        let plan = crate::substrate::work::CheckoutPlan {
            spec: crate::agent_link::frame::Checkout {
                name: "proj".into(),
                url: None,
                commit,
                branch: Some("main".into()),
                bundle: bundle.as_ref().map(|f| f.metadata().unwrap().len()),
                subdir: None,
            },
            bundle,
            repo,
        };
        let session = super::LinkSession::open(
            Arc::new(NeverAnswers),
            None,
            None,
            Box::new(|| {}),
            (24, 80),
            Arc::new(std::sync::Mutex::new(None)),
            None,
            false,
            sleeper,
            Arc::new(super::NetState::default()),
            Some(Arc::new({
                let work = match limits {
                    Some((receive, import)) => {
                        super::work::WorkState::new(plan).with_limits(receive, import)
                    }
                    None => super::work::WorkState::new(plan),
                };
                let work = match fresh {
                    Some(fresh) => work.with_sleep_fresh(fresh),
                    None => work,
                };
                match every {
                    Some(every) => work.with_return_every(every),
                    None => work,
                }
            })),
        )
        .expect("the session opens");
        drop(
            session
                .start_generation(identity_spec(1, "pane", "agent", "token"), None)
                .unwrap(),
        );
        session.core.set_link(super::LinkState::Connected);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let (host, frames) = session::deliver_queue();
        let inlet = Arc::new(super::Inlet::new(frames));
        runtime.spawn(Arc::clone(&session.core).consume(inlet));
        Self {
            session,
            host,
            runtime,
            root,
            _scratch: scratch,
        }
    }

    fn says(&self, body: crate::agent_link::frame::Sequenced) {
        self.host
            .blocking_send(crate::agent_link::session::Inbound::Seq(body))
            .expect("the deck takes frames");
    }

    /// The deck's next ask for the agent's work.
    fn asked(&self) -> crate::agent_link::frame::WorkAsk {
        use crate::agent_link::frame::Frame;
        self.runtime.block_on(async {
            tokio::time::timeout(SOON, async {
                let mut sent = self.session.core.end.control_rx_for_test().lock().await;
                loop {
                    if let Some(Frame::Work(ask)) = sent.recv().await {
                        return ask;
                    }
                }
            })
            .await
            .expect("the deck asks for the work")
        })
    }

    /// The agent started and commits `b.txt`; the host's whole answer to an
    /// ask that lacks it, for any ask number.
    fn answer(&self) -> impl Fn(u32) -> Vec<u8> {
        let work = self.session.core.work.as_ref().unwrap();
        work.started(Some("pane".into()));
        let theirs = self.root.join("theirs");
        let repo = self.root.join("proj");
        fixture(
            &self.root,
            &self.root,
            &["clone", "-q", repo.to_str().unwrap(), "theirs"],
        );
        let seed = fixture(&theirs, &self.root, &["rev-parse", "HEAD"]);
        let commit = fixture_commit(&theirs, &self.root, "b.txt");
        fixture(
            &theirs,
            &self.root,
            &["update-ref", "refs/work/heads/main", &commit],
        );
        let file = self.root.join("b.bundle");
        fixture(
            &theirs,
            &self.root,
            &[
                "bundle",
                "create",
                "-q",
                file.to_str().unwrap(),
                "refs/work/heads/main",
                "--not",
                &seed,
            ],
        );
        let bundle = std::fs::read(file).unwrap();
        move |req| {
            let returned = crate::agent_link::frame::Returned {
                req,
                branches: vec![crate::agent_link::frame::ReturnedBranch {
                    name: "main".into(),
                    commit: commit.clone(),
                }],
                bundle: Some(bundle.len() as u64),
                ..Default::default()
            };
            let mut bytes = serde_json::to_vec(&returned).unwrap();
            bytes.push(b'\n');
            bytes.extend(&bundle);
            bytes
        }
    }

    /// Ask for the work, as a turn's end does; what came of it.
    fn save(&self) -> std::sync::mpsc::Receiver<Result<(), String>> {
        let work = Arc::clone(self.session.core.work.as_ref().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(work.answer(work.ask()).await);
        });
        rx
    }

    /// A launch of this session, as the registry holds one, for what
    /// clients call.
    fn launch(&self) -> RemoteLaunch {
        let mut launch = RemoteLaunch::new(Arc::new(NeverAnswers), false, None, Box::new(|| {}));
        *launch.session.lock().unwrap() = Arc::downgrade(&self.session);
        launch.work = self.session.core.work.clone();
        launch
    }

    /// The agent's work is asked for and comes back, all of it.
    fn saved(&self, answer: &impl Fn(u32) -> Vec<u8>, conn: u32) {
        use crate::agent_link::frame::Sequenced;
        let saved = self.save();
        let req = self.asked().req;
        self.says(bundle_out(conn));
        self.says(Sequenced::ConnData {
            conn,
            bytes: answer(req),
        });
        self.says(Sequenced::ConnEof { conn });
        assert_eq!(saved.recv_timeout(SOON), Ok(Ok(())));
    }

    /// The agent's `b.txt`, where its work is kept.
    fn kept(&self) -> String {
        fixture(
            &self.root.join("proj"),
            &self.root,
            &["show", "refs/dot-agent-deck/substrate/pane/main:b.txt"],
        )
    }
}

impl Drop for ProjectLink {
    fn drop(&mut self) {
        self.session.end();
    }
}

fn fixture(dir: &std::path::Path, root: &std::path::Path, args: &[&str]) -> String {
    let out = crate::git_env::fixture_git(dir, root)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn fixture_commit(dir: &std::path::Path, root: &std::path::Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    fixture(dir, root, &["add", "-A"]);
    fixture(dir, root, &["commit", "-q", "-m", file]);
    fixture(dir, root, &["rev-parse", "HEAD"])
}

fn bundle_out(conn: u32) -> crate::agent_link::frame::Sequenced {
    crate::agent_link::frame::Sequenced::ConnOpen {
        conn,
        kind: crate::agent_link::frame::ConnKind::BundleOut,
        generation: 1,
    }
}

/// Scenario: The host is half way through sending an agent's work when it opens a second connection for the same thing. The first one goes on to its end and the work is kept; the second changes nothing.
#[spec("substrate/work/002")]
#[test]
fn work_002_a_second_connection_does_not_disturb_the_work_arriving() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::new(None);
    let answer = link.answer();
    let saved = link.save();
    let bytes = answer(link.asked().req);
    let (first, rest) = bytes.split_at(bytes.len() - 20);
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: first.to_vec(),
    });
    link.says(bundle_out(8));
    link.says(Sequenced::ConnData {
        conn: 8,
        bytes: b"{\"req\":1}\n".to_vec(),
    });
    link.says(Sequenced::ConnClose { conn: 8 });
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: rest.to_vec(),
    });
    link.says(Sequenced::ConnEof { conn: 7 });
    assert_eq!(saved.recv_timeout(SOON), Ok(Ok(())));
    assert_eq!(link.kept(), "b.txt");
}

/// Scenario: The deck asks for an agent's work, and what reaches it first belongs to an ask the host gave up before: a connection opened and closed with nothing in it, one cut off inside its first line, and one whose answer names the earlier ask. The answer that comes after them is taken, and the work is kept.
#[spec("substrate/work/002")]
#[test]
fn work_002_what_is_left_of_an_earlier_ask_does_not_fail_the_next() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::new(None);
    let answer = link.answer();
    let saved = link.save();
    let req = link.asked().req;
    link.says(bundle_out(10));
    link.says(Sequenced::ConnClose { conn: 10 });
    link.says(bundle_out(11));
    link.says(Sequenced::ConnData {
        conn: 11,
        bytes: b"{\"re".to_vec(),
    });
    link.says(Sequenced::ConnClose { conn: 11 });
    link.says(bundle_out(12));
    link.says(Sequenced::ConnData {
        conn: 12,
        bytes: answer(req.wrapping_sub(1)),
    });
    link.says(Sequenced::ConnClose { conn: 12 });
    link.says(bundle_out(13));
    link.says(Sequenced::ConnData {
        conn: 13,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn: 13 });
    assert_eq!(saved.recv_timeout(SOON), Ok(Ok(())));
    assert_eq!(link.kept(), "b.txt");
}

/// Scenario: The deck's ask for an agent's work is lost on the way, as one sent while the connection drops is. The deck asks again by itself, well before the 30 seconds a stop waits, and the work is kept.
#[spec("substrate/work/002")]
#[test]
fn work_002_an_ask_that_is_lost_is_made_again() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::new(None);
    let answer = link.answer();
    let saved = link.save();
    let lost = link.asked();
    let again = link.asked();
    assert_eq!(again.have, lost.have);
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: answer(again.req),
    });
    link.says(Sequenced::ConnEof { conn: 7 });
    assert_eq!(saved.recv_timeout(SOON), Ok(Ok(())));
    assert_eq!(link.kept(), "b.txt");
}

/// A bundle larger than the link's log takes, so its sender waits.
fn large_bundle() -> std::fs::File {
    let file = tempfile::tempfile().unwrap();
    file.set_len(64 << 20).unwrap();
    file
}

/// What `count` says once it has said the same for a while: the session's own
/// tasks are running by then.
fn steady(count: impl Fn() -> usize) -> usize {
    let (mut last, mut since) = (count(), Instant::now());
    while since.elapsed() < Duration::from_millis(300) {
        std::thread::sleep(Duration::from_millis(10));
        let now = count();
        if now != last {
            (last, since) = (now, Instant::now());
        }
    }
    last
}

/// Wait until `count` says no more than `most`; what it said last.
fn settles(count: impl Fn() -> usize, most: usize) -> usize {
    let by = Instant::now() + Duration::from_secs(2);
    loop {
        let now = count();
        if now <= most || Instant::now() > by {
            return now;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Scenario: A host asks for its project's commits forty times over, and takes none of them. One transfer runs, the others are refused, and when the host closes that one it ends at once, with nothing left running for any of them.
#[spec("substrate/work/001")]
#[test]
fn work_001_a_host_gets_one_transfer_of_its_project_and_can_end_it() {
    use crate::agent_link::frame::{ConnKind, Sequenced};
    let link = ProjectLink::new(Some(large_bundle()));
    let core = Arc::clone(&link.session.core);
    let running = || Arc::strong_count(&core);
    let before = steady(running);
    for conn in 0..40 {
        link.says(Sequenced::ConnOpen {
            conn,
            kind: ConnKind::BundleIn,
            generation: 1,
        });
    }
    // The refusals' own tasks end once the log has room for them.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(core.conns.lock().unwrap().len(), 1, "one transfer");
    for conn in 0..40 {
        link.says(Sequenced::ConnClose { conn });
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(core.conns.lock().unwrap().len(), 0, "and then none");
    core.end.ack_for_test(u64::MAX);
    assert!(settles(running, before) <= before, "a transfer still runs");
}

/// Scenario: An agent's pane closes while the deck is still sending its project's commits to a host that takes none. The transfer ends with the agent, at once.
#[spec("substrate/work/001")]
#[test]
fn work_001_closing_the_pane_ends_the_transfer_of_its_project() {
    use crate::agent_link::frame::{ConnKind, Sequenced};
    let link = ProjectLink::new(Some(large_bundle()));
    let core = Arc::clone(&link.session.core);
    let running = || Arc::strong_count(&core);
    let before = steady(running);
    link.says(Sequenced::ConnOpen {
        conn: 1,
        kind: ConnKind::BundleIn,
        generation: 1,
    });
    let by = Instant::now() + Duration::from_secs(5);
    while running() == before {
        assert!(Instant::now() < by, "the transfer never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    core.finish(1, portable_pty::ExitStatus::with_exit_code(0), None);
    assert!(
        settles(running, before) <= before,
        "the transfer still runs"
    );
}

/// Scenario: An agent's uncommitted changes are over the limit, so a save brings its commits alone. The deck says when the commits were saved and that the uncommitted changes were not, and what a stop loses, and what is left once the sandbox is gone, name the commits as saved rather than calling all of its work lost. It is not taken for a save of everything.
#[spec("substrate/work/002")]
#[test]
fn work_002_commits_saved_without_the_uncommitted_changes_are_said_to_be_saved() {
    use crate::agent_link::frame::{Returned, Sequenced};
    let link = ProjectLink::new(None);
    let answer = link.answer();
    let work = Arc::clone(link.session.core.work.as_ref().unwrap());
    let saved = link.save();
    let whole = answer(link.asked().req);
    let end = whole.iter().position(|b| *b == b'\n').unwrap();
    let mut returned: Returned = serde_json::from_slice(&whole[..end]).unwrap();
    returned.uncommitted_too_large = true;
    let mut bytes = serde_json::to_vec(&returned).unwrap();
    bytes.extend(&whole[end..]);
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData { conn: 7, bytes });
    link.says(Sequenced::ConnEof { conn: 7 });
    let why = saved.recv_timeout(SOON).unwrap().unwrap_err();
    assert!(
        why.contains("checkout.max_bundle") && why.contains("only its commits are saved"),
        "{why}"
    );
    assert_eq!(link.kept(), "b.txt");
    let view = work.view();
    assert!(view.saved_at.is_some(), "the commits were saved: {view:?}");
    assert_eq!(view.error.as_deref(), Some(why.as_str()));
    let lost = work.lost(&why, true);
    assert!(
        lost.contains("commits up to") && !lost.contains("none of"),
        "{lost}"
    );
    let left = work.left().unwrap();
    assert!(
        left.contains("its commits up to")
            && left.contains("refs/dot-agent-deck/substrate/pane/")
            && left.contains("without its uncommitted changes"),
        "{left}"
    );
    assert!(!work.all_kept(link.session.core.activity_mark()));
}

/// Scenario: An agent's work is saved, and the agent is stopped at once, with nothing counted in between. The stop asks the agent's sandbox again rather than take that save for the checkout as it is now, since a program the agent runs can write files without the link seeing it, and it finds nothing unsaved once the sandbox answers (audit A26-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_stop_right_after_a_save_asks_the_sandbox_again() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::new(None);
    let answer = link.answer();
    link.saved(&answer, 7);
    let core = Arc::clone(&link.session.core);
    let work = Arc::clone(core.work.as_ref().unwrap());
    assert!(work.all_kept(core.activity_mark()), "the save kept it all");
    let launch = link.launch();
    let (tx, stopped) = std::sync::mpsc::channel();
    link.runtime.spawn(async move {
        let _ = tx.send(launch.unsaved_work().await);
    });
    let req = link.asked().req;
    link.says(bundle_out(8));
    link.says(Sequenced::ConnData {
        conn: 8,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn: 8 });
    assert_eq!(stopped.recv_timeout(SOON), Ok(None));
}

/// Scenario: A save brings an agent's commits without its uncommitted changes, which are over the limit, and the next save fails. What a stop would lose, and what a stop of the deck lost, say that the commits made since that save are lost too, not only the uncommitted changes.
#[spec("substrate/work/002")]
#[test]
fn work_002_a_failed_save_after_one_of_the_commits_alone_says_later_commits_are_lost_too() {
    use crate::agent_link::frame::{Returned, Sequenced};
    let link = ProjectLink::new(None);
    let answer = link.answer();
    let work = Arc::clone(link.session.core.work.as_ref().unwrap());
    let saved = link.save();
    let whole = answer(link.asked().req);
    let end = whole.iter().position(|b| *b == b'\n').unwrap();
    let mut returned: Returned = serde_json::from_slice(&whole[..end]).unwrap();
    returned.uncommitted_too_large = true;
    let mut bytes = serde_json::to_vec(&returned).unwrap();
    bytes.extend(&whole[end..]);
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData { conn: 7, bytes });
    link.says(Sequenced::ConnEof { conn: 7 });
    assert!(saved.recv_timeout(SOON).unwrap().is_err(), "commits alone");

    let saved = link.save();
    let refused = Returned {
        req: link.asked().req,
        error: Some("the sandbox broke".into()),
        ..Returned::default()
    };
    let mut bytes = serde_json::to_vec(&refused).unwrap();
    bytes.push(b'\n');
    link.says(bundle_out(8));
    link.says(Sequenced::ConnData { conn: 8, bytes });
    link.says(Sequenced::ConnEof { conn: 8 });
    let why = saved.recv_timeout(SOON).unwrap().unwrap_err();
    assert!(why.contains("the sandbox broke"), "{why}");
    let lost = work.lost(&why, true);
    assert!(
        lost.contains("commits up to") && lost.contains("commits since"),
        "{lost}"
    );
    let gone = work.lost_for_good(&why, true);
    assert!(
        gone.contains("commits up to") && gone.contains("commits since"),
        "{gone}"
    );
}

/// Wait until `done`, at most [`SOON`]; `what` says what never came.
fn until(what: &str, done: impl Fn() -> bool) {
    let by = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < by, "{what} never came");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Scenario: A save is asked while an agent is asked to sleep, is suspending, is asleep (with its suspend's outcome known or not, with a wake asked or not), or could not be woken. Each wakes the agent for its work, and none takes an earlier save for it; one asked while it wakes waits for it.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_asked_while_the_agent_sleeps_wakes_it_whatever_its_phase() {
    use super::SleepPhase;
    use super::work::Admitted;
    let link = ProjectLink::new(None);
    let answer = link.answer();
    link.saved(&answer, 7);
    let core = Arc::clone(&link.session.core);
    let work = Arc::clone(core.work.as_ref().unwrap());
    let cases = [
        ("asked", SleepPhase::Asked, false, false, true),
        ("waking", SleepPhase::Waking, false, false, false),
        ("suspending", SleepPhase::Suspending, false, false, true),
        ("unknown", SleepPhase::Asleep, true, false, true),
        ("a wake asked", SleepPhase::Asleep, false, true, true),
        ("asleep", SleepPhase::Asleep, false, false, true),
        (
            "wake failed",
            SleepPhase::WakeFailed("no".into()),
            false,
            false,
            true,
        ),
    ];
    for (what, phase, unknown, wake_asked, wakes) in cases {
        {
            let mut sleep = core.lock_sleep();
            sleep.phase = phase;
            sleep.reconcile_at = unknown.then(Instant::now);
            sleep.wake_asked = wake_asked;
        }
        let admitted = core.admit_save(&work);
        assert!(!matches!(admitted, Admitted::Asked(_)), "{what}");
        assert_eq!(matches!(admitted, Admitted::Asleep), wakes, "{what}");
    }
    *core.lock_sleep() = super::SleepState::default();
}

/// The sleep `link`'s agent is asked for asks for its work first: the host
/// answers it on `conn` with `answer`, and the save ends.
fn saved_for_the_sleep(link: &ProjectLink, answer: &impl Fn(u32) -> Vec<u8>, conn: u32) {
    use crate::agent_link::frame::Sequenced;
    let launch = link.launch();
    assert!(!launch.try_sleep(), "the sleep asks for the work first");
    let req = link.asked().req;
    link.says(bundle_out(conn));
    link.says(Sequenced::ConnData {
        conn,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn });
    until("the save for the sleep", || {
        !link.session.core.work_in_flight()
    });
}

/// Put `link`'s agent to sleep through `sleeper` as the deck does: the
/// sleep asks for its work, takes that save once it ended, and the host is
/// suspended. The sleep's task, which runs until it ends.
fn asleep_after_its_own_save(
    link: &ProjectLink,
    answer: &impl Fn(u32) -> Vec<u8>,
) -> tokio::task::JoinHandle<()> {
    saved_for_the_sleep(link, answer, 7);
    assert!(link.launch().try_sleep(), "the sleep takes its own save");
    let core = Arc::clone(&link.session.core);
    let (queue, frames) = crate::agent_link::session::deliver_queue();
    let inlet = super::Inlet::new(frames);
    let sleeping = link.runtime.spawn(async move {
        let _queue = queue;
        let _ = core.sleep_and_wake(&inlet).await;
    });
    until("the sleep", || {
        link.session.core.lock_sleep().phase == super::SleepPhase::Asleep
    });
    sleeping
}

/// Scenario: An agent is put to sleep the way the deck does it: the sleep asks for the agent's work first, takes that save, and the host is suspended. A save asked then, and a stop's save right after the save for the sleep, both wake the agent for its work rather than take the earlier save for it (audit A25-1).
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_or_a_stop_of_an_agent_asleep_wakes_it_for_its_work() {
    use super::work::Admitted;
    let sleeper = FakeSleeper::new();
    let link = ProjectLink::with_sleeper(None, Some(Arc::clone(&sleeper) as _));
    let answer = link.answer();
    let core = Arc::clone(&link.session.core);
    let work = Arc::clone(core.work.as_ref().unwrap());
    let sleeping = asleep_after_its_own_save(&link, &answer);
    assert!(matches!(core.admit_save(&work), Admitted::Asleep), "a save");
    let launch = link.launch();
    let stopped = link
        .runtime
        .block_on(launch.save_work(Duration::from_millis(500)));
    assert!(
        sleeper.calls().contains(&"resume"),
        "a stop's save did not wake it: {:?} {stopped:?}",
        sleeper.calls()
    );
    sleeping.abort();
}

/// Scenario: An agent that went to sleep is woken, and the wake is held and then fails. A save asked while it wakes waits for the wake, and one asked after the wake failed wakes it again for its work.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_asked_while_the_agent_wakes_waits_and_after_a_failed_wake_wakes_it_again() {
    use super::SleepPhase;
    use super::work::Admitted;
    let sleeper = FakeSleeper::new();
    let link = ProjectLink::with_sleeper(None, Some(Arc::clone(&sleeper) as _));
    let answer = link.answer();
    let core = Arc::clone(&link.session.core);
    let work = Arc::clone(core.work.as_ref().unwrap());
    let sleeping = asleep_after_its_own_save(&link, &answer);

    sleeper.hold_resumes();
    *sleeper.fail_resume.lock().unwrap() = Some("the actor is gone".into());
    core.wake(super::WakeTrigger::Person);
    until("the resume", || sleeper.calls().contains(&"resume"));
    assert!(
        matches!(core.admit_save(&work), Admitted::Away),
        "while it wakes"
    );
    sleeper.release_resumes();
    until("the failed wake", || {
        matches!(core.lock_sleep().phase, SleepPhase::WakeFailed(_))
    });
    assert!(
        matches!(core.admit_save(&work), Admitted::Asleep),
        "after the wake failed"
    );
    sleeping.abort();
}

/// Scenario: An agent is asleep, and its sandbox cannot be resumed. A save of its work, as a fetch, a stop or the daemon's last save asks, wakes it; the wake fails at once, and the save ends then with the wake's reason instead of waiting out all of its time (review R26-2).
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_whose_wake_fails_ends_at_once_with_the_reason() {
    let sleeper = FakeSleeper::new();
    let link = ProjectLink::with_sleeper(None, Some(Arc::clone(&sleeper) as _));
    let answer = link.answer();
    let sleeping = asleep_after_its_own_save(&link, &answer);
    *sleeper.fail_resume.lock().unwrap() = Some("the actor is gone".into());
    let launch = link.launch();
    let began = Instant::now();
    let saved = link
        .runtime
        .block_on(launch.save_work(Duration::from_secs(8)));
    let took = began.elapsed();
    let why = saved.unwrap_err();
    assert!(
        why.contains("could not be woken") && why.contains("the actor is gone"),
        "{why}"
    );
    assert!(took < Duration::from_secs(4), "it waited {took:?}");
    sleeping.abort();
}

/// Scenario: An agent is put to sleep; the suspend fails and the state of its host cannot be read, so the host may still be running. A save asked then wakes the agent for its work.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_after_a_suspend_of_unknown_outcome_wakes_the_agent() {
    use super::work::Admitted;
    let sleeper = FakeSleeper::new();
    *sleeper.fail_suspend.lock().unwrap() = Some("the answer was lost".into());
    sleeper.answer_after_failed_suspend(crate::agent_link::transport::AfterFailedSuspend::Unknown);
    let link = ProjectLink::with_sleeper(None, Some(Arc::clone(&sleeper) as _));
    let answer = link.answer();
    let core = Arc::clone(&link.session.core);
    let work = Arc::clone(core.work.as_ref().unwrap());
    saved_for_the_sleep(&link, &answer, 7);
    assert!(link.launch().try_sleep(), "the sleep takes its own save");
    let sleeping = {
        let core = Arc::clone(&core);
        let (queue, frames) = crate::agent_link::session::deliver_queue();
        let inlet = super::Inlet::new(frames);
        link.runtime.spawn(async move {
            let _queue = queue;
            let _ = core.sleep_and_wake(&inlet).await;
        })
    };
    until("the unknown suspend", || {
        let sleep = core.lock_sleep();
        sleep.phase == super::SleepPhase::Asleep && sleep.reconcile_at.is_some()
    });
    assert!(matches!(core.admit_save(&work), Admitted::Asleep));
    sleeping.abort();
}

/// Scenario: The save an agent's sleep asks for takes longer than the deck's looks at whether the agent may sleep are apart. Once it has ended, the next look puts the agent to sleep, instead of asking for its work again (review R25-1).
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_for_a_sleep_that_took_longer_than_a_look_lets_the_agent_sleep() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::for_sleep(FakeSleeper::new(), Duration::from_millis(500));
    let answer = link.answer();
    let launch = link.launch();
    assert!(!launch.try_sleep(), "the sleep asks for the work first");
    let req = link.asked().req;
    std::thread::sleep(Duration::from_millis(900));
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn: 7 });
    until("the save for the sleep", || {
        !link.session.core.work_in_flight()
    });
    assert!(
        launch.try_sleep(),
        "the sleep takes the save that just ended"
    );
}

/// Scenario: The deck's look at whether an agent may sleep comes late, after the save its sleep asked for ended longer ago than it takes such a save. It asks for the work once more, and the look after that, late again, puts the agent to sleep (audit A25-6).
#[spec("substrate/work/005")]
#[test]
fn work_005_a_sleep_whose_looks_come_late_asks_for_the_work_again_once() {
    let link = ProjectLink::for_sleep(FakeSleeper::new(), Duration::from_millis(300));
    let answer = link.answer();
    let launch = link.launch();
    saved_for_the_sleep(&link, &answer, 7);
    std::thread::sleep(Duration::from_millis(600));
    saved_for_the_sleep(&link, &answer, 8);
    std::thread::sleep(Duration::from_millis(600));
    assert!(launch.try_sleep(), "the second save is taken, however old");
}

/// The agent's commits come back without its uncommitted changes, which
/// are over the limit.
fn saved_commits_alone(link: &ProjectLink, answer: &impl Fn(u32) -> Vec<u8>) {
    use crate::agent_link::frame::{Returned, Sequenced};
    let saved = link.save();
    let whole = answer(link.asked().req);
    let end = whole.iter().position(|b| *b == b'\n').unwrap();
    let mut returned: Returned = serde_json::from_slice(&whole[..end]).unwrap();
    returned.uncommitted_too_large = true;
    let mut bytes = serde_json::to_vec(&returned).unwrap();
    bytes.extend(&whole[end..]);
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData { conn: 7, bytes });
    link.says(Sequenced::ConnEof { conn: 7 });
    assert!(saved.recv_timeout(SOON).unwrap().is_err(), "commits alone");
}

/// Scenario: A save brings an agent's commits without its uncommitted changes, which are over the limit. The deck's last save before it stops then runs out of time, because the host never answers. What the deck says was lost names the commits made since the earlier save as well as the uncommitted changes.
#[spec("substrate/work/002")]
#[test]
fn work_002_a_last_save_that_runs_out_of_time_after_one_of_the_commits_alone_says_later_commits_are_lost_too()
 {
    let link = ProjectLink::new(None);
    let answer = link.answer();
    saved_commits_alone(&link, &answer);
    let launch = link.launch();
    let lost = link
        .runtime
        .block_on(launch.lost_with_the_deck(Duration::from_secs(1)))
        .expect("something is lost");
    assert!(
        lost.contains("commits up to") && lost.contains("commits since"),
        "{lost}"
    );
}

/// Scenario: A save brings an agent's commits without its uncommitted changes, which are over the limit. A fetch of its work then runs out of time, because the host never answers. What the fetch says a stop would lose names the commits made since the earlier save as well as the uncommitted changes.
#[spec("substrate/work/002")]
#[test]
fn work_002_a_fetch_that_runs_out_of_time_after_one_of_the_commits_alone_says_later_commits_would_be_lost()
 {
    let link = ProjectLink::new(None);
    let answer = link.answer();
    saved_commits_alone(&link, &answer);
    let launch = link.launch();
    let (why, lost) = link
        .runtime
        .block_on(launch.save_work_or_say_lost(Duration::from_secs(1)))
        .unwrap_err();
    assert!(why.contains("within 1 seconds"), "{why}");
    let lost = lost.expect("something would be lost");
    assert!(
        lost.contains("commits up to") && lost.contains("commits since"),
        "{lost}"
    );
}

/// Scenario: An agent's work takes longer to arrive from its sandbox than git is given to read it into the repository. It is kept all the same, since git's time starts once the work has arrived. Work that does not arrive within its own time is given up, and the deck says so.
#[spec("substrate/work/002")]
#[test]
fn work_002_git_gets_its_time_once_the_work_has_arrived() {
    use crate::agent_link::frame::Sequenced;
    // Inside the test build's first attach limit (4 s), which ends a
    // session this harness never attaches.
    let link = ProjectLink::with_limits(Duration::from_secs(60), Duration::from_secs(2));
    let answer = link.answer();
    let saved = link.save();
    let req = link.asked().req;
    link.says(bundle_out(7));
    std::thread::sleep(Duration::from_millis(2500));
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn: 7 });
    assert_eq!(saved.recv_timeout(SOON), Ok(Ok(())));
    assert_eq!(link.kept(), "b.txt");

    let link = ProjectLink::with_limits(Duration::from_secs(1), Duration::from_secs(60));
    let _answer = link.answer();
    let saved = link.save();
    link.asked();
    link.says(bundle_out(7));
    let why = saved.recv_timeout(SOON).unwrap().unwrap_err();
    assert!(why.contains("did not send it within 1 seconds"), "{why}");
}

/// Scenario: An agent's sandbox answers an ask for its work and then sends the work a byte at a time, each sooner than the deck looks at its limits. The return gives up when its time to arrive is over, while bytes still come, and says so (review R25-2, audit A25-3).
#[spec("substrate/work/002")]
#[test]
fn work_002_work_that_keeps_arriving_slowly_is_given_up_at_its_time() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::with_limits(Duration::from_secs(1), Duration::from_secs(60));
    let answer = link.answer();
    let saved = link.save();
    let whole = answer(link.asked().req);
    let line = whole.iter().position(|b| *b == b'\n').unwrap() + 1;
    let asked = Instant::now();
    link.says(bundle_out(7));
    link.says(Sequenced::ConnData {
        conn: 7,
        bytes: whole[..line].to_vec(),
    });
    let mut at = line;
    let why = loop {
        if let Ok(result) = saved.try_recv() {
            break result.unwrap_err();
        }
        assert!(
            asked.elapsed() < Duration::from_millis(2500),
            "the return outlived its time while bytes came"
        );
        assert!(at < whole.len(), "the bundle ran out first");
        link.says(Sequenced::ConnData {
            conn: 7,
            bytes: whole[at..=at].to_vec(),
        });
        at += 1;
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(why.contains("did not send it within 1 seconds"), "{why}");
}

/// Scenario: An agent in Substrate exits by itself and its last save does not come back, so the deck still holds its sandbox. The daemon then stops: its last save before it goes asks that agent's sandbox too, and what the stop loses names it, although its process has ended.
#[spec("substrate/work/005")]
#[test]
fn work_005_the_last_save_before_the_daemon_stops_covers_an_agent_that_exited() {
    use crate::agent_pty::{AgentPtyRegistry, PlacementSource, SpawnOptions};

    let link = ProjectLink::new(None);
    link.session
        .core
        .work
        .as_ref()
        .unwrap()
        .started(Some("pane".into()));
    let registry = Arc::new(AgentPtyRegistry::new());
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some("exit 0"),
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "exited".into())],
            ..SpawnOptions::default()
        })
        .expect("the agent starts");
    let by = Instant::now() + SOON;
    while registry.agent_records().iter().any(|r| r.id == id) {
        assert!(Instant::now() < by, "the agent never exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        registry.agent_record_any(&id).is_some(),
        "the registry still holds the exited agent"
    );
    registry.set_placement_for_test(&id, Arc::new(link.launch()) as Arc<dyn PlacementSource>);

    let sweeping = Arc::clone(&registry);
    let sweep = link
        .runtime
        .spawn(async move { crate::daemon_protocol::save_work_before_exit(&sweeping).await });
    let req = link.asked().req;
    let returned = crate::agent_link::frame::Returned {
        req,
        error: Some("the sandbox's disk is full".into()),
        ..Default::default()
    };
    let mut bytes = serde_json::to_vec(&returned).unwrap();
    bytes.push(b'\n');
    link.says(bundle_out(7));
    link.says(crate::agent_link::frame::Sequenced::ConnData { conn: 7, bytes });
    link.says(crate::agent_link::frame::Sequenced::ConnEof { conn: 7 });
    let lost = link.runtime.block_on(sweep).unwrap();
    let work = lost
        .get(&id)
        .expect("the exited agent is in what the stop loses");
    assert!(work.lost.contains("disk is full"), "{work:?}");
    assert_eq!(work.pane_id.as_deref(), Some("exited"));
    registry.shutdown_all();
}

/// Scenario: An agent's work is saved, and then nothing reaches the deck over its link: no output and no hook, as when a program it started writes files quietly. When the periodic save is due it asks the agent's sandbox all the same, since only the sandbox can say whether its files changed.
#[spec("substrate/work/005")]
#[test]
fn work_005_the_periodic_save_asks_the_sandbox_although_the_link_saw_nothing() {
    use crate::agent_link::frame::Sequenced;
    let link = ProjectLink::with_return_every(Duration::from_millis(300));
    let answer = link.answer();
    link.saved(&answer, 7);
    let core = Arc::clone(&link.session.core);
    let mark = core.activity_mark();

    let req = link.asked().req;
    assert_eq!(
        core.activity_mark(),
        mark,
        "nothing was counted on the link"
    );
    link.says(bundle_out(8));
    link.says(Sequenced::ConnData {
        conn: 8,
        bytes: answer(req),
    });
    link.says(Sequenced::ConnEof { conn: 8 });
}
