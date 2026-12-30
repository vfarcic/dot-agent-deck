#![cfg(all(feature = "e2e", unix))]

//! Lane-1 CLI coverage for a Windows host's command lines (PRD #164, item 4):
//! `remote add`, `remote doctor` and `connect` against an ssh stand-in whose
//! remote shell answers as cmd.exe (or PowerShell) on a Windows OpenSSH server.
//!
//! The stand-in (`tests/support/windows_host.rs`) runs each line the way
//! the server does (`cmd.exe /c "<line>"`) and records it, so a case asserts both that the host ran it
//! and the exact line the deck sent.

dot_agent_deck_test_harness::link!();

#[path = "support/windows_host.rs"]
mod windows_host;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use spec::spec;
use windows_host::{
    DEFAULT_WINDOWS_BINARY, HOST_DECK_VERSION, RemoteDeck, SCOOP_SHIM, Shell, WindowsHost,
};

/// How long [`Host::assert_ssh_reaped`] waits for every stand-in to be gone.
const REAP_WAIT: Duration = Duration::from_secs(5);

/// A deck recorded as a Windows host with no binary, as 3a's `remote test`
/// left one: `connect` runs Scoop's shim by default.
const WINDOWS_ROW: &str = "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"deck@fixture.invalid\"\nport = 22\nversion = \"1.2.3\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"windows-amd64\"\n";

/// A deck `remote add` registered on a Windows host, with the binary it found.
const WINDOWS_ROW_WITH_BINARY: &str = "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"deck@fixture.invalid\"\nport = 22\nversion = \"1.2.3\"\nadded_at = \"2026-12-05T00:00:00Z\"\nplatform = \"windows-amd64\"\nwindows_binary = 'C:\\Users\\deck\\scoop\\shims\\dot-agent-deck.exe'\n";

/// The checks `remote doctor` skips on a Windows host: forwarding and the
/// remote `sshd -T` policy, which the proxy-stdio transport does not use.
/// `ForwardAgent` is not one of them (SEC-4): an ssh session such as
/// `connect`'s forwards the agent whenever the user's config asks.
const SKIPPED_ON_WINDOWS: &[&str] = &[
    "RemoteForward",
    "DynamicForward",
    "ExitOnForwardFailure",
    "AllowTcpForwarding",
    "ClientAliveInterval",
    "ForwardBound",
];

/// The checks `remote doctor` still runs on a Windows host.
const RUN_ON_WINDOWS: &[&str] = &["HostReachable", "RemoteBinary", "ProtocolCompatible"];

/// `"<binary>" <args>`, as the deck must send it to a Windows host. Nothing
/// goes around it: the host's ssh server adds the quotes `cmd /c` strips.
fn deck_line(binary: &str, args: &str) -> String {
    format!("\"{binary}\" {args}")
}

struct Host {
    root: tempfile::TempDir,
    remotes: PathBuf,
    ssh: PathBuf,
    pid_log: PathBuf,
    command_log: PathBuf,
}

impl Host {
    /// A sandbox whose `ssh` (on `PATH`, and as the e2e ssh override) is
    /// `host`, with `registry` as its deck list, or none.
    fn new(registry: Option<&str>, host: &WindowsHost) -> Self {
        let root = common::harness_tempdir().expect("windows-host sandbox");
        let remotes = root.path().join(".config/dot-agent-deck/remotes.toml");
        fs::create_dir_all(remotes.parent().unwrap()).unwrap();
        if let Some(registry) = registry {
            fs::write(&remotes, registry).unwrap();
        }
        fs::create_dir_all(root.path().join("home")).unwrap();
        fs::create_dir_all(root.path().join("bin")).unwrap();
        let ssh = root.path().join("bin/ssh");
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

    /// Run `dot-agent-deck <args>` with no terminal, every path of its own in
    /// the sandbox.
    fn deck(&self, args: &[&str]) -> Output {
        let root = self.root.path();
        Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .args(args)
            .env_clear()
            .env("HOME", root.join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.ssh.parent().unwrap().display()),
            )
            .env("DOT_AGENT_DECK_REMOTES", &self.remotes)
            .env("DOT_AGENT_DECK_E2E_SSH_PROGRAM", &self.ssh)
            .env("DOT_AGENT_DECK_SOCKET", root.join("local-hook.sock"))
            .env(
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                root.join("local-attach.sock"),
            )
            .env("DOT_AGENT_DECK_STATE_DIR", root.join("local-state"))
            .envs(common::config_containment_env())
            .current_dir(root)
            .stdin(Stdio::null())
            .output()
            .expect("run dot-agent-deck")
    }

