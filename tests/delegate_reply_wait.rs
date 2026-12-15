//! How long the real `delegate` CLI waits for the daemon's answer, and what it
//! asks before sending (issue #929, review on PR #2778).
//!
//! A daemon that advertises on-demand orchestrations may start instances
//! before it answers a delegate, which can take longer than the ordinary 5 s
//! reply wait. The CLI used to guess whether a delegate would start one by
//! sending an `instance list` first and matching the targets against the open
//! instances' names. That cost every delegate a round trip to the daemon
//! (Qodo "Every delegate now waits on an extra daemon query"), and the guess
//! could be wrong: a declared role named like an open instance starts a worker
//! (Qodo "Slow worker starts can look confirmed"). The wait is now decided from
//! the daemon's advertised capability alone.
//!
//! Both daemon sockets are stubs here: the attach socket answers `Hello` with
//! the capability, and the hook socket records every line it is sent and
//! answers the delegate after the ordinary wait has run out.

#![cfg(unix)]

dot_agent_deck_test_harness::link!();

use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_protocol::{AttachResponse, CAP_ON_DEMAND_ORCHESTRATION, KIND_RESP};
use dot_agent_deck::event::DelegateResponse;

/// Longer than the ordinary delegate wait (`DELEGATE_REPLY_TIMEOUT`, 5 s), so
/// a CLI that used it would give up before this answer arrives.
const LATE: Duration = Duration::from_secs(7);

/// An attach socket that answers every `Hello` with the on-demand capability,
/// until `stop` is set.
fn advertising_attach_stub(listener: UnixListener, stop: Arc<AtomicBool>) {
    listener.set_nonblocking(true).expect("nonblocking");
    while !stop.load(Ordering::SeqCst) {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        stream.set_nonblocking(false).expect("blocking stream");
        let mut header = [0u8; 5];
        if stream.read_exact(&mut header).is_err() {
            continue;
        }
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        let mut payload = vec![0u8; len];
        if stream.read_exact(&mut payload).is_err() {
            continue;
        }
        let mut resp = AttachResponse::ok();
        resp.capabilities = Some(vec![CAP_ON_DEMAND_ORCHESTRATION.to_string()]);
        let body = serde_json::to_vec(&resp).expect("serialize Hello reply");
        let mut frame = vec![KIND_RESP];
        frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
        frame.extend_from_slice(&body);
        let _ = stream.write_all(&frame);
    }
}

/// An attach socket that accepts every connection and never answers, until
/// `stop` is set: a daemon whose `Hello` misses the CLI's two-second probe.
fn mute_attach_stub(listener: UnixListener, stop: Arc<AtomicBool>) {
    listener.set_nonblocking(true).expect("nonblocking");
    let mut held = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => held.push(stream),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// A hook socket that records the first line of every connection. A delegate
/// is answered with `reply` after [`LATE`], and ends the stub; anything else
/// is closed unanswered.
fn recording_hook_stub(listener: UnixListener, reply: String) -> Vec<String> {
    listener.set_nonblocking(true).expect("nonblocking");
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut lines = Vec::new();
    while Instant::now() < deadline {
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        stream.set_nonblocking(false).expect("blocking stream");
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        let is_delegate = line.contains("\"delegate\"");
        lines.push(line);
        if is_delegate {
            std::thread::sleep(LATE);
            let mut stream = reader.into_inner();
            let _ = stream.write_all(format!("{reply}\n").as_bytes());
            let _ = stream.flush();
            break;
        }
    }
    lines
}

/// A hook socket that reads the first line of one connection and closes it
/// at once without answering, returning that line. The accept is bounded, so
/// a CLI that never sends fails the test in seconds with a message saying so,
/// rather than hanging until the suite's timeout.
fn closing_hook_stub(listener: UnixListener) -> String {
    listener.set_nonblocking(true).expect("nonblocking");
    let deadline = Instant::now() + Duration::from_secs(30);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => panic!("the CLI sent nothing to the hook socket within 30 s: {e}"),
        }
    };
    stream.set_nonblocking(false).expect("blocking stream");
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    let _ = reader.read_line(&mut line);
    line
}

