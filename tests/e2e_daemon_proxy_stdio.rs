#![cfg(all(feature = "e2e", unix))]

//! Lane-1 CLI coverage for `dot-agent-deck daemon proxy-stdio` (PRD #164,
//! decision D4-a): the binary connects to its own daemon's attach endpoint and
//! copies bytes both ways between that endpoint and its stdin/stdout, so
//! `ssh <host> dot-agent-deck daemon proxy-stdio` is a transport to a remote
//! daemon.
//!
//! Every case drives the real binary as a child with piped stdio against a
//! sandbox daemon (or against an empty sandbox), speaking the attach protocol's
//! own frames through the child's stdin and stdout. Nothing here touches the
//! production daemon: each child runs with a cleared environment whose
//! `DOT_AGENT_DECK_ATTACH_SOCKET` / `DOT_AGENT_DECK_SOCKET` point into a
//! per-test tempdir.
//!
//! Unix-only, as the whole L2 tier is: the named-pipe half of the command is
//! covered by a `cfg(windows)` unit test beside its implementation.

dot_agent_deck_test_harness::link!();

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use dot_agent_deck::daemon_protocol::{
    AttachRequest, AttachResponse, CAP_HELLO_FOLLOW_ON, KIND_REQ, KIND_RESP, PROTOCOL_VERSION,
};
use spec::spec;

/// How long a reply, or the proxy's exit, may take before the case fails.
/// Generous for a loaded box; every step here is a local socket round trip.
const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// `daemon proxy-stdio`'s status for "nothing answered at the endpoint", which
/// a caller over ssh tells apart from clap's 2 (an older binary without the
/// subcommand).
const UNREACHABLE_EXIT: i32 = 3;

/// `daemon proxy-stdio`'s status for "something is at the endpoint and it is
/// not a socket this user may trust".
const UNTRUSTED_EXIT: i32 = 1;

/// A schedule name long enough that both the request carrying it and the
/// daemon's reply echoing it are larger than one 16 KiB relay read.
const LONG_NAME_LEN: usize = 20_000;

/// How long the no-daemon case watches for a daemon the proxy must not start.
const NO_SPAWN_WINDOW: Duration = Duration::from_secs(2);

/// The sandbox endpoints a proxy child is pointed at.
struct Sandbox {
    home: PathBuf,
    attach_socket: PathBuf,
    hook_socket: PathBuf,
}

impl Sandbox {
    fn of(daemon: &common::DaemonProc) -> Self {
        Self {
            home: daemon.home.clone(),
            attach_socket: daemon.attach_socket.clone(),
            hook_socket: daemon.hook_socket.clone(),
        }
    }
}

/// A running `daemon proxy-stdio` child whose stdout and stderr are drained
/// into buffers by reader threads, so the test can wait on them with a bound.
struct Proxy {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Arc<Mutex<Vec<u8>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    readers: Vec<JoinHandle<()>>,
}

fn drain(mut source: impl Read + Send + 'static, sink: Arc<Mutex<Vec<u8>>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match source.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => sink.lock().unwrap().extend_from_slice(&chunk[..n]),
            }
        }
    })
}

impl Proxy {
    fn spawn(sandbox: &Sandbox) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(["daemon", "proxy-stdio"])
            .env_clear()
            .env("HOME", &sandbox.home)
            .env("PATH", "/usr/bin:/bin")
            .env("DOT_AGENT_DECK_ATTACH_SOCKET", &sandbox.attach_socket)
            .env("DOT_AGENT_DECK_SOCKET", &sandbox.hook_socket)
            .env("DOT_AGENT_DECK_STATE_DIR", sandbox.home.join("state"))
            .envs(common::config_containment_env())
            .current_dir(&sandbox.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn daemon proxy-stdio");
        let stdout = Arc::new(Mutex::new(Vec::new()));
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let readers = vec![
            drain(child.stdout.take().unwrap(), stdout.clone()),
            drain(child.stderr.take().unwrap(), stderr.clone()),
        ];
        let stdin = child.stdin.take();
        Self {
            child,
            stdin,
            stdout,
            stderr,
            readers,
        }
    }