    /// Every command line the host was sent, in order.
    fn commands(&self) -> Vec<String> {
        windows_host::remote_commands(&self.command_log)
    }

    /// Every argv the stand-in was run with, in order.
    fn argvs(&self) -> Vec<Vec<String>> {
        windows_host::recorded_commands(&self.command_log)
    }

    fn registry(&self) -> Option<String> {
        fs::read_to_string(&self.remotes).ok()
    }

    /// The deck list's only row.
    fn only_row(&self, text: &str) -> toml::Value {
        let registry = self
            .registry()
            .unwrap_or_else(|| panic!("no deck list was written\n{text}"));
        let registry: toml::Value = toml::from_str(&registry).unwrap();
        let rows = registry["remotes"].as_array().expect("a remotes array");
        assert_eq!(rows.len(), 1, "expected one row: {rows:?}\n{text}");
        rows[0].clone()
    }

    fn assert_ssh_reaped(&self) {
        let pids = || -> Vec<i32> {
            fs::read_to_string(&self.pid_log)
                .unwrap_or_default()
                .lines()
                .map(|line| line.parse().expect("stand-in wrote its pid"))
                .collect()
        };
        assert!(
            common::wait_until(REAP_WAIT, || pids()
                .iter()
                .all(|pid| !common::process_running(*pid))),
            "the deck left its ssh stand-in running"
        );
    }

    /// Assert the host was sent `line`, and return where in the sequence.
    fn assert_sent(&self, line: &str, text: &str) -> usize {
        let commands = self.commands();
        commands
            .iter()
            .position(|sent| sent == line)
            .unwrap_or_else(|| {
                panic!("the host was never sent {line:?}; it was sent {commands:#?}\n{text}")
            })
    }

