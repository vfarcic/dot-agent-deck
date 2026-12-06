#![cfg(feature = "e2e")]
#![cfg(unix)]

//! Lane-1 CLI coverage for testing a registered deck through a synthetic SSH tunnel.

dot_agent_deck_test_harness::link!();

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use spec::spec;

/// How long [`Fixture::assert_ssh_reaped`] waits for every stand-in to be gone.
const REAP_WAIT: Duration = Duration::from_secs(5);

/// How long a stand-in outlives the `remote test` process that started it
/// before it ends itself. Longer than [`REAP_WAIT`], so a stand-in the command
/// leaks is still running when the test looks, and the test still fails.
const ORPHAN_GRACE: Duration = Duration::from_secs(30);

/// The longest a stand-in runs at all, for the case where the `remote test`
/// process itself never exits.
const STANDIN_LIFETIME: Duration = Duration::from_secs(300);

const _: () = assert!(ORPHAN_GRACE.as_secs() > REAP_WAIT.as_secs());
const _: () = assert!(STANDIN_LIFETIME.as_secs() > ORPHAN_GRACE.as_secs());

// Discovery prints the sandbox path; forwarding relays to that same daemon.
// In the incompatible case, alter only the server's advertised protocol.
//
// The stand-in is the `remote test` process's child, so that process reaps it
// and the test never holds it unreaped: its pid in PID_LOG may be reissued to
// an unrelated process once it is gone, so the test never signals it (review:
// PR #2676). A stand-in the command leaks ends itself instead, ORPHAN_GRACE
// after its parent exits, and in any case after STANDIN_LIFETIME.
const SSH_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, socket, struct, sys, threading

with open(PID_LOG, 'a') as log:
    log.write(str(os.getpid()) + '\n')

import time
PARENT = os.getppid()

def watchdog():
    started = time.monotonic()
    orphaned_at = None
    while True:
        time.sleep(0.2)
        now = time.monotonic()
        if orphaned_at is None and os.getppid() != PARENT:
            orphaned_at = now
        if now - started > STANDIN_LIFETIME or (
            orphaned_at is not None and now - orphaned_at > ORPHAN_GRACE
        ):
            os._exit(0)

threading.Thread(target=watchdog, daemon=True).start()
args = sys.argv[1:]
if '-L' not in args:
    print(REMOTE_SOCKET)
    sys.exit(0)
local, remote = args[args.index('-L') + 1].split(':', 1)
listener = socket.socket(socket.AF_UNIX)
listener.bind(local)
os.chmod(local, 0o600)
listener.listen()

def read_exact(stream, length):
    data = b''
    while len(data) < length:
        part = stream.recv(length - len(data))
        if not part:
            raise EOFError()
        data += part
    return data

def responses(server, client):
    try:
        while True:
            header = read_exact(server, 5)
            payload = read_exact(server, struct.unpack('>I', header[1:])[0])
            if INCOMPATIBLE:
                value = json.loads(payload)
                if 'server_version' in value:
                    value['server_version'] = 4294967295
                    payload = json.dumps(value).encode()
            client.sendall(header[:1] + struct.pack('>I', len(payload)) + payload)
    except (OSError, EOFError):
        pass
    finally:
        try:
            client.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

def forward(client):
    with client:
        try:
            with socket.socket(socket.AF_UNIX) as server:
                server.connect(remote)
                reply = threading.Thread(target=responses, args=(server, client), daemon=True)
                reply.start()
                try:
                    while True:
                        data = client.recv(65536)
                        if not data:
                            break
                        server.sendall(data)
                finally:
                    server.shutdown(socket.SHUT_RDWR)
                    reply.join()
        except OSError:
            pass

while True:
    client, _ = listener.accept()
    threading.Thread(target=forward, args=(client,), daemon=True).start()
"#;

struct Fixture {
    root: tempfile::TempDir,
    remotes: PathBuf,
    ssh: PathBuf,
    pid_log: PathBuf,
}

impl Fixture {
    fn new(remote_socket: &Path, incompatible: bool) -> Self {
        Self::with_grace(remote_socket, incompatible, ORPHAN_GRACE)
    }

    /// [`Fixture::new`] with the stand-in's [`ORPHAN_GRACE`] replaced by
    /// `orphan_grace`.
    fn with_grace(remote_socket: &Path, incompatible: bool, orphan_grace: Duration) -> Self {
        let root = common::harness_tempdir().expect("remote test fixture");
        let remotes = root.path().join(".config/dot-agent-deck/remotes.toml");
        fs::create_dir_all(remotes.parent().unwrap()).unwrap();
        fs::write(
            &remotes,
            "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\n",
        )
        .unwrap();
        let ssh = root.path().join("ssh");
        let pid_log = root.path().join("ssh-pids");
        let definitions = format!(
            "PID_LOG = {}\nREMOTE_SOCKET = {}\nINCOMPATIBLE = {}\nORPHAN_GRACE = {}\nSTANDIN_LIFETIME = {}\n",
            serde_json::to_string(&pid_log).unwrap(),
            serde_json::to_string(remote_socket).unwrap(),
            if incompatible { "True" } else { "False" },
            orphan_grace.as_secs(),
            STANDIN_LIFETIME.as_secs(),
        );
        let script = SSH_STANDIN.replacen(
            "import json, os, socket, struct, sys, threading\n",
            &format!("import json, os, socket, struct, sys, threading\n{definitions}"),
            1,
        );
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            root,
            remotes,
            ssh,
            pid_log,
        }
    }

    fn run(&self, name: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(["remote", "test", name])
            .env_clear()
            .env("HOME", self.root.path())
            .env("PATH", "/usr/bin:/bin")
            .env("DOT_AGENT_DECK_REMOTES", &self.remotes)
            .env("DOT_AGENT_DECK_E2E_SSH_PROGRAM", &self.ssh)
            .envs(common::config_containment_env())
            .current_dir(self.root.path())
            .stdin(Stdio::null())
            .output()
            .expect("run remote test")
    }

    fn registry(&self) -> String {
        fs::read_to_string(&self.remotes).unwrap()
    }

    fn assert_recorded(&self, socket: &Path) {
        let registry: toml::Value = toml::from_str(&self.registry()).unwrap();
        assert_eq!(registry["remotes"][0]["socket"].as_str(), socket.to_str());
    }

    fn ssh_pids(&self) -> Vec<i32> {
        fs::read_to_string(&self.pid_log)
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().expect("stand-in wrote its pid"))
            .collect()
    }

    fn assert_ssh_reaped(&self) {
        assert!(
            common::wait_until(REAP_WAIT, || {
                self.ssh_pids()
                    .iter()
                    .all(|pid| !common::process_running(*pid))
            }),
            "remote test left its ssh stand-in running"
        );
    }
}