    /// Write one attach-protocol frame to the child's stdin.
    fn send_frame(&mut self, kind: u8, payload: &[u8]) {
        let mut frame = vec![kind];
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        let stdin = self.stdin.as_mut().expect("stdin still open");
        // A proxy that has already exited makes this a broken pipe; the
        // reply wait below then reports what the child said instead.
        let _ = stdin.write_all(&frame).and_then(|()| stdin.flush());
    }

    fn send_hello(&mut self) {
        self.send_request(&AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        });
    }

    fn send_request(&mut self, request: &AttachRequest) {
        self.send_frame(KIND_REQ, &serde_json::to_vec(request).unwrap());
    }

    /// Close the child's stdin: end-of-file on the proxy's input side.
    fn close_stdin(&mut self) {
        drop(self.stdin.take());
    }

    fn stdout_bytes(&self) -> Vec<u8> {
        self.stdout.lock().unwrap().clone()
    }

    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    fn describe(&self) -> String {
        format!(
            "stdout ({} bytes): {:?}\nstderr:\n{}",
            self.stdout_bytes().len(),
            String::from_utf8_lossy(&self.stdout_bytes()),
            self.stderr_text()
        )
    }

    /// Wait for one complete frame on stdout and return `(kind, payload)`.
    fn read_frame(&self) -> (u8, Vec<u8>) {
        self.read_frames(1).remove(0)
    }

    /// Wait until stdout holds at least `count` complete frames, and return
    /// every complete frame it holds.
    fn read_frames(&self, count: usize) -> Vec<(u8, Vec<u8>)> {
        let complete = common::wait_until(STEP_TIMEOUT, || {
            complete_frames(&self.stdout.lock().unwrap()).len() >= count
        });
        assert!(
            complete,
            "{count} complete attach frame(s) did not arrive on the proxy's stdout within {STEP_TIMEOUT:?}\n{}",
            self.describe()
        );
        complete_frames(&self.stdout_bytes())
    }

    /// Wait for the child to exit, and collect everything it wrote.
    fn wait_exit(&mut self) -> ExitStatus {
        let pid = self.child.id() as i32;
        let exited = common::wait_until(STEP_TIMEOUT, || !common::process_running(pid));
        assert!(
            exited,
            "daemon proxy-stdio was still running {STEP_TIMEOUT:?} after it should have exited\n{}",
            self.describe()
        );
        let status = self.child.wait().expect("reap daemon proxy-stdio");
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        status
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        // Our own child, by its handle: never a pattern that could match the
        // production daemon.
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// The first complete `[kind][len: u32 BE][payload]` frame in `bytes`.
fn first_frame(bytes: &[u8]) -> Option<(u8, Vec<u8>)> {
    if bytes.len() < 5 {
        return None;
    }
    let len = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]) as usize;
    let payload = bytes.get(5..5 + len)?;
    Some((bytes[0], payload.to_vec()))
}

/// Every complete frame at the start of `bytes`, in order; a trailing partial
/// frame is left out.
fn complete_frames(mut bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut frames = Vec::new();
    while let Some(frame) = first_frame(bytes) {
        bytes = &bytes[5 + frame.1.len()..];
        frames.push(frame);
    }
    frames
}

/// Assert `frame` is the daemon's successful reply to this build's Hello.
fn assert_hello_reply(frame: &(u8, Vec<u8>), proxy: &Proxy) {
    assert_eq!(
        frame.0,
        KIND_RESP,
        "the first frame through the proxy is not a response frame\n{}",
        proxy.describe()
    );
    let reply: AttachResponse = serde_json::from_slice(&frame.1).unwrap_or_else(|error| {
        panic!(
            "the reply payload is not an AttachResponse: {error}\n{}",
            proxy.describe()
        )
    });
    assert!(reply.ok, "the daemon refused the Hello: {:?}", reply.error);
    assert_eq!(
        reply.server_version,
        Some(PROTOCOL_VERSION),
        "the Hello reply through the proxy does not carry the daemon's protocol version"
    );
}