    /// Assert no line the host was sent contains any of `fragments`.
    fn assert_never_sent(&self, fragments: &[&str], text: &str) {
        let commands = self.commands();
        for sent in &commands {
            let lower = sent.to_ascii_lowercase();
            for fragment in fragments {
                assert!(
                    !lower.contains(&fragment.to_ascii_lowercase()),
                    "the host was sent {sent:?}, which contains {fragment:?}; all: {commands:#?}\n{text}"
                );
            }
        }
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

/// A socket path nothing listens at: the hosts `remote add` meets have no
/// daemon running.
fn no_daemon(host_dir: &Path) -> PathBuf {
    host_dir.join("absent-attach.sock")
}

/// Scenario: Run `remote add sandbox deck@fixture.invalid` against a Windows host whose shell is cmd.exe and whose deck Scoop installed. The deck finds the host is Windows, registers the install `where dot-agent-deck.exe` names, checks its version and installs its hooks with cmd.exe command lines, and records the row with `platform` and `windows_binary`.
#[spec("remote/setup/007")]
#[test]
fn remote_setup_007_a_windows_host_with_a_scoop_install_is_registered_in_cmd_form() {
    let scratch = common::harness_tempdir().unwrap();
    let socket = no_daemon(scratch.path());
    let host = Host::new(None, &WindowsHost::cmd(&socket, RemoteDeck::Current));
    let output = host.deck(&[
        "remote",
        "add",
        "sandbox",
        "deck@fixture.invalid",
        "--version",
        HOST_DECK_VERSION,
    ]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    assert!(text.contains("Added remote 'sandbox'"), "{text}");

    let located = host.assert_sent("where dot-agent-deck.exe", &text);
    let version = host.assert_sent(&deck_line(SCOOP_SHIM, "--version"), &text);
    let hooks = host.assert_sent(&deck_line(SCOOP_SHIM, "hooks install"), &text);
    assert!(
        located < version && version < hooks,
        "expected `where`, then the version check, then `hooks install`: {:#?}\n{text}",
        host.commands()
    );
    host.assert_never_sent(&["~/.local/bin", "PATH=", "curl"], &text);

    let row = host.only_row(&text);
    assert_eq!(row["name"].as_str(), Some("sandbox"), "{row:?}");
    assert_eq!(
        row["host"].as_str(),
        Some("deck@fixture.invalid"),
        "{row:?}"
    );
    assert_eq!(row["platform"].as_str(), Some("windows-amd64"), "{row:?}");
    assert_eq!(row["windows_binary"].as_str(), Some(SCOOP_SHIM), "{row:?}");
    assert_eq!(row["version"].as_str(), Some(HOST_DECK_VERSION), "{row:?}");
    assert!(
        row.get("binary").is_none(),
        "a Windows path went into the Unix-only `binary` key: {row:?}"
    );
    host.assert_ssh_reaped();
}

/// Scenario: Run `remote add` against a Windows host whose OpenSSH DefaultShell is PowerShell. The deck refuses it, says how to make cmd.exe the host's ssh shell, writes no deck list, and sends the host nothing after the platform probe.
#[spec("remote/setup/008")]
#[test]
fn remote_setup_008_a_powershell_host_is_refused_with_the_default_shell_remedy() {
    let scratch = common::harness_tempdir().unwrap();
    let socket = no_daemon(scratch.path());
    let host = Host::new(
        None,
        &WindowsHost {
            shell: Shell::PowerShell,
            ..WindowsHost::cmd(&socket, RemoteDeck::Current)
        },
    );
    let output = host.deck(&[
        "remote",
        "add",
        "sandbox",
        "deck@fixture.invalid",
        "--version",
        HOST_DECK_VERSION,
    ]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("DefaultShell") && stderr.contains("cmd.exe"),
        "the refusal does not say to make cmd.exe the host's DefaultShell\n{text}"
    );
    assert_eq!(host.registry(), None, "a deck list was written\n{text}");

    let commands = host.commands();
    assert!(
        commands.iter().any(|sent| sent.contains("$PSEdition")),
        "the Windows platform probe never ran: {commands:#?}\n{text}"
    );
    assert!(
        commands
            .iter()
            .all(|sent| sent == "uname -s -m" || sent.contains("$PSEdition")),
        "the host was sent more than the platform probes: {commands:#?}\n{text}"
    );
    host.assert_ssh_reaped();
}

/// Scenario: Run `remote add` against a Windows host with cmd.exe as its shell and no deck installed, so `where dot-agent-deck.exe` finds nothing. The deck refuses to install onto Windows, says installing waits for Windows releases, downloads nothing, installs no hooks and writes no deck list.
#[spec("remote/setup/009")]
#[test]
fn remote_setup_009_a_windows_host_without_a_deck_is_refused_and_nothing_downloaded() {
    let scratch = common::harness_tempdir().unwrap();
    let socket = no_daemon(scratch.path());
    let host = Host::new(
        None,
        &WindowsHost {
            installed: None,
            ..WindowsHost::cmd(&socket, RemoteDeck::Current)
        },
    );
    let output = host.deck(&[
        "remote",
        "add",
        "sandbox",
        "deck@fixture.invalid",
        "--version",
        HOST_DECK_VERSION,
    ]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(1), "{text}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("waits for Windows releases"),
        "the refusal does not say installing waits for Windows releases\n{text}"
    );
    host.assert_sent("where dot-agent-deck.exe", &text);
    host.assert_never_sent(
        &[
            "curl",
            "invoke-webrequest",
            "move ",
            "hooks install",
            "daemon install",
        ],
        &text,
    );
    assert_eq!(host.registry(), None, "a deck list was written\n{text}");
    host.assert_ssh_reaped();
}

/// The verdict and the reason on `remote doctor`'s line for `check`, which
/// reads `<VERDICT> <check> <reason>`.
fn doctor_line<'a>(text: &'a str, check: &str) -> (&'a str, &'a str) {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| line.split_whitespace().nth(1) == Some(check))
        .collect();
    assert_eq!(
        lines.len(),
        1,
        "expected one report line for {check}, found {lines:?}\n{text}"
    );
    let line = lines[0].trim_start();
    let (verdict, rest) = line.split_once(char::is_whitespace).unwrap();
    let reason = rest.trim_start().strip_prefix(check).unwrap().trim();
    (verdict, reason)
}

/// Scenario: Run `remote doctor sandbox` for a deck recorded as a Windows host, whose cmd.exe shell runs Scoop's deck and relays to a sandbox daemon, with an ssh configuration that does not forward the agent. The forwarding and `sshd -T` checks read SKIP with a reason, ForwardAgent still reads PASS, the deck's version is checked with a cmd.exe command line, the remaining checks pass, and the run exits 0.
#[spec("remote/doctor/013")]
#[test]
fn remote_doctor_013_a_windows_host_skips_the_forwarding_checks() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let host = Host::new(
        Some(WINDOWS_ROW),
        &WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current),
    );
    let before = host.registry();
    let output = host.deck(&["remote", "doctor", "sandbox"]);
    let text = output_text(&output);

    for check in SKIPPED_ON_WINDOWS {
        let (verdict, reason) = doctor_line(&text, check);
        assert!(
            verdict.eq_ignore_ascii_case("SKIP") || verdict.eq_ignore_ascii_case("SKIPPED"),
            "{check} should be skipped on a Windows host, but reads {verdict}\n{text}"
        );
        assert!(
            !reason.is_empty(),
            "{check} is skipped without a reason\n{text}"
        );
    }
    for check in RUN_ON_WINDOWS {
        let (verdict, _) = doctor_line(&text, check);
        assert_eq!(verdict, "PASS", "{check}\n{text}");
    }
    // SEC-4: the stand-in's `ssh -G` says `forwardagent no`, so the advisory
    // is read, not skipped, and finds nothing to warn about.
    let (verdict, _) = doctor_line(&text, "ForwardAgent");
    assert_eq!(
        verdict, "PASS",
        "ForwardAgent keeps its advisory on a Windows host and the config does not forward \
         the agent\n{text}"
    );
    assert_eq!(output.status.code(), Some(0), "{text}");

    host.assert_sent(&deck_line(DEFAULT_WINDOWS_BINARY, "--version"), &text);
    host.assert_never_sent(&["sshd -T", "/dev/tcp", "~/.local/bin"], &text);
    assert_eq!(
        host.registry(),
        before,
        "remote doctor changed the deck list"
    );
    host.assert_ssh_reaped();
}

