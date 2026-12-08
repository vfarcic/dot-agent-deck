//! The daemon's remote PTY against an agent host served in-process: the
//! pieces the registry uses, driven as the registry drives them.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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

/// A remote pane's PTY: output reaches the reader, keystrokes and a resize
/// reach the agent, a hook the agent's side makes inside the host is relayed
/// into the daemon's hook socket and answered, the teardown's kill ends the
/// generation through the link, the reader then reads EOF, and dropping the
/// last handle runs the launch's cleanup.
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
    let pty = launch
        .start(RemoteStart {
            agent_type: None,
            command: Some("echo ready; while read l; do eval \"$l\"; done".into()),
            shell: Some("/bin/sh".into()),
            cwd: None,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "remote-1".into())],
            rows: 24,
            cols: 80,
            role: None,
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

    // A hook connection inside the host is relayed into the daemon's
    // socket, and its answer comes back.
    let host_hook = served.dir.path().join("run").join("h.sock");
    let mut hook = std::os::unix::net::UnixStream::connect(&host_hook).unwrap();
    hook.write_all(b"{\"direct\":1}\n").unwrap();
    hook.shutdown(std::net::Shutdown::Write).unwrap();
    let mut answer = String::new();
    hook.read_to_string(&mut answer).unwrap();
    let got = String::from_utf8(relayed.join().unwrap()).unwrap();
    assert_eq!(got, "{\"direct\":1}\n");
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
}

/// A host that is never reachable leaves the pane running (reconnecting),
/// and the teardown's kill still ends it, without the host, after the
/// confirmation limit.
#[test]
fn an_unconfirmed_kill_ends_the_generation_after_the_limit() {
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
        })
        .unwrap();
    assert!(pty.child.try_wait().unwrap().is_none());
    let started = Instant::now();
    crate::platform::proc::force_kill_child_and_wait(&mut pty.child, &pty.process_group);
    let waited = started.elapsed();
    assert!(
        waited >= super::KILL_CONFIRM_LIMIT - Duration::from_millis(500)
            && waited < super::KILL_CONFIRM_LIMIT + Duration::from_secs(5),
        "{waited:?}"
    );
    let mut rest = Vec::new();
    pty.reader.read_to_end(&mut rest).unwrap();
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