/// Assert the sandbox daemon is still running and still answers a Hello on
/// its attach socket directly, without the proxy.
fn assert_daemon_still_serves(daemon: &mut common::DaemonProc) {
    assert!(
        daemon.is_alive_public(),
        "the sandbox daemon exited after a proxy session ended"
    );
    let reply = daemon
        .send_attach_request(&AttachRequest::Hello {
            client_version: PROTOCOL_VERSION,
            client_build_version: None,
            follow_on: false,
        })
        .expect("the sandbox daemon answers a direct Hello after the proxy session");
    assert!(reply.ok, "direct Hello refused: {:?}", reply.error);
    assert_eq!(reply.server_version, Some(PROTOCOL_VERSION));
}

/// Scenario: Start a sandbox daemon, run `dot-agent-deck daemon proxy-stdio` against it with piped stdio, and write a Hello frame to the proxy's stdin while keeping stdin open. The daemon's Hello reply comes back unchanged on the proxy's stdout and nothing else does, and once the daemon closes the connection after its reply the proxy exits 0.
#[spec("remote/proxy-stdio/001")]
#[test]
fn proxy_stdio_001_hello_reaches_the_daemon_and_its_reply_comes_back() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let mut proxy = Proxy::spawn(&Sandbox::of(&daemon));

    proxy.send_hello();
    let frame = proxy.read_frame();
    assert_hello_reply(&frame, &proxy);

    // stdin is still open: the daemon closing its side ends the session.
    let status = proxy.wait_exit();
    assert!(
        status.success(),
        "proxy did not exit 0 when the daemon closed: {status}\n{}",
        proxy.describe()
    );
    assert_eq!(
        proxy.stdout_bytes().len(),
        5 + frame.1.len(),
        "the proxy wrote bytes of its own beside the daemon's reply\n{}",
        proxy.describe()
    );
}

/// Scenario: Start a sandbox daemon and a `daemon proxy-stdio` against it, then close the proxy's stdin without sending anything. The proxy exits 0 with nothing on stdout, and the sandbox daemon is still running and answers a fresh Hello directly.
#[spec("remote/proxy-stdio/002")]
#[test]
fn proxy_stdio_002_closing_stdin_ends_the_proxy_and_not_the_daemon() {
    let mut daemon = common::spawn_daemon_serve(None, "0");
    let mut proxy = Proxy::spawn(&Sandbox::of(&daemon));

    proxy.close_stdin();
    let status = proxy.wait_exit();
    assert!(
        status.success(),
        "proxy did not exit 0 when its stdin closed: {status}\n{}",
        proxy.describe()
    );
    assert!(
        proxy.stdout_bytes().is_empty(),
        "the proxy wrote to stdout with no request sent\n{}",
        proxy.describe()
    );
    assert_daemon_still_serves(&mut daemon);
}

/// Scenario: Start a sandbox daemon and a `daemon proxy-stdio` against it, write a Hello frame and close stdin straight away, before the reply is read. The full Hello reply still arrives on stdout, because closing stdin closes only the direction toward the daemon, and the proxy then exits 0 with the daemon still running.
#[spec("remote/proxy-stdio/003")]
#[test]
fn proxy_stdio_003_half_close_still_delivers_the_pending_reply() {
    let mut daemon = common::spawn_daemon_serve(None, "0");
    let mut proxy = Proxy::spawn(&Sandbox::of(&daemon));

    proxy.send_hello();
    proxy.close_stdin();
    let status = proxy.wait_exit();
    let frame = first_frame(&proxy.stdout_bytes()).unwrap_or_else(|| {
        panic!(
            "closing stdin after the Hello lost the daemon's reply (exit {status})\n{}",
            proxy.describe()
        )
    });
    assert_hello_reply(&frame, &proxy);
    assert!(
        status.success(),
        "proxy did not exit 0 after a half-closed session: {status}\n{}",
        proxy.describe()
    );
    assert_daemon_still_serves(&mut daemon);
}