/// Scenario: Run `remote doctor sandbox` for a deck recorded as a Windows host from which the deck has since been removed, so cmd.exe cannot start it. HostReachable reads PASS, RemoteBinary reads FAIL and says to install the deck with Scoop rather than to run `remote upgrade`, and the run exits 1.
#[spec("remote/doctor/014")]
#[test]
fn remote_doctor_014_a_windows_host_without_the_deck_is_still_reachable() {
    let scratch = common::harness_tempdir().unwrap();
    let socket = no_daemon(scratch.path());
    let host = Host::new(
        Some(WINDOWS_ROW_WITH_BINARY),
        &WindowsHost {
            installed: None,
            ..WindowsHost::cmd(&socket, RemoteDeck::Current)
        },
    );
    let output = host.deck(&["remote", "doctor", "sandbox"]);
    let text = output_text(&output);
    assert_eq!(doctor_line(&text, "HostReachable").0, "PASS", "{text}");
    assert_eq!(doctor_line(&text, "RemoteBinary").0, "FAIL", "{text}");
    assert!(
        text.contains("Scoop") && !text.contains("remote upgrade"),
        "{text}"
    );
    assert_eq!(output.status.code(), Some(1), "{text}");
    host.assert_ssh_reaped();
}

/// Scenario: Run `connect sandbox` with no terminal for a deck `remote add` registered on a Windows host with Scoop's binary. The deck checks that binary with a cmd.exe version line, then hands the session to `ssh -t` with the cmd.exe connect line that sets `DOT_AGENT_DECK_VIA_DAEMON=1` and runs the recorded binary, and exits with the session's 0.
#[spec("remote/connect/005")]
#[test]
fn remote_connect_005_a_windows_row_connects_with_a_cmd_line() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let host = Host::new(
        Some(WINDOWS_ROW_WITH_BINARY),
        &WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current),
    );
    let output = host.deck(&["connect", "sandbox"]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");

    let connect_line = format!("set \"DOT_AGENT_DECK_VIA_DAEMON=1\" && \"{SCOOP_SHIM}\"");
    let version = host.assert_sent(&deck_line(SCOOP_SHIM, "--version"), &text);
    let session = host.assert_sent(&connect_line, &text);
    assert!(
        version < session,
        "the binary was not checked before the session: {:#?}\n{text}",
        host.commands()
    );
    let session_argv = host
        .argvs()
        .into_iter()
        .filter(|argv| !argv.iter().any(|arg| arg == "-G"))
        .nth(session)
        .unwrap();
    assert!(
        session_argv.iter().any(|arg| arg == "-t"),
        "the session was not given a terminal: {session_argv:?}\n{text}"
    );
    host.assert_never_sent(&["~/.local/bin", "env DOT_AGENT_DECK"], &text);
    host.assert_ssh_reaped();
}

