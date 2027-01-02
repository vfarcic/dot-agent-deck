#![cfg(feature = "e2e")]
#![cfg(unix)]

//! Lane-1 CLI coverage for testing a registered deck through a synthetic SSH tunnel.

dot_agent_deck_test_harness::link!();

#[path = "support/windows_host.rs"]
mod windows_host;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use spec::spec;
use windows_host::{DEFAULT_WINDOWS_BINARY, RemoteDeck, SCOOP_SHIM, WindowsHost, remote_command};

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
# A host that answers as Linux or macOS does (`UNAME` set): `uname -s -m`
# names its platform, and a line for a Windows deck is a command its POSIX
# shell cannot find.
if UNAME is not None and args and args[-1] == 'uname -s -m':
    print(UNAME)
    sys.exit(0)
if UNAME is not None and args and 'proxy-stdio' in args[-1]:
    sys.stderr.write('sh: 1: C:Usersdeckscoopshimsdot-agent-deck.exe: not found\n')
    sys.exit(127)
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

/// The stand-in's `listen`, held back until `remote test` has met the socket
/// that is bound and does not listen yet.
///
/// On Linux a connect to a bound socket sets its file's access time, also when
/// it is then refused, so the stand-in sets that time to 0 and waits for it to
/// change. It waits for two connects, because the first one may not have been
/// refused yet when its mark shows; the second comes only after that refusal.
/// Where its own connect leaves no mark (macOS, or a `noatime` mount) the
/// stand-in waits a moment instead. A stalled machine can then pass the test
/// without meeting the gap, and cannot fail it.
const LISTEN_AFTER_A_REFUSED_CONNECT: &str = r#"
def unmark():
    os.utime(local, (0, 0))

def marked():
    return os.stat(local).st_atime_ns != 0

unmark()
with socket.socket(socket.AF_UNIX) as own:
    own.connect_ex(local)
if marked():
    for _ in range(2):
        unmark()
        while not marked():
            time.sleep(0.005)
else:
    time.sleep(0.3)
listener.listen()
"#;

struct Fixture {
    root: tempfile::TempDir,
    remotes: PathBuf,
    ssh: PathBuf,
    pid_log: PathBuf,
    /// Where the Windows-host stand-in records each argv it is run with.
    command_log: PathBuf,
}

/// The registered deck every case tests, as `remote add` writes it for a
/// Linux or macOS host before PRD #164 (no `platform`).
const SANDBOX_ROW: &str = "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\n";

/// The same deck recorded as a Windows host (PRD #164: `remote add` writes
/// `platform`).
const WINDOWS_ROW: &str = "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"windows-amd64\"\n";

/// A deck added before PRD #164, with a comment the deck list's editor must
/// keep when it writes `platform` into the row.
const LEGACY_ROW_WITH_COMMENT: &str = "# Decks this machine reaches.\n[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\n";

impl Fixture {
    fn new(remote_socket: &Path, incompatible: bool) -> Self {
        Self::with_grace(remote_socket, incompatible, ORPHAN_GRACE)
    }

    /// [`Fixture::new`] with the stand-in's [`ORPHAN_GRACE`] replaced by
    /// `orphan_grace`.
    fn with_grace(remote_socket: &Path, incompatible: bool, orphan_grace: Duration) -> Self {
        Self::unix_standin(SANDBOX_ROW, remote_socket, incompatible, orphan_grace, None)
    }

    /// A fixture whose ssh is the Unix stand-in, answering `uname -s -m` with
    /// `uname` as a Linux or macOS host does, and failing a Windows deck's
    /// `daemon proxy-stdio` line as a POSIX shell does. `registry` is the
    /// deck list's text.
    fn unix_host(registry: &str, remote_socket: &Path, uname: &str) -> Self {
        Self::unix_standin(registry, remote_socket, false, ORPHAN_GRACE, Some(uname))
    }

    fn unix_standin(
        registry: &str,
        remote_socket: &Path,
        incompatible: bool,
        orphan_grace: Duration,
        uname: Option<&str>,
    ) -> Self {
        let root = common::harness_tempdir().expect("remote test fixture");
        let remotes = root.path().join(".config/dot-agent-deck/remotes.toml");
        fs::create_dir_all(remotes.parent().unwrap()).unwrap();
        fs::write(&remotes, registry).unwrap();
        let ssh = root.path().join("ssh");
        let pid_log = root.path().join("ssh-pids");
        let definitions = format!(
            "PID_LOG = {}\nREMOTE_SOCKET = {}\nINCOMPATIBLE = {}\nORPHAN_GRACE = {}\nSTANDIN_LIFETIME = {}\nUNAME = {}\n",
            serde_json::to_string(&pid_log).unwrap(),
            serde_json::to_string(remote_socket).unwrap(),
            if incompatible { "True" } else { "False" },
            orphan_grace.as_secs(),
            STANDIN_LIFETIME.as_secs(),
            uname.map_or("None".to_string(), |uname| serde_json::to_string(uname)
                .unwrap()),
        );
        let script = SSH_STANDIN.replacen(
            "import json, os, socket, struct, sys, threading\n",
            &format!("import json, os, socket, struct, sys, threading\n{definitions}"),
            1,
        );
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        let command_log = root.path().join("ssh-commands");
        Self {
            root,
            remotes,
            ssh,
            pid_log,
            command_log,
        }
    }