/// Scenario: Point `daemon proxy-stdio` at an empty sandbox where no daemon is listening and keep its stdin open. It exits 3 promptly, writes nothing to stdout, names the endpoint it could not reach on stderr, and no daemon appears at the sandbox's endpoints.
#[spec("remote/proxy-stdio/004")]
#[test]
fn proxy_stdio_004_no_daemon_fails_promptly_and_starts_none() {
    let root = common::harness_tempdir().expect("no-daemon sandbox");
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let sandbox = Sandbox {
        home,
        attach_socket: root.path().join("attach.sock"),
        hook_socket: root.path().join("hook.sock"),
    };
    let mut proxy = Proxy::spawn(&sandbox);

    // stdin stays open, so only the missing daemon can end the run.
    let status = proxy.wait_exit();
    let stderr = proxy.stderr_text();
    assert_eq!(
        status.code(),
        Some(UNREACHABLE_EXIT),
        "proxy did not exit {UNREACHABLE_EXIT} (unreachable) with no daemon at its endpoint\n{}",
        proxy.describe()
    );
    assert!(
        proxy.stdout_bytes().is_empty(),
        "the proxy wrote to stdout with no daemon to relay\n{}",
        proxy.describe()
    );
    let attach = sandbox.attach_socket.display().to_string();
    assert!(
        stderr.contains(&attach),
        "stderr does not name the endpoint {attach} the proxy could not reach\n{}",
        proxy.describe()
    );
    assert_no_daemon_appears(&sandbox.attach_socket, &sandbox.hook_socket);
}

fn assert_no_daemon_appears(attach: &Path, hook: &Path) {
    let appeared = common::wait_until(NO_SPAWN_WINDOW, || attach.exists() || hook.exists());
    assert!(
        !appeared,
        "daemon proxy-stdio started a daemon: an endpoint appeared at {} or {}",
        attach.display(),
        hook.display()
    );
}

/// An empty sandbox: a HOME and two endpoint paths with nothing behind them.
fn empty_sandbox(root: &Path) -> Sandbox {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Sandbox {
        home,
        attach_socket: root.join("attach.sock"),
        hook_socket: root.join("hook.sock"),
    }
}

/// Assert the run ended with `code`, nothing on stdout, and the attach
/// endpoint named on stderr.
fn assert_refused(proxy: &mut Proxy, sandbox: &Sandbox, code: i32, what: &str) {
    let status = proxy.wait_exit();
    assert_eq!(
        status.code(),
        Some(code),
        "proxy did not exit {code} for {what}\n{}",
        proxy.describe()
    );
    assert!(
        proxy.stdout_bytes().is_empty(),
        "the proxy wrote to stdout for {what}\n{}",
        proxy.describe()
    );
    let attach = sandbox.attach_socket.display().to_string();
    assert!(
        proxy.stderr_text().contains(&attach),
        "stderr does not name the endpoint {attach} for {what}\n{}",
        proxy.describe()
    );
}