/// A deck registered before PRD #164 (no `platform`), on what is really a
/// Windows host.
const UNTAGGED_ROW: &str = "[[remotes]]\nname = \"sandbox\"\ntype = \"ssh\"\nhost = \"deck@fixture.invalid\"\nport = 22\nversion = \"1.2.3\"\nadded_at = \"2026-12-05T00:00:00Z\"\n";

/// Where `remote/connect/006`'s host has the deck: installed straight to a
/// folder on its `Path`, not by Scoop.
const DIRECT_INSTALL: &str = r"C:\Tools\dot-agent-deck\dot-agent-deck.exe";

/// Scenario: Register a deck the way a build before Windows support did (no `platform`) on a cmd.exe Windows host whose deck is installed straight to a folder on its `Path`, not by Scoop, with a running sandbox daemon. `remote test sandbox` learns the host is Windows, asks it `where dot-agent-deck.exe`, and records that binary in the row as `windows_binary` beside the platform. `connect sandbox` then checks that same binary's version and hands the session to it, and exits 0.
#[spec("remote/connect/006")]
#[test]
fn remote_connect_006_a_learned_windows_row_connects_to_the_deck_remote_test_found() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let host = Host::new(
        Some(UNTAGGED_ROW),
        &WindowsHost {
            installed: Some(DIRECT_INSTALL),
            ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
        },
    );
    let tested = host.deck(&["remote", "test", "sandbox"]);
    let text = output_text(&tested);
    assert_eq!(tested.status.code(), Some(0), "{text}");
    assert!(
        text.contains("Recorded that sandbox is a Windows host."),
        "{text}"
    );
    host.assert_sent("where dot-agent-deck.exe", &text);
    let row = host.only_row(&text);
    assert_eq!(row["platform"].as_str(), Some("windows-amd64"), "{row:?}");
    assert_eq!(
        row.get("windows_binary").and_then(|binary| binary.as_str()),
        Some(DIRECT_INSTALL),
        "remote test did not record the deck it found on the host: {row:?}\n{text}"
    );

    let connected = host.deck(&["connect", "sandbox"]);
    let text = output_text(&connected);
    assert_eq!(connected.status.code(), Some(0), "{text}");
    let version = host.assert_sent(&deck_line(DIRECT_INSTALL, "--version"), &text);
    let session = host.assert_sent(
        &format!("set \"DOT_AGENT_DECK_VIA_DAEMON=1\" && \"{DIRECT_INSTALL}\""),
        &text,
    );
    assert!(version < session, "{:#?}\n{text}", host.commands());
    host.assert_never_sent(&["scoop"], &text);
    host.assert_ssh_reaped();
}