    /// A fixture whose ssh is a [`WindowsHost`] stand-in: a Windows host
    /// whose shell is cmd.exe, whose deck relays to `remote_socket` through
    /// this build's `daemon proxy-stdio` (or, with [`RemoteDeck::Old`], is a
    /// release without that subcommand). `registry` is the deck list's text.
    fn windows_host(registry: &str, remote_socket: &Path, deck: RemoteDeck) -> Self {
        Self::windows_host_with(registry, &WindowsHost::cmd(remote_socket, deck))
    }

    /// [`Fixture::windows_host`] with the stand-in host given in full.
    fn windows_host_with(registry: &str, host: &WindowsHost) -> Self {
        let root = common::harness_tempdir().expect("windows-host fixture");
        let remotes = root.path().join(".config/dot-agent-deck/remotes.toml");
        fs::create_dir_all(remotes.parent().unwrap()).unwrap();
        fs::write(&remotes, registry).unwrap();
        let ssh = root.path().join("ssh-windows-host");
        let pid_log = root.path().join("ssh-pids");
        let command_log = root.path().join("ssh-commands");
        host.write(&ssh, &pid_log, &command_log);
        Self {
            root,
            remotes,
            ssh,
            pid_log,
            command_log,
        }
    }

    /// Make the Unix stand-in listen on its forwarded socket only after a
    /// connect to it was refused ([`LISTEN_AFTER_A_REFUSED_CONNECT`]).
    fn listening_late(self) -> Self {
        let script = fs::read_to_string(&self.ssh).unwrap();
        assert_eq!(script.matches("listener.listen()\n").count(), 1);
        let late = script.replace("listener.listen()\n", LISTEN_AFTER_A_REFUSED_CONNECT);
        fs::write(&self.ssh, late).unwrap();
        self
    }

    /// Every argv the stand-in was run with, in order.
    fn ssh_commands(&self) -> Vec<Vec<String>> {
        windows_host::recorded_commands(&self.command_log)
    }