fn output_text(output: &Output) -> String {
    format!(
        "status: {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// Scenario: Register a remote without a socket and run remote test through an SSH stand-in forwarding to a sandbox daemon. The command reports Reachable, exits successfully, and saves the discovered daemon socket.
#[spec("remote/test/001")]
#[test]
fn remote_test_001_reachable_daemon_records_discovered_socket() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::new(&daemon.attach_socket, false);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    assert!(
        text.contains("sandbox is on the desktop app's Dashboard"),
        "{text}"
    );
    fixture.assert_recorded(&daemon.attach_socket);
    fixture.assert_ssh_reaped();
}

/// Scenario: Discovery returns a socket with no daemon behind it and remote test attempts the forwarded connection. The command reports DeckNotAnswering, exits 1, and leaves the remote registry unchanged.
#[spec("remote/test/002")]
#[test]
fn remote_test_002_unanswered_socket_is_not_recorded() {
    let remote = common::harness_tempdir().unwrap();
    let fixture = Fixture::new(&remote.path().join("absent.sock"), false);
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("remote test sandbox: DeckNotAnswering"),
        "{text}"
    );
    assert_eq!(
        fixture.registry(),
        before,
        "failed discovery must not persist a socket"
    );
    fixture.assert_ssh_reaped();
}

/// Scenario: Forward remote test to a real sandbox daemon but rewrite its Hello reply to advertise an incompatible protocol. The command names ProtocolRefused and exits 1 without claiming Dashboard success, while saving the socket where the daemon answered.
#[spec("remote/test/003")]
#[test]
fn remote_test_003_incompatible_daemon_is_refused_but_socket_recorded() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::new(&daemon.attach_socket, true);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("remote test sandbox: ProtocolRefused"),
        "{text}"
    );
    assert!(
        !text.contains("is on the desktop app's Dashboard"),
        "{text}"
    );
    fixture.assert_recorded(&daemon.attach_socket);
    fixture.assert_ssh_reaped();
}

/// Scenario: Run remote test with a name absent from the sandbox registry. It exits 2 and reports the unknown name without starting SSH or changing the saved remote.
#[spec("remote/test/004")]
#[test]
fn remote_test_004_unknown_name_does_not_invoke_ssh() {
    let remote = common::harness_tempdir().unwrap();
    let fixture = Fixture::new(&remote.path().join("unused.sock"), false);
    let before = fixture.registry();
    let output = fixture.run("unknown-deck");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(2), "{text}");
    assert!(text.contains("unknown-deck"), "{text}");
    assert!(
        !fixture.pid_log.exists(),
        "SSH ran for an unknown name: {text}"
    );
    assert_eq!(fixture.registry(), before);
}

/// Scenario: Start the SSH stand-in in forwarding mode from a shell, and let the shell exit once the stand-in is listening, so the stand-in is left running with no `remote test` process above it, as a leaked tunnel would be. It ends itself shortly after its parent is gone, without the test signalling any process.
#[spec("remote/test/005")]
#[test]
fn remote_test_005_a_leaked_ssh_standin_ends_itself() {
    let remote = common::harness_tempdir().unwrap();
    let fixture = Fixture::with_grace(
        &remote.path().join("unused.sock"),
        false,
        Duration::from_secs(1),
    );
    let local = fixture.root.path().join("leaked.sock");
    // The shell stays until its stdin closes, so the stand-in starts under a
    // live parent and sees that parent go, as a tunnel `remote test` leaked
    // would see that process exit.
    let mut shell = Command::new("/bin/sh")
        .arg("-c")
        .arg(r#""$0" -L "$1:$2" </dev/null >/dev/null 2>&1 & read -r _ || true"#)
        .arg(&fixture.ssh)
        .arg(&local)
        .arg(remote.path().join("unused.sock"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .spawn()
        .expect("start the stand-in from a shell");
    assert!(
        common::wait_until(Duration::from_secs(10), || local.exists()),
        "the stand-in never started listening"
    );
    drop(shell.stdin.take());
    let status = shell.wait().expect("reap the shell");
    assert!(status.success(), "{status}");
    let pids = fixture.ssh_pids();
    assert_eq!(pids.len(), 1, "{pids:?}");
    assert!(
        common::wait_until(Duration::from_secs(15), || !common::process_running(
            pids[0]
        )),
        "a stand-in with no remote test process above it kept running"
    );
}