/// Scenario: an orchestrator runs the real `delegate --to reviewer-1` CLI against a daemon that advertises on-demand orchestrations and answers the delegate seven seconds later, saying reviewer-1 reached no worker. The CLI sends the delegate as its only request to the hook socket, asking nothing first, and waits for the late answer, so it exits non-zero naming reviewer-1 instead of reporting silence as a success.
#[test]
fn a_delegate_to_an_advertising_daemon_asks_nothing_first_and_waits_for_a_late_answer() {
    let dir = common::harness_tempdir().expect("temp dir for the stub sockets");
    let hook_path = dir.path().join("hook.sock");
    let attach_path = dir.path().join("attach.sock");
    let hook = UnixListener::bind(&hook_path).expect("bind stub hook socket");
    let attach = UnixListener::bind(&attach_path).expect("bind stub attach socket");

    let stop = Arc::new(AtomicBool::new(false));
    let attach_stub = {
        let stop = stop.clone();
        std::thread::spawn(move || advertising_attach_stub(attach, stop))
    };
    let reply = serde_json::to_string(&DelegateResponse {
        unresolved_roles: vec!["reviewer-1".to_string()],
        ..Default::default()
    })
    .expect("serialize delegate reply");
    let hook_stub = std::thread::spawn(move || recording_hook_stub(hook, reply));

    let started = Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["delegate", "--to", "reviewer-1", "--task", "review it"])
        .env("DOT_AGENT_DECK_SOCKET", &hook_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    let lines = hook_stub.join().expect("hook stub");
    attach_stub.join().expect("attach stub");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(
        lines.len(),
        1,
        "the delegate must be the only request the CLI sends to the hook socket: {lines:#?}"
    );
    assert!(
        lines[0].contains("\"delegate\"") && lines[0].contains("reviewer-1"),
        "the one request is the delegate: {}",
        lines[0]
    );
    assert!(
        !output.status.success() && stderr.contains("reviewer-1"),
        "the CLI must wait for the late answer and report its unresolved role, not exit on \
         silence; exited {:?} after {elapsed:?}, stderr: {stderr}",
        output.status.code()
    );
    assert!(
        elapsed >= LATE,
        "the answer came after {LATE:?}, so the CLI cannot have read it sooner: {elapsed:?}"
    );
}

/// Scenario: an orchestrator runs the real `delegate --to reviewer-1` CLI against a daemon whose attach socket accepts the capability probe but never answers it, and whose hook socket answers the delegate seven seconds later, saying reviewer-1 reached no worker. A probe that learned nothing is not read as an older daemon, so the CLI keeps waiting past the ordinary five seconds and exits non-zero naming reviewer-1 instead of exiting 0 on silence.
#[test]
fn a_delegate_whose_capability_probe_times_out_still_waits_for_a_late_answer() {
    let dir = common::harness_tempdir().expect("temp dir for the stub sockets");
    let hook_path = dir.path().join("hook.sock");
    let attach_path = dir.path().join("attach.sock");
    let hook = UnixListener::bind(&hook_path).expect("bind stub hook socket");
    let attach = UnixListener::bind(&attach_path).expect("bind stub attach socket");

    let stop = Arc::new(AtomicBool::new(false));
    let attach_stub = {
        let stop = stop.clone();
        std::thread::spawn(move || mute_attach_stub(attach, stop))
    };
    let reply = serde_json::to_string(&DelegateResponse {
        unresolved_roles: vec!["reviewer-1".to_string()],
        ..Default::default()
    })
    .expect("serialize delegate reply");
    let hook_stub = std::thread::spawn(move || recording_hook_stub(hook, reply));

    let started = Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["delegate", "--to", "reviewer-1", "--task", "review it"])
        .env("DOT_AGENT_DECK_SOCKET", &hook_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    let lines = hook_stub.join().expect("hook stub");
    attach_stub.join().expect("attach stub");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(
        lines.len(),
        1,
        "the delegate must be the only request the CLI sends to the hook socket: {lines:#?}"
    );
    assert!(
        !output.status.success() && stderr.contains("reviewer-1"),
        "a probe that timed out must not select the legacy silent success: the CLI must wait \
         for the late answer and report its unresolved role; exited {:?} after {elapsed:?}, \
         stderr: {stderr}",
        output.status.code()
    );
    assert!(
        elapsed >= LATE,
        "the answer came after {LATE:?}, so the CLI cannot have read it sooner: {elapsed:?}"
    );
}

/// Scenario: an orchestrator runs the real `delegate --to reviewer-1` CLI while the daemon's attach socket is missing, as during an attach rebind, and its hook socket answers the delegate seven seconds later, saying reviewer-1 reached no worker. A missing attach socket does not show the daemon is an older one, so the CLI keeps waiting past the ordinary five seconds and exits non-zero naming reviewer-1 instead of exiting 0 on silence.
#[test]
fn a_delegate_with_no_attach_socket_still_waits_for_a_late_answer() {
    let dir = common::harness_tempdir().expect("temp dir for the stub sockets");
    let hook_path = dir.path().join("hook.sock");
    let attach_path = dir.path().join("attach.sock");
    let hook = UnixListener::bind(&hook_path).expect("bind stub hook socket");
    assert!(!attach_path.exists(), "the attach socket must be missing");

    let reply = serde_json::to_string(&DelegateResponse {
        unresolved_roles: vec!["reviewer-1".to_string()],
        ..Default::default()
    })
    .expect("serialize delegate reply");
    let hook_stub = std::thread::spawn(move || recording_hook_stub(hook, reply));

    let started = Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["delegate", "--to", "reviewer-1", "--task", "review it"])
        .env("DOT_AGENT_DECK_SOCKET", &hook_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    let elapsed = started.elapsed();
    let lines = hook_stub.join().expect("hook stub");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(
        lines.len(),
        1,
        "the delegate must be the only request the CLI sends to the hook socket: {lines:#?}"
    );
    assert!(
        !output.status.success() && stderr.contains("reviewer-1"),
        "a missing attach socket must not select the legacy silent success: the CLI must \
         wait for the late answer and report its unresolved role; exited {:?} after \
         {elapsed:?}, stderr: {stderr}",
        output.status.code()
    );
    assert!(
        elapsed >= LATE,
        "the answer came after {LATE:?}, so the CLI cannot have read it sooner: {elapsed:?}"
    );
}