    /// Assert the deck was reached over `daemon proxy-stdio` and never through
    /// a forwarded socket, and return the recorded argvs.
    fn assert_proxy_stdio_transport(&self, text: &str) -> Vec<Vec<String>> {
        let commands = self.ssh_commands();
        assert!(
            commands
                .iter()
                .any(|argv| remote_command(argv).contains("daemon proxy-stdio")),
            "remote test never ran `daemon proxy-stdio` on the host: {commands:?}\n{text}"
        );
        assert!(
            commands
                .iter()
                .all(|argv| !argv.iter().any(|arg| arg == "-L")),
            "remote test opened an `ssh -L` tunnel to a Windows host: {commands:?}\n{text}"
        );
        commands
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

/// The deck list's row for `sandbox`, parsed.
fn sandbox_row(fixture: &Fixture) -> toml::Value {
    let registry: toml::Value = toml::from_str(&fixture.registry()).unwrap();
    registry["remotes"][0].clone()
}

/// Scenario: Register a Windows deck and run remote test through a cmd.exe SSH stand-in backed by a sandbox daemon. The command reaches it over proxy-stdio, reports success and its Dashboard availability without saying the desktop app cannot use it, and records no Unix socket.
#[spec("remote/test/006")]
#[test]
fn remote_test_006_a_windows_host_is_reached_over_proxy_stdio() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::windows_host(WINDOWS_ROW, &daemon.attach_socket, RemoteDeck::Current);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    assert!(text.contains("dot-agent-deck connect sandbox"), "{text}");
    assert!(
        !text.contains("the desktop app cannot reach a Windows deck"),
        "a reachable Windows deck must not be described as unavailable in the desktop app\n{text}"
    );
    assert!(
        text.contains("sandbox is on the desktop app's Dashboard"),
        "the Windows deck should be offered on the Dashboard\n{text}"
    );
    fixture.assert_proxy_stdio_transport(&text);
    let row = sandbox_row(&fixture);
    assert!(
        row.get("socket").is_none(),
        "a socket was recorded for a deck reached over proxy-stdio: {row:?}"
    );
    assert_eq!(row["platform"].as_str(), Some("windows-amd64"), "{row:?}");
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a Windows-host deck whose installed release predates `daemon proxy-stdio`, so the host's deck refuses the subcommand the way clap does. remote test reports TransportFailed, exits 1, tells the user to run `dot-agent-deck remote upgrade sandbox`, and leaves the deck list unchanged.
#[spec("remote/test/007")]
#[test]
fn remote_test_007_an_older_remote_deck_is_told_to_upgrade() {
    let remote = common::harness_tempdir().unwrap();
    let fixture = Fixture::windows_host(
        WINDOWS_ROW,
        &remote.path().join("unused.sock"),
        RemoteDeck::Old,
    );
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("remote test sandbox: TransportFailed"),
        "{text}"
    );
    assert!(
        text.contains("Run: dot-agent-deck remote upgrade sandbox"),
        "{text}"
    );
    fixture.assert_proxy_stdio_transport(&text);
    assert_eq!(fixture.registry(), before);
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a Windows-host deck where no daemon is running, so the host's `daemon proxy-stdio` exits 3. remote test reports DeckNotAnswering, exits 1, and leaves the deck list unchanged.
#[spec("remote/test/008")]
#[test]
fn remote_test_008_a_windows_host_without_a_daemon_is_not_answering() {
    let remote = common::harness_tempdir().unwrap();
    let fixture = Fixture::windows_host(
        WINDOWS_ROW,
        &remote.path().join("absent.sock"),
        RemoteDeck::Current,
    );
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("remote test sandbox: DeckNotAnswering"),
        "{text}"
    );
    fixture.assert_proxy_stdio_transport(&text);
    assert_eq!(fixture.registry(), before);
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a deck the way a build before Windows support did (no `platform`, no socket, a comment above the row) on a host that is really a cmd.exe Windows host with a running sandbox daemon. The ssh-tunnel path fails, the platform probe finds Windows, and remote test retries over `daemon proxy-stdio`: it reports Reachable, exits 0, and writes `platform = "windows-amd64"` into the row while keeping the row's other keys and the comment.
#[spec("remote/test/009")]
#[test]
fn remote_test_009_a_legacy_row_on_a_windows_host_is_retried_and_recorded() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::windows_host(
        LEGACY_ROW_WITH_COMMENT,
        &daemon.attach_socket,
        RemoteDeck::Current,
    );
    let before_row = sandbox_row(&fixture);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    assert!(
        text.contains("sandbox is on the desktop app's Dashboard"),
        "{text}"
    );

    let commands = fixture.assert_proxy_stdio_transport(&text);
    let position = |what: &str| {
        commands
            .iter()
            .position(|argv| remote_command(argv).contains(what))
    };
    let windows_probe = position("%OS%")
        .unwrap_or_else(|| panic!("the Windows platform probe never ran: {commands:?}\n{text}"));
    let proxy = position("daemon proxy-stdio").unwrap();
    assert!(
        windows_probe < proxy,
        "proxy-stdio ran before the probe that found Windows: {commands:?}"
    );

    let registry = fixture.registry();
    assert!(
        registry.contains("# Decks this machine reaches."),
        "the comment above the row was lost:\n{registry}"
    );
    let row = sandbox_row(&fixture);
    assert_eq!(
        row["platform"].as_str(),
        Some("windows-amd64"),
        "the probed platform was not recorded:\n{registry}"
    );
    for (key, value) in before_row.as_table().unwrap() {
        assert_eq!(
            row.get(key),
            Some(value),
            "key `{key}` changed:\n{registry}"
        );
    }
    assert!(
        row.get("socket").is_none(),
        "a socket was recorded for a deck reached over proxy-stdio:\n{registry}"
    );
    fixture.assert_ssh_reaped();
}

/// A deck recorded as a Windows host, with the deck binary `remote add` found
/// there, a comment above the row and a key this build does not know: the row
/// an older writer leaves when it moves a Windows deck's row to a host that
/// is not Windows without forgetting what it learned about the old one.
const STALE_WINDOWS_ROW: &str = "# Decks this machine reaches.\n[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"windows-amd64\"\nwindows_binary = 'C:\\Users\\deck\\scoop\\shims\\dot-agent-deck.exe'\nnote_from_a_newer_build = \"kept\"\n";

/// A deck recorded as a Linux host, with a comment above the row and a key
/// this build does not know.
const STALE_UNIX_ROW: &str = "# Decks this machine reaches.\n[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"linux-amd64\"\nnote_from_a_newer_build = \"kept\"\n";

/// Assert every key of `before` other than `except` is in `after` unchanged,
/// and the comment above the row is still in `registry`.
fn assert_row_kept(before: &toml::Value, after: &toml::Value, except: &[&str], registry: &str) {
    assert!(
        registry.contains("# Decks this machine reaches."),
        "the comment above the row was lost:\n{registry}"
    );
    for (key, value) in before.as_table().unwrap() {
        if except.contains(&key.as_str()) {
            continue;
        }
        assert_eq!(
            after.get(key),
            Some(value),
            "key `{key}` changed:\n{registry}"
        );
    }
}

/// Scenario: Register a deck recorded as a Windows host (`platform = "windows-amd64"` and a `windows_binary`) whose host is really a Linux machine with a running sandbox daemon, as a row moved by an older writer would be. The `daemon proxy-stdio` line fails in the host's POSIX shell, the platform probe finds `linux-arm64`, and remote test rewrites the row's platform, drops its `windows_binary`, retries over the ssh tunnel, reports Reachable, exits 0, and records the daemon's socket, keeping the row's other keys and the comment above it.
#[spec("remote/test/010")]
#[test]
fn remote_test_010_a_stale_windows_tag_on_a_unix_host_is_relearned() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::unix_host(STALE_WINDOWS_ROW, &daemon.attach_socket, "Linux aarch64");
    let before_row = sandbox_row(&fixture);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    assert!(
        text.contains("Recorded that sandbox is a Unix host (linux-arm64)."),
        "{text}"
    );
    assert!(
        text.contains("sandbox is on the desktop app's Dashboard"),
        "{text}"
    );