/// Scenario: Start a sandbox daemon and a `daemon proxy-stdio` against it, send a Hello that asks the daemon to serve one more request, then send a schedule run request whose name is longer than one 16 KiB read, all on the same stdin. Both replies arrive complete on stdout, the second one echoing the long name back, and the proxy exits 0 when the daemon closes.
#[spec("remote/proxy-stdio/005")]
#[test]
fn proxy_stdio_005_a_session_carries_more_than_one_round_trip() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let mut proxy = Proxy::spawn(&Sandbox::of(&daemon));

    proxy.send_request(&AttachRequest::Hello {
        client_version: PROTOCOL_VERSION,
        client_build_version: None,
        follow_on: true,
    });
    let hello = proxy.read_frame();
    assert_hello_reply(&hello, &proxy);
    let reply: AttachResponse = serde_json::from_slice(&hello.1).unwrap();
    assert!(
        reply
            .capabilities
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|cap| cap == CAP_HELLO_FOLLOW_ON),
        "the sandbox daemon does not advertise {CAP_HELLO_FOLLOW_ON}: {:?}",
        reply.capabilities
    );

    let name = "x".repeat(LONG_NAME_LEN);
    proxy.send_request(&AttachRequest::RunNow { name: name.clone() });
    let frames = proxy.read_frames(2);
    assert_eq!(
        frames.len(),
        2,
        "more than two frames came back\n{}",
        proxy.describe()
    );
    let (kind, payload) = &frames[1];
    assert_eq!(*kind, KIND_RESP, "the second frame is not a response");
    assert!(
        payload.len() > 16 * 1024,
        "the second reply is only {} bytes, so it does not cross a relay read",
        payload.len()
    );
    let second: AttachResponse = serde_json::from_slice(payload).expect("an AttachResponse");
    assert!(!second.ok, "an unknown schedule was run: {second:?}");
    assert!(
        second.error.as_deref().unwrap_or_default().contains(&name),
        "the daemon's reply does not echo the long name, so the request did not arrive whole"
    );

    let status = proxy.wait_exit();
    assert!(
        status.success(),
        "proxy did not exit 0 when the daemon closed after the follow-on: {status}\n{}",
        proxy.describe()
    );
    let expected_len: usize = frames.iter().map(|(_, payload)| 5 + payload.len()).sum();
    assert_eq!(
        proxy.stdout_bytes().len(),
        expected_len,
        "stdout holds bytes beyond the two replies\n{}",
        proxy.describe()
    );
}

/// Scenario: Leave a stale socket file at the sandbox's attach path, the way a daemon that crashed leaves one, with nothing listening on it, and run `daemon proxy-stdio` with its stdin open. It exits 3 promptly, writes nothing to stdout, and names the endpoint on stderr.
#[spec("remote/proxy-stdio/006")]
#[test]
fn proxy_stdio_006_a_stale_socket_is_unreachable() {
    use std::os::unix::fs::PermissionsExt;

    let root = common::harness_tempdir().expect("stale-socket sandbox");
    let sandbox = empty_sandbox(root.path());
    let listener = std::os::unix::net::UnixListener::bind(&sandbox.attach_socket)
        .expect("bind the soon-stale socket");
    std::fs::set_permissions(
        &sandbox.attach_socket,
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    drop(listener);
    assert!(
        sandbox.attach_socket.exists(),
        "the stale socket file is gone"
    );

    let mut proxy = Proxy::spawn(&sandbox);
    assert_refused(&mut proxy, &sandbox, UNREACHABLE_EXIT, "a stale socket");
    assert!(
        std::os::unix::net::UnixStream::connect(&sandbox.attach_socket).is_err(),
        "something is listening at the stale socket after the proxy ran"
    );
}

/// Scenario: Put a regular file, not a socket, at the sandbox's attach path and run `daemon proxy-stdio` with its stdin open. It refuses the endpoint as untrusted with exit 1, writes nothing to stdout, names the endpoint on stderr, and leaves the file's bytes unchanged.
#[spec("remote/proxy-stdio/007")]
#[test]
fn proxy_stdio_007_an_untrusted_endpoint_is_refused() {
    const CONTENT: &[u8] = b"not a daemon endpoint\n";

    let root = common::harness_tempdir().expect("untrusted-endpoint sandbox");
    let sandbox = empty_sandbox(root.path());
    std::fs::write(&sandbox.attach_socket, CONTENT).unwrap();

    let mut proxy = Proxy::spawn(&sandbox);
    assert_refused(
        &mut proxy,
        &sandbox,
        UNTRUSTED_EXIT,
        "an untrusted endpoint",
    );
    assert_eq!(
        std::fs::read(&sandbox.attach_socket).unwrap(),
        CONTENT,
        "the proxy changed the file at the untrusted endpoint"
    );
}