/// Scenario: an orchestrator runs the real `delegate --to reviewer-1` CLI against a daemon that advertises on-demand orchestrations and whose hook socket reads the delegate and closes the connection at once without answering. The CLI exits non-zero within seconds saying the daemon closed the connection without answering and that delivery is unconfirmed, not that it waited 60 seconds.
#[test]
fn a_delegate_an_advertising_daemon_closes_unanswered_says_it_closed() {
    let dir = common::harness_tempdir().expect("temp dir for the stub sockets");
    let hook_path = dir.path().join("hook.sock");
    let attach_path = dir.path().join("attach.sock");
    let hook = UnixListener::bind(&hook_path).expect("bind stub hook socket");
    let attach = UnixListener::bind(&attach_path).expect("bind stub attach socket");

    let stop = Arc::new(AtomicBool::new(false));
    let attach_stub = {
        let stop = stop.clone();
        std::thread::spawn(move || advertising_attach_stub(attach, stop))
    };
    let hook_stub = std::thread::spawn(move || closing_hook_stub(hook));

    let started = Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["delegate", "--to", "reviewer-1", "--task", "review it"])
        .env("DOT_AGENT_DECK_SOCKET", &hook_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    let line = hook_stub.join().expect("hook stub");
    attach_stub.join().expect("attach stub");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        line.contains("\"delegate\""),
        "the hook socket got the delegate: {line}"
    );
    assert!(
        !output.status.success()
            && stderr
                .contains("closed the connection without answering the delegate to reviewer-1")
            && stderr.contains("unconfirmed")
            && !stderr.contains("seconds"),
        "an immediate close is reported as what happened, not as a timeout; exited {:?} after \
         {elapsed:?}, stderr: {stderr}",
        output.status.code()
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "the daemon closed at once, so the CLI must not wait out its budget: {elapsed:?}"
    );
}

/// Scenario: an orchestrator runs the real `delegate --to reviewer-1` CLI while the daemon's attach socket is missing, so the capability probe learns nothing, and its hook socket reads the delegate and closes the connection at once without answering. A failed probe does not show the daemon is an older one (that one answers `Hello` without the capability), so the CLI exits non-zero within seconds saying the daemon closed the connection without answering and that delivery is unconfirmed, instead of exiting 0 on a delivery nobody confirmed.
#[test]
fn a_delegate_with_no_attach_socket_closed_unanswered_is_unconfirmed() {
    let dir = common::harness_tempdir().expect("temp dir for the stub sockets");
    let hook_path = dir.path().join("hook.sock");
    let attach_path = dir.path().join("attach.sock");
    let hook = UnixListener::bind(&hook_path).expect("bind stub hook socket");
    assert!(!attach_path.exists(), "the attach socket must be missing");
    let hook_stub = std::thread::spawn(move || closing_hook_stub(hook));

    let started = Instant::now();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["delegate", "--to", "reviewer-1", "--task", "review it"])
        .env("DOT_AGENT_DECK_SOCKET", &hook_path)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_path)
        .env("DOT_AGENT_DECK_PANE_ID", "cli-pane")
        .env_remove("DOT_AGENT_DECK_PANE_CAPABILITY")
        .output()
        .expect("run the real CLI");
    let elapsed = started.elapsed();
    let line = hook_stub.join().expect("hook stub");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        line.contains("\"delegate\""),
        "the hook socket got the delegate: {line}"
    );
    assert!(
        output.status.code() == Some(1)
            && stderr
                .contains("closed the connection without answering the delegate to reviewer-1")
            && stderr.contains("unconfirmed")
            && stderr.contains("do NOT send it again"),
        "a probe that learned nothing must not turn an unanswered close into a silent \
         success; exited {:?} after {elapsed:?}, stderr: {stderr}",
        output.status.code()
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "the daemon closed at once, so the CLI must not wait out its budget: {elapsed:?}"
    );
}