    let registry = fixture.registry();
    let row = sandbox_row(&fixture);
    assert_eq!(
        row["platform"].as_str(),
        Some("linux-arm64"),
        "the probed platform did not replace the stale one:\n{registry}"
    );
    assert!(
        row.get("windows_binary").is_none(),
        "the old Windows host's deck binary was kept:\n{registry}"
    );
    assert_row_kept(
        &before_row,
        &row,
        &["platform", "windows_binary", "socket"],
        &registry,
    );
    fixture.assert_recorded(&daemon.attach_socket);
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a deck recorded as a Linux host (`platform = "linux-amd64"`, no socket, a comment above the row) whose host is really a cmd.exe Windows host with a running sandbox daemon. The ssh-tunnel path fails, the platform probe finds Windows, and remote test retries over `daemon proxy-stdio`: it reports Reachable, exits 0, and rewrites the row's platform to `windows-amd64` while keeping its other keys and the comment.
#[spec("remote/test/011")]
#[test]
fn remote_test_011_a_stale_unix_tag_on_a_windows_host_is_relearned() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::windows_host(STALE_UNIX_ROW, &daemon.attach_socket, RemoteDeck::Current);
    let before_row = sandbox_row(&fixture);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    assert!(
        text.contains("Recorded that sandbox is a Windows host."),
        "{text}"
    );
    assert!(
        text.contains("sandbox is on the desktop app's Dashboard"),
        "{text}"
    );

    let commands = fixture.assert_proxy_stdio_transport(&text);
    let position = |what: &str| {
        commands
            .iter()
            .position(|argv| remote_command(argv).contains(what))
    };
    let windows_probe = position("%OS%")
        .unwrap_or_else(|| panic!("the Windows platform probe never ran: {commands:?}\n{text}"));
    let proxy = position("daemon proxy-stdio").unwrap();
    assert!(
        windows_probe < proxy,
        "proxy-stdio ran before the probe that found Windows: {commands:?}"
    );

    let registry = fixture.registry();
    let row = sandbox_row(&fixture);
    assert_eq!(
        row["platform"].as_str(),
        Some("windows-amd64"),
        "the probed platform did not replace the stale one:\n{registry}"
    );
    assert_row_kept(&before_row, &row, &["platform"], &registry);
    assert!(
        row.get("socket").is_none(),
        "a socket was recorded for a deck reached over proxy-stdio:\n{registry}"
    );
    fixture.assert_ssh_reaped();
}

/// The nondefault named pipe a Windows deck's daemon attaches on in
/// `remote/test/012`, as its row records it.
const CUSTOM_ATTACH_PIPE: &str = r"\\.\pipe\dad-custom-attach";

