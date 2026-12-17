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

/// Which deck the Windows-host stand-in has installed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteDeck {
    /// This build, so `daemon proxy-stdio` relays to the sandbox daemon.
    Current,
    /// A release from before `daemon proxy-stdio`: clap refuses the subcommand.
    Old,
}

/// The remote command in an ssh argv: its last argument.
fn remote_command(argv: &[String]) -> &str {
    argv.last().map(String::as_str).unwrap_or_default()
}

// A Windows host whose OpenSSH server runs commands in cmd.exe (PRD #164).
//
// - `uname -s -m` is not a command there, so it fails the way cmd.exe fails.
// - The Windows probe `echo %OS%:%PROCESSOR_ARCHITECTURE%:$PSEdition:` is
//   answered as cmd.exe expands it: `%…%` replaced, `$PSEdition` left alone.
// - `… daemon proxy-stdio` execs this build's binary with the remote host's
//   endpoint pointed at REMOTE_SOCKET, so the relay runs for real; a Unix
//   proxy-stdio stands in for the Windows one. With OLD_DECK, the deck is a
//   release without the subcommand and answers as clap does.
// - `-L` (a forwarded Unix socket) fails, as nothing on a Windows host listens
//   at a Unix socket path.
// - Anything else is not a command cmd.exe knows.
//
// Every argv is recorded to COMMAND_LOG so a case can assert which transport
// `remote test` chose. The stand-in is the `remote test` process's child (and
// `exec` keeps its pid), so that process reaps it.
const WINDOWS_HOST_STANDIN: &str = r#"#!/usr/bin/python3
import json, os, sys

with open(PID_LOG, 'a') as log:
    log.write(str(os.getpid()) + '\n')
args = sys.argv[1:]
with open(COMMAND_LOG, 'a') as log:
    log.write(json.dumps(args) + '\n')

def not_recognized(command):
    words = command.strip().split()
    word = words[0] if words else command
    sys.stderr.write("'" + word + "' is not recognized as an internal or external command,\r\noperable program or batch file.\r\n")
    sys.exit(1)

if '-L' in args:
    sys.stderr.write('Could not request local forwarding.\r\n')
    sys.exit(255)

command = args[-1] if args else ''
if 'daemon proxy-stdio' in command:
    if OLD_DECK:
        sys.stderr.write("error: unrecognized subcommand 'proxy-stdio'\n\nUsage: dot-agent-deck.exe daemon <COMMAND>\n\nFor more information, try '--help'.\n")
        sys.exit(2)
    env = dict(os.environ)
    env['DOT_AGENT_DECK_ATTACH_SOCKET'] = REMOTE_SOCKET
    env['DOT_AGENT_DECK_SOCKET'] = REMOTE_HOOK_SOCKET
    os.execve(DECK_BIN, [DECK_BIN, 'daemon', 'proxy-stdio'], env)
if '%OS%' in command:
    sys.stdout.write('Windows_NT:AMD64:$PSEdition:\r\n')
    sys.exit(0)
not_recognized(command)
"#;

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
        fs::write(&remotes, SANDBOX_ROW).unwrap();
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
        let command_log = root.path().join("ssh-commands");
        Self {
            root,
            remotes,
            ssh,
            pid_log,
            command_log,
        }
    }

    /// A fixture whose ssh is the [`WINDOWS_HOST_STANDIN`]: a Windows host
    /// whose shell is cmd.exe, whose deck relays to `remote_socket` through
    /// this build's `daemon proxy-stdio` (or, with [`RemoteDeck::Old`], is a
    /// release without that subcommand). `registry` is the deck list's text.
    fn windows_host(registry: &str, remote_socket: &Path, deck: RemoteDeck) -> Self {
        let root = common::harness_tempdir().expect("windows-host fixture");
        let remotes = root.path().join(".config/dot-agent-deck/remotes.toml");
        fs::create_dir_all(remotes.parent().unwrap()).unwrap();
        fs::write(&remotes, registry).unwrap();
        let ssh = root.path().join("ssh-windows-host");
        let pid_log = root.path().join("ssh-pids");
        let command_log = root.path().join("ssh-commands");
        let hook_socket = remote_socket.with_file_name("hook.sock");
        let definitions = format!(
            "PID_LOG = {}\nCOMMAND_LOG = {}\nREMOTE_SOCKET = {}\nREMOTE_HOOK_SOCKET = {}\nDECK_BIN = {}\nOLD_DECK = {}\n",
            serde_json::to_string(&pid_log).unwrap(),
            serde_json::to_string(&command_log).unwrap(),
            serde_json::to_string(remote_socket).unwrap(),
            serde_json::to_string(&hook_socket).unwrap(),
            serde_json::to_string(env!("CARGO_BIN_EXE_dot-agent-deck")).unwrap(),
            if deck == RemoteDeck::Old {
                "True"
            } else {
                "False"
            },
        );
        let script = WINDOWS_HOST_STANDIN.replacen(
            "import json, os, sys\n",
            &format!("import json, os, sys\n{definitions}"),
            1,
        );
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            root,
            remotes,
            ssh,
            pid_log,
            command_log,
        }
    }

    /// Every argv the stand-in was run with, in order.
    fn ssh_commands(&self) -> Vec<Vec<String>> {
        fs::read_to_string(&self.command_log)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).expect("stand-in wrote its argv as JSON"))
            .collect()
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

/// Scenario: Register a deck recorded as a Windows host (`platform = "windows-amd64"`) and run remote test through an ssh stand-in that plays a cmd.exe host whose deck relays to a sandbox daemon. The test runs `daemon proxy-stdio` on the host instead of opening an ssh tunnel, reports Reachable, exits 0, says `dot-agent-deck connect` reaches the deck while the desktop app cannot reach a Windows deck yet, and records no socket.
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
        text.contains("the desktop app cannot reach a Windows deck yet (#2829)"),
        "{text}"
    );
    assert!(
        !text.contains("is on the desktop app's Dashboard"),
        "a Windows deck was promised on the desktop app's Dashboard\n{text}"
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
        text.contains("the desktop app cannot reach a Windows deck yet (#2829)"),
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