/// Scenario: Register a deck already recorded as a Windows host but with no `windows_binary`, on a cmd.exe host whose deck is installed straight to a folder on its `Path`, not by Scoop, with a running sandbox daemon. `remote test sandbox` asks the host `where dot-agent-deck.exe`, runs `daemon proxy-stdio` with the binary it found, reports Reachable and records that binary as `windows_binary`. `connect sandbox` then checks that same binary's version and hands the session to it, and exits 0.
#[spec("remote/connect/007")]
#[test]
fn remote_connect_007_a_windows_row_without_a_binary_connects_to_the_deck_remote_test_found() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let host = Host::new(
        Some(WINDOWS_ROW),
        &WindowsHost {
            installed: Some(DIRECT_INSTALL),
            ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
        },
    );
    let before: toml::Value = toml::from_str(WINDOWS_ROW).unwrap();
    let before = before["remotes"][0].clone();

    let tested = host.deck(&["remote", "test", "sandbox"]);
    let text = output_text(&tested);
    assert_eq!(tested.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    let located = host.assert_sent("where dot-agent-deck.exe", &text);
    let proxy = host.assert_sent(&deck_line(DIRECT_INSTALL, "daemon proxy-stdio"), &text);
    assert!(
        located < proxy,
        "the proxy ran before `where` found the deck: {:#?}\n{text}",
        host.commands()
    );
    let row = host.only_row(&text);
    assert_eq!(
        row.get("windows_binary").and_then(|binary| binary.as_str()),
        Some(DIRECT_INSTALL),
        "remote test did not record the deck it found on the host: {row:?}\n{text}"
    );
    for (key, value) in before.as_table().unwrap() {
        assert_eq!(row.get(key), Some(value), "key `{key}` changed: {row:?}");
    }
    assert!(
        row.get("socket").is_none(),
        "a socket was recorded for a deck reached over proxy-stdio: {row:?}"
    );

    let connected = host.deck(&["connect", "sandbox"]);
    let text = output_text(&connected);
    assert_eq!(connected.status.code(), Some(0), "{text}");
    let version = host.assert_sent(&deck_line(DIRECT_INSTALL, "--version"), &text);
    let session = host.assert_sent(
        &format!("set \"DOT_AGENT_DECK_VIA_DAEMON=1\" && \"{DIRECT_INSTALL}\""),
        &text,
    );
    assert!(version < session, "{:#?}\n{text}", host.commands());
    host.assert_never_sent(&["scoop"], &text);
    host.assert_ssh_reaped();
}

/// Scenario: Run `remote add` against a cmd.exe Windows host that has only the desktop app, in a folder with a space that is on no `Path`, with a running sandbox daemon. `where dot-agent-deck.exe` finds nothing, so the deck asks Windows where the app's installer put it, and registers, version-checks and installs hooks with the deck in that folder. `remote test` of a row that records no deck finds the same one and reports Reachable.
#[spec("remote/setup/011")]
#[test]
fn remote_setup_011_a_windows_host_with_only_the_desktop_app_is_registered() {
    const APP: &str = r"D:\My Tools\DOT Deck";
    const APP_DECK: &str = r"D:\My Tools\DOT Deck\dot-agent-deck.exe";
    let daemon = common::spawn_daemon_serve(None, "0");
    let app_only = || WindowsHost {
        installed: None,
        app: Some(APP),
        ..WindowsHost::cmd(&daemon.attach_socket, RemoteDeck::Current)
    };

    let host = Host::new(None, &app_only());
    let output = host.deck(&[
        "remote",
        "add",
        "sandbox",
        "deck@fixture.invalid",
        "--version",
        HOST_DECK_VERSION,
    ]);
    let text = output_text(&output);
    assert_eq!(output.status.code(), Some(0), "{text}");
    host.assert_sent("where dot-agent-deck.exe", &text);
    host.assert_sent(&deck_line(APP_DECK, "--version"), &text);
    host.assert_sent(&deck_line(APP_DECK, "hooks install"), &text);
    let row = host.only_row(&text);
    assert_eq!(row["windows_binary"].as_str(), Some(APP_DECK), "{row:?}");
    host.assert_ssh_reaped();

    let host = Host::new(Some(WINDOWS_ROW), &app_only());
    let tested = host.deck(&["remote", "test", "sandbox"]);
    let text = output_text(&tested);
    assert_eq!(tested.status.code(), Some(0), "{text}");
    assert!(text.contains("remote test sandbox: Reachable"), "{text}");
    host.assert_sent(&deck_line(APP_DECK, "daemon proxy-stdio"), &text);
    let row = host.only_row(&text);
    assert_eq!(
        row.get("windows_binary").and_then(|binary| binary.as_str()),
        Some(APP_DECK),
        "{row:?}\n{text}"
    );
    host.assert_ssh_reaped();
}