/// Scenario: Register a deck recorded as a cmd.exe Windows host with the Scoop binary `remote add` found there, whose daemon attaches on a nondefault named pipe, which the row records in `socket`, with a running sandbox daemon answering only on that pipe. remote test runs that binary's `daemon proxy-stdio` with `DOT_AGENT_DECK_ATTACH_SOCKET` set to the pipe in cmd.exe form, reports Reachable, exits 0, and leaves the row as it was.
#[spec("remote/test/012")]
#[test]
fn remote_test_012_a_windows_rows_attach_pipe_reaches_the_proxy() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let registry =
        format!("{WINDOWS_ROW}windows_binary = '{SCOOP_SHIM}'\nsocket = '{CUSTOM_ATTACH_PIPE}'\n");
    let fixture = Fixture::windows_host_with(
        &registry,
        &WindowsHost {
            attach_pipe: Some(CUSTOM_ATTACH_PIPE),
            ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
        },
    );
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");

    let commands = fixture.assert_proxy_stdio_transport(&text);
    let proxy = commands
        .iter()
        .map(|argv| remote_command(argv))
        .find(|command| command.contains("daemon proxy-stdio"))
        .unwrap();
    assert_eq!(
        proxy,
        format!(
            "set \"DOT_AGENT_DECK_ATTACH_SOCKET={CUSTOM_ATTACH_PIPE}\" && \"{SCOOP_SHIM}\" daemon proxy-stdio"
        ),
        "the proxy was not the row's binary pointed at the row's pipe\n{text}"
    );
    assert_eq!(
        fixture.registry(),
        before,
        "remote test changed the deck list"
    );
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a deck recorded as a Windows host whose `socket` holds a value cmd.exe would not pass on as written (a `"` that ends the quoted value, a `%` it expands). remote test refuses the row, naming its socket, exits non-zero, and runs no ssh at all.
#[spec("remote/test/013")]
#[test]
fn remote_test_013_a_windows_rows_unsafe_attach_pipe_is_refused_before_ssh() {
    for pipe in [
        r#"\\.\pipe\dad" & calc & "x"#,
        r"\\.\pipe\%USERNAME%-attach",
    ] {
        let registry = format!("{WINDOWS_ROW}socket = '{pipe}'\n");
        let fixture =
            Fixture::windows_host(&registry, Path::new("/nonexistent"), RemoteDeck::Current);
        let output = fixture.run("sandbox");
        let text = output_text(&output);
        assert_ne!(output.status.code(), Some(0), "{pipe}\n{text}");
        assert!(text.contains("its socket is"), "{pipe}\n{text}");
        assert_eq!(
            fixture.ssh_commands(),
            Vec::<Vec<String>>::new(),
            "ssh ran for a row refused as unusable: {pipe}\n{text}"
        );
        assert_eq!(fixture.registry(), registry, "{pipe}");
    }
}

/// A deck recorded as a Linux host with the socket a Unix daemon attached on
/// there: the row an older writer leaves when it moves a tested Unix deck's
/// row to a host that is Windows.
const STALE_UNIX_ROW_WITH_SOCKET: &str = "# Decks this machine reaches.\n[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"fixture.invalid\"\nport = 22\nversion = \"0.1.0\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"linux-amd64\"\nsocket = \"/home/deck/.local/state/dot-agent-deck/attach.sock\"\nnote_from_a_newer_build = \"kept\"\n";

/// Scenario: Register a deck recorded as a Linux host with the socket its Unix daemon used (`platform = "linux-amd64"`, a recorded `socket`, a comment above the row) whose host is really a cmd.exe Windows host with a running sandbox daemon. The ssh tunnel to the old socket comes up, but the host refuses every connection through it; the platform probe then finds Windows, and remote test retries over `daemon proxy-stdio` without the stale socket: it reports Reachable, exits 0, rewrites the row's platform to `windows-amd64` and drops its Unix socket, keeping the other keys and the comment.
#[spec("remote/test/014")]
#[test]
fn remote_test_014_a_stale_unix_tag_with_a_socket_on_a_windows_host_is_relearned() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::windows_host_with(
        STALE_UNIX_ROW_WITH_SOCKET,
        &WindowsHost {
            forward_then_reject: true,
            ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
        },
    );
    let before_row = sandbox_row(&fixture);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert!(
        text.contains("Recorded that sandbox is a Windows host."),
        "the platform was not relearned after the forwarded socket refused the Hello\n{text}"
    );
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");

    let commands = fixture.ssh_commands();
    let position = |what: &str| {
        commands
            .iter()
            .position(|argv| remote_command(argv).contains(what))
    };
    let windows_probe = position("%OS%")
        .unwrap_or_else(|| panic!("the Windows platform probe never ran: {commands:?}\n{text}"));
    let proxy = position("daemon proxy-stdio")
        .unwrap_or_else(|| panic!("proxy-stdio never ran: {commands:?}\n{text}"));
    assert!(
        windows_probe < proxy,
        "proxy-stdio ran before the probe that found Windows: {commands:?}"
    );
    assert!(
        !remote_command(&commands[proxy]).contains("attach.sock"),
        "the Windows proxy was pointed at the stale Unix socket: {:?}",
        commands[proxy]
    );

    let registry = fixture.registry();
    let row = sandbox_row(&fixture);
    assert_eq!(
        row["platform"].as_str(),
        Some("windows-amd64"),
        "the probed platform did not replace the stale one:\n{registry}"
    );
    assert!(
        row.get("socket").is_none(),
        "the old Unix host's socket was kept:\n{registry}"
    );
    assert_row_kept(&before_row, &row, &["platform", "socket"], &registry);
    fixture.assert_ssh_reaped();
}

/// Where `remote/test/015`'s host has the deck: installed straight to a
/// folder on its `Path`, not by Scoop, so Scoop's shim is not there.
const DIRECT_INSTALL: &str = r"C:\Tools\dot-agent-deck\dot-agent-deck.exe";

/// The remote commands the stand-in was sent, leaving out `ssh -G`, which
/// reaches no host.
fn sent_commands(fixture: &Fixture) -> Vec<String> {
    fixture
        .ssh_commands()
        .iter()
        .filter(|argv| !argv.iter().any(|arg| arg == "-G"))
        .map(|argv| remote_command(argv).to_string())
        .collect()
}

/// Scenario: Register a deck recorded as a cmd.exe Windows host with no `windows_binary`, and separately one registered before Windows support (no `platform`), on a host whose deck is installed straight to a folder on its `Path` (not Scoop) but whose Path has no `where.exe`, with a running sandbox daemon that a by-name `dot-agent-deck` would reach. remote test runs `daemon proxy-stdio` with Scoop's default binary, the one `connect` runs for such a row, which is not there: it exits non-zero, says nothing about `connect` reaching the deck, and records no binary.
#[spec("remote/test/015")]
#[test]
fn remote_test_015_a_windows_row_whose_deck_lookup_fails_is_probed_with_connects_default() {
    let default_line = format!("\"{DEFAULT_WINDOWS_BINARY}\" daemon proxy-stdio");
    for (case, registry) in [
        ("a row tagged Windows", WINDOWS_ROW),
        ("a row relearned as Windows", LEGACY_ROW_WITH_COMMENT),
    ] {
        let daemon = common::spawn_daemon_serve(None, "0");
        let fixture = Fixture::windows_host_with(
            registry,
            &WindowsHost {
                installed: Some(DIRECT_INSTALL),
                where_unavailable: true,
                ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
            },
        );
        let output = fixture.run("sandbox");
        let text = output_text(&output);
        let sent = sent_commands(&fixture);
        assert!(
            sent.iter().any(|line| line == "where dot-agent-deck.exe"),
            "{case}: the deck was not looked up: {sent:#?}\n{text}"
        );
        let proxies: Vec<&String> = sent
            .iter()
            .filter(|line| line.contains("daemon proxy-stdio"))
            .collect();
        assert_eq!(
            proxies,
            [&default_line],
            "{case}: with no deck found, the proxy must run the binary `connect` runs for this row\n{text}"
        );
        assert_ne!(output.status.code(), Some(0), "{case}\n{text}");
        assert!(
            !text.contains("reaches it from a terminal"),
            "{case}: a test that never reached the deck `connect` runs promised `connect`\n{text}"
        );
        let row = sandbox_row(&fixture);
        assert!(
            row.get("windows_binary").is_none(),
            "{case}: a binary was recorded though none was found: {row:?}"
        );
        fixture.assert_ssh_reaped();
    }
}

/// Where `remote/test/016`'s host has the deck: on a network share, a path
/// the deck will not put on a cmd.exe line, which `remote add` refuses.
const SHARE_INSTALL: &str = r"\\fileserver\tools\dot-agent-deck.exe";

/// Scenario: Register a deck recorded as a cmd.exe Windows host with no `windows_binary`, and separately one registered before Windows support, on a host whose `where dot-agent-deck.exe` answers a network-share path, with a running sandbox daemon a by-name `dot-agent-deck` would reach. remote test refuses with the message `remote add` gives for that path, runs no `daemon proxy-stdio`, exits non-zero, says nothing about `connect` reaching the deck, and records no binary.
#[spec("remote/test/016")]
#[test]
fn remote_test_016_a_windows_rows_unusable_deck_path_is_refused_as_remote_add_refuses_it() {
    for (case, registry) in [
        ("a row tagged Windows", WINDOWS_ROW),
        ("a row relearned as Windows", LEGACY_ROW_WITH_COMMENT),
    ] {
        let daemon = common::spawn_daemon_serve(None, "0");
        let fixture = Fixture::windows_host_with(
            registry,
            &WindowsHost {
                installed: Some(SHARE_INSTALL),
                ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
            },
        );
        let output = fixture.run("sandbox");
        let text = output_text(&output);
        assert!(
            text.contains("The remote's dot-agent-deck.exe cannot be used:")
                && text.contains("is not an absolute Windows path to a `.exe`"),
            "{case}: the unusable path was not refused as `remote add` refuses it\n{text}"
        );
        let sent = sent_commands(&fixture);
        assert!(
            !sent.iter().any(|line| line.contains("daemon proxy-stdio")),
            "{case}: the proxy ran after the deck's path was refused: {sent:#?}\n{text}"
        );
        assert_ne!(output.status.code(), Some(0), "{case}\n{text}");
        assert!(
            !text.contains("reaches it from a terminal"),
            "{case}\n{text}"
        );
        let row = sandbox_row(&fixture);
        assert!(
            row.get("windows_binary").is_none(),
            "{case}: a refused path was recorded: {row:?}"
        );
        if registry == WINDOWS_ROW {
            assert_eq!(fixture.registry(), registry, "{case}");
        }
        fixture.assert_ssh_reaped();
    }
}

/// What `remote test` says when the proxy's own exit 1 reports an attach
/// endpoint the remote deck does not trust (`ProxyExit::Untrusted`).
const UNTRUSTED_WORDING: &str = "refused its own attach endpoint";

/// Scenario: Register a deck recorded as a cmd.exe Windows host with no `windows_binary`, and separately one registered before Windows support, on a host with no deck at all, no Scoop shim and no `where.exe`, so cmd.exe answers the proxy line with "The system cannot find the path specified." and exit 1. remote test exits non-zero, says nothing about `connect` reaching the deck, names Scoop's shim as the deck it could not start with how to fix that (install it with Scoop, or run `dot-agent-deck remote add` again), and does not say the deck refused its attach endpoint.
#[spec("remote/test/017")]
#[test]
fn remote_test_017_a_missing_default_deck_is_reported_as_not_started_not_as_refused() {
    for (case, registry) in [
        ("a row tagged Windows", WINDOWS_ROW),
        ("a row relearned as Windows", LEGACY_ROW_WITH_COMMENT),
    ] {
        let daemon = common::spawn_daemon_serve(None, "0");
        let fixture = Fixture::windows_host_with(
            registry,
            &WindowsHost {
                installed: None,
                where_unavailable: true,
                ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
            },
        );
        let output = fixture.run("sandbox");
        let text = output_text(&output);
        let sent = sent_commands(&fixture);
        assert!(
            sent.iter()
                .any(|line| line.contains(DEFAULT_WINDOWS_BINARY)
                    && line.contains("daemon proxy-stdio")),
            "{case}: the proxy line did not run Scoop's shim, so this is not the case under test: {sent:#?}\n{text}"
        );
        assert_ne!(output.status.code(), Some(0), "{case}\n{text}");
        assert!(
            !text.contains("reaches it from a terminal"),
            "{case}: a test whose deck never started promised `connect`\n{text}"
        );
        assert!(
            !text.contains(UNTRUSTED_WORDING),
            "{case}: cmd.exe could not start the deck, but remote test says the deck refused its attach endpoint\n{text}"
        );
        assert!(
            text.contains(r"scoop\shims\dot-agent-deck.exe"),
            "{case}: the output does not name the deck it could not start\n{text}"
        );
        let lower = text.to_lowercase();
        assert!(
            lower.contains("scoop install") || lower.contains("with scoop"),
            "{case}: the output does not say to install the deck with Scoop\n{text}"
        );
        assert!(
            text.contains("dot-agent-deck remote add"),
            "{case}: the output does not say to run `dot-agent-deck remote add` again\n{text}"
        );
        fixture.assert_ssh_reaped();
    }
}

/// Scenario: Register a deck recorded as a cmd.exe Windows host with Scoop's shim as its `windows_binary`, on a host whose deck is installed there but whose attach endpoint is a regular file, so the host's own `daemon proxy-stdio` refuses the endpoint as untrusted with exit 1. remote test still says the remote deck refused its own attach endpoint and exits non-zero: the deck's own exit 1 is not read as a deck that could not start.
#[spec("remote/test/018")]
#[test]
fn remote_test_018_the_proxys_own_untrusted_exit_still_reads_as_a_refused_endpoint() {
    let root = common::harness_tempdir().expect("untrusted-endpoint sandbox");
    let endpoint = root.path().join("attach.sock");
    fs::write(&endpoint, b"not a daemon endpoint\n").unwrap();
    let registry = format!("{WINDOWS_ROW}windows_binary = '{SCOOP_SHIM}'\n");
    let fixture = Fixture::windows_host(&registry, &endpoint, RemoteDeck::Current);
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    let sent = sent_commands(&fixture);
    assert!(
        sent.iter()
            .any(|line| line.contains(SCOOP_SHIM) && line.contains("daemon proxy-stdio")),
        "the proxy line did not run the recorded deck: {sent:#?}\n{text}"
    );
    assert_ne!(output.status.code(), Some(0), "{text}");
    assert!(
        text.contains(UNTRUSTED_WORDING),
        "the deck's own untrusted-endpoint exit no longer reads as a refused endpoint\n{text}"
    );
    assert!(!text.contains("reaches it from a terminal"), "{text}");
    fixture.assert_ssh_reaped();
}

/// Scenario: Run `remote test` for a deck whose daemon socket accepts the connection and never answers. After its 15-second wait the command reports DeckNotAnswering, says the daemon did not answer in that time and may be stuck rather than that nothing is listening, exits 1, and leaves the deck list unchanged.
#[spec("remote/test/019")]
#[test]
fn remote_test_019_a_daemon_that_never_answers_is_not_reported_as_absent() {
    let remote = common::harness_tempdir().unwrap();
    let socket = remote.path().join("stuck.sock");
    // Connections wait in the backlog: accepted by the kernel, read by no one.
    let _stuck = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let fixture = Fixture::new(&socket, false);
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        text.contains("remote test sandbox: DeckNotAnswering")
            && text.contains("did not answer within 15 seconds"),
        "{text}"
    );
    assert!(!text.contains("nothing is listening"), "{text}");
    assert_eq!(fixture.registry(), before, "the deck list changed");
    fixture.assert_ssh_reaped();
}

/// Scenario: Register a deck whose `socket` is a nondefault named pipe and whose platform nobody recorded, as somebody writes it by hand, on a cmd.exe host with a running sandbox daemon answering only on that pipe. remote test points the host's deck at that pipe, reports Reachable, exits 0, and leaves the row as it was.
#[spec("remote/test/020")]
#[test]
fn remote_test_020_a_pipe_without_a_platform_is_what_gets_tested() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let registry =
        format!("{SANDBOX_ROW}windows_binary = '{SCOOP_SHIM}'\nsocket = '{CUSTOM_ATTACH_PIPE}'\n");
    let fixture = Fixture::windows_host_with(
        &registry,
        &WindowsHost {
            attach_pipe: Some(CUSTOM_ATTACH_PIPE),
            ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
        },
    );
    let before = fixture.registry();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    fixture.assert_proxy_stdio_transport(&text);
    assert_eq!(fixture.registry(), before, "the deck list changed");
    fixture.assert_ssh_reaped();
}

/// An ssh to a Linux host that hands the deck's `daemon proxy-stdio` line to a real POSIX shell, in `dir`, as sshd does, and names its platform. It opens no tunnel and answers nothing else.
fn posix_shell_standin(dir: &Path) -> String {
    format!(
        r#"#!/bin/sh
cd '{}' || exit 1
for line; do :; done
printf '%s\n' "$line" >> ssh-lines
case "$line" in
    'uname -s -m') echo 'Linux x86_64' ;;
    *'daemon proxy-stdio'*) exec /bin/sh -c "$line" ;;
    *) exit 1 ;;
esac
"#,
        dir.display()
    )
}

/// Scenario: Register a deck whose `socket` is a named pipe and whose platform nobody recorded, on a host that is really Linux and hands each command to its POSIX shell. A pipe holding a `$(…)` or backticks is refused, naming the character, before any ssh. One holding other shell characters reaches the shell inside its quotes: remote test learns that the host is Linux and fails. No command inside a pipe's name is run.
#[spec("remote/test/021")]
#[test]
fn remote_test_021_nothing_in_a_pipe_runs_on_a_unix_host() {
    for (pipe, refused) in [
        (r"\\.\pipe\a$(touch ran)", Some("metacharacter '$'")),
        (r"\\.\pipe\a`touch ran`", Some("metacharacter '`'")),
        (r"\\.\pipe\a & touch ran; touch ran | (touch ran) 'b", None),
    ] {
        let registry = format!("{SANDBOX_ROW}socket = {}\n", toml::Value::from(pipe));
        let fixture = Fixture::unix_host(&registry, Path::new("/nonexistent"), "Linux x86_64");
        fs::write(&fixture.ssh, posix_shell_standin(fixture.root.path())).unwrap();
        let output = fixture.run("sandbox");
        let text = output_text(&output);
        let lines = fs::read_to_string(fixture.root.path().join("ssh-lines")).unwrap_or_default();
        assert!(
            !fixture.root.path().join("ran").exists(),
            "a command in the pipe's name was run: {pipe}\n{lines}\n{text}"
        );
        assert_ne!(output.status.code(), Some(0), "{pipe}\n{text}");
        if let Some(character) = refused {
            assert!(
                text.contains("a named pipe whose name holds") && text.contains(character),
                "{pipe}\n{text}"
            );
            assert_eq!(lines, "", "ssh ran for a refused row: {pipe}\n{text}");
            assert_eq!(fixture.registry(), registry, "{pipe}");
        } else {
            assert!(
                lines.contains(pipe) && lines.contains("uname -s -m"),
                "the pipe never reached the host's shell: {lines}\n{text}"
            );
            assert!(text.contains("linux-amd64"), "{lines}\n{text}");
        }
    }
}

/// Scenario: Register a remote and run remote test through an SSH stand-in that forwards to a sandbox daemon and listens on its forwarded socket only after a connect to it was refused. The command waits for it, reports Reachable, exits 0 and saves the daemon's socket, instead of saying that nothing listens on the remote machine.
#[spec("remote/test/022")]
#[test]
fn remote_test_022_a_forward_that_listens_late_is_waited_for() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let fixture = Fixture::new(&daemon.attach_socket, false).listening_late();
    let output = fixture.run("sandbox");
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    fixture.assert_recorded(&daemon.attach_socket);
    fixture.assert_ssh_reaped();
}
