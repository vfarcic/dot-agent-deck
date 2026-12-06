#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Lane-2 proof of "Add a deck" (issue #2663): `dot-agent-deck remote setup`
//! starts the `add a deck` briefed agent as a genuine interactive Claude Haiku
//! on the daemon the real TUI is attached to, the user opens its card in the
//! TUI and answers its questions in the pane, and the agent registers a test
//! host with the deck's own `remote add` and checks it with `remote test`.
//!
//! The test host is a real OpenSSH `sshd` this test starts as the current user
//! on a free loopback port, with a throwaway host key and an authorized key in
//! the test's temp root. A sandbox `daemon serve` of the build under test plays
//! the deck running on that host.
//!
//! **What this guarantees, and what it does not.** The deck's own CLI calls
//! on the host (`remote add`'s install probe, download, hook install and,
//! with `--service`, its service-manager calls) are pointed at fixtures. This
//! is NOT a sandbox against arbitrary commands: the sshd runs as the
//! developer's own uid with the developer's filesystem, and the real agent is
//! allowed `Bash(ssh:*)`, so a command it chose to run with an absolute path
//! (`/usr/bin/systemctl`), or with its own `XDG_RUNTIME_DIR` or D-Bus address,
//! would reach the developer's real service manager. No OS-level isolation is
//! attempted. What the host does:
//!
//! - the sshd's `ForceCommand` runs every session's command under `env -i`
//!   with `HOME` and `XDG_RUNTIME_DIR` pointed at host-side directories in the
//!   temp root, `DOT_AGENT_DECK_ATTACH_SOCKET` at the sandbox daemon, and a
//!   `PATH` whose `curl` copies the build under test instead of downloading a
//!   release, whose `brew` has no prefix, and whose `systemctl`, `loginctl`,
//!   `launchctl` and `sudo` refuse (and log that they were called). That
//!   intercepts the deck's own calls, which name those tools without a path.
//!   It matters beyond tidiness: the sshd runs as the developer's own uid, so
//!   a `daemon install` that reached the real user manager would install a
//!   service for the developer's real account. The user's answer tells the
//!   agent to leave out `--service`, and the test asserts that no stub
//!   service manager was called;
//! - the wrapper also points the Homebrew prefixes the install probe tries by
//!   absolute path at paths that do not exist, so a Homebrew dot-agent-deck on
//!   the developer's machine is not adopted, and the test fails if the probe
//!   stops naming one or the row records a Homebrew install;
//! - forwarding is limited to local forwards to the sandbox daemon's socket
//!   (`PermitOpen`): no TCP destination, no other socket, no remote forward;
//! - the pane's `PATH` starts with an `ssh` that runs the real client with the
//!   test key, a pre-seeded `known_hosts` and no agent forced through `-o`,
//!   because OpenSSH reads `~/.ssh` from the password database, not from
//!   `$HOME`, and would otherwise use the user's real files. `-o` rather than
//!   only `-F`, because `remote test` passes its own `-F` (which wins over an
//!   earlier one) while an `-o` value wins over any config file. `remote test`
//!   takes the same `ssh` through `DOT_AGENT_DECK_E2E_SSH_PROGRAM`, since it
//!   resolves ssh from a fixed list rather than `PATH`.
//!
//! The sshd runs under a small supervisor, in a process group of its own, that
//! kills that group when the test drops it, when the test process dies after
//! the supervisor has started (`SIGKILL` included), or after the deck's
//! lifetime. That ends sshd's master process, not a session it had already
//! accepted, which ends when its client disconnects. The sandbox daemon is
//! stopped by its own process group.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{DaemonProc, EventSub, TuiDeck};
use dot_agent_deck::inbox::StateName;
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
/// Where a step waits for the agent: a model round trip on a loaded box.
/// Matches `REPORT_WAIT` in `e2e_new_agent_live.rs`.
const AGENT_WAIT: Duration = Duration::from_secs(240);
/// How long the agent gets, after the answers, to run `remote add` through.
const REGISTER_WAIT: Duration = Duration::from_secs(300);
/// How long the agent gets, after registering, to run `remote test` through.
const TEST_WAIT: Duration = Duration::from_secs(180);
/// The deck's and the sandbox daemon's lifetime: longer than nextest's
/// allowance for this test (`.config/nextest.toml`), so a slow phase fails on
/// its own wait first.
const DECK_LIFETIME_SECS: &str = "780";

fn script(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\'', "'\\''"))
}

/// The first of `candidates` that is a file, else the first `name` on `PATH`.
fn locate(name: &str, candidates: &[&str]) -> Option<PathBuf> {
    candidates
        .iter()
        .map(PathBuf::from)
        .chain(
            std::env::var_os("PATH")
                .map(|p| {
                    std::env::split_paths(&p)
                        .map(|d| d.join(name))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        )
        .find(|p| p.is_file())
}

fn sshd_binary() -> Option<PathBuf> {
    locate(
        "sshd",
        &[
            "/usr/sbin/sshd",
            "/usr/local/sbin/sshd",
            "/opt/homebrew/sbin/sshd",
        ],
    )
}

fn ssh_tool(name: &str) -> Option<PathBuf> {
    locate(
        name,
        &[
            &format!("/usr/bin/{name}"),
            &format!("/usr/local/bin/{name}"),
            &format!("/opt/homebrew/bin/{name}"),
        ],
    )
}

/// The runtime preflight: an OpenSSH server and client to build the host from.
fn check_openssh_available() -> Result<(), String> {
    if sshd_binary().is_none() {
        return Err("no OpenSSH server (sshd) to start a test host with".into());
    }
    for tool in ["ssh", "ssh-keygen"] {
        if ssh_tool(tool).is_none() {
            return Err(format!("no `{tool}` to reach the test host with"));
        }
    }
    Ok(())
}

/// The login name of this process's user: a non-root sshd accepts only it.
fn current_user() -> String {
    // SAFETY: getpwuid returns a pointer into static storage or null; it is
    // read once here, before any other call could overwrite it.
    unsafe {
        let pw = libc::getpwuid(libc::geteuid());
        assert!(!pw.is_null(), "the current user has a password entry");
        std::ffi::CStr::from_ptr((*pw).pw_name)
            .to_str()
            .expect("the login name is UTF-8")
            .to_owned()
    }
}

/// A per-run hex token, so the deck name can only reach the deck list by the
/// agent registering it.
fn unique_token() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("OS randomness for a deck name");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn keygen(path: &Path, comment: &str) {
    let status = Command::new(ssh_tool("ssh-keygen").unwrap())
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(path)
        .stdin(Stdio::null())
        .status()
        .expect("run ssh-keygen");
    assert!(status.success(), "ssh-keygen for {comment} must succeed");
}

/// A real sshd on loopback plus the deck daemon "running on" that host, owned
/// by this test: the sshd is stopped by its supervisor's process group on drop
/// ([`Sshd`]'s drop), the daemon by its own ([`DaemonProc`]'s drop).
struct TestHost {
    /// Held for its drop, which stops the server.
    _sshd: Sshd,
    port: u16,
    user: String,
    /// The host side's HOME, where `remote add` installs the deck.
    home: PathBuf,
    /// Every command a session ran on the host, one per line.
    commands: PathBuf,
    /// Every call to a refused service-manager stub on the host.
    refused: PathBuf,
    /// What the session wrapper did to each install probe: `rewritten`, and
    /// `missing <path>` for a Homebrew candidate the probe no longer names.
    probes: PathBuf,
    /// The pane's `ssh`, and the directory holding it for the deck's `PATH`.
    client_ssh: PathBuf,
    client_bin: PathBuf,
    log: PathBuf,
    /// The sandbox daemon the host's sessions advertise.
    daemon: DaemonProc,
    _dir: tempfile::TempDir,
}

impl TestHost {
    fn start() -> Self {
        common::init_test_env();
        let dir = common::harness_tempdir().expect("test host temp root");
        let root = dir.path().to_path_buf();
        let home = root.join("host-home");
        let stubs = root.join("host-bin");
        let client_bin = root.join("client-bin");
        let runtime = root.join("host-runtime");
        for d in [&home, &stubs, &client_bin, &runtime] {
            fs::create_dir_all(d).unwrap();
        }
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let user = current_user();
        let host_key = root.join("host_key");
        let client_key = root.join("client_key");
        keygen(&host_key, "dot-agent-deck e2e test host");
        keygen(&client_key, "dot-agent-deck e2e client");
        fs::copy(
            client_key.with_extension("pub"),
            root.join("authorized_keys"),
        )
        .unwrap();

        // The deck running on the host: a sandbox daemon of the build under
        // test, with its own HOME and sockets, alive for the whole test so the
        // agent's `remote test` finds it whenever it runs.
        let daemon = common::spawn_daemon_serve_with_env(
            None,
            "0",
            &[("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", DECK_LIFETIME_SECS)],
        );

        // The release the deck would download is the build under test: a
        // hard link keeps Cargo's inode intact, a copy is the fallback.
        let payload = root.join("payload");
        if fs::hard_link(common::contained_deck_binary(), &payload).is_err() {
            fs::copy(common::contained_deck_binary(), &payload).unwrap();
        }
        let commands = root.join("host-commands.log");
        let refused = root.join("host-refused.log");
        script(
            &stubs.join("curl"),
            &format!(
                "#!/bin/sh\nout=\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = -o ]; then out=$2; shift; fi\n  shift\ndone\n[ -n \"$out\" ] || {{ echo 'test host: curl only copies the build under test to -o' >&2; exit 2; }}\ncp {} \"$out\"\n",
                quoted(&payload),
            ),
        );
        for tool in ["systemctl", "loginctl", "launchctl", "sudo"] {
            script(
                &stubs.join(tool),
                &format!(
                    "#!/bin/sh\nprintf '%s %s\\n' {tool} \"$*\" >> {log}\necho 'test host: {tool} is not available on this test machine' >&2\nexit 1\n",
                    log = quoted(&refused),
                ),
            );
        }
        // `remote add`'s install probe asks `command -v brew` first: this one
        // answers it, and has no prefix, so no Homebrew on PATH is found.
        script(
            &stubs.join("brew"),
            "#!/bin/sh\necho 'test host: brew is not available on this test machine' >&2\nexit 1\n",
        );
        // ...and then tries each of Homebrew's default prefixes by absolute
        // path, which no PATH or HOME change hides: on a developer machine with
        // a Homebrew dot-agent-deck, `remote add` would adopt that real binary
        // instead of installing the build under test. The session wrapper
        // below points each of them at a path that does not exist, in the
        // probe command only, as the remote unit fixtures' `SandboxShell`
        // does, and logs that it did; a probe that no longer names one of
        // them is logged as `missing`, and the test fails on either.
        let probes = root.join("host-install-probes.log");
        let brew_rewrites: String = dot_agent_deck::remote::HOMEBREW_PREFIXES
            .iter()
            .enumerate()
            .map(|(i, prefix)| {
                let from = format!("{prefix}/bin/brew");
                let to = root.join(format!("absent-brew-{i}/bin/brew"));
                format!(
                    "  case $cmd in *{from_q}*) ;; *) printf 'missing %s\\n' {from_q} >> {log} ;; esac\n  cmd=$(printf '%s\\n' \"$cmd\" | sed -e {sed})\n",
                    from_q = quoted(Path::new(&from)),
                    log = quoted(&probes),
                    sed = quoted(Path::new(&format!(
                        "s|{}|{}|g",
                        from.replace('.', "\\."),
                        to.display()
                    ))),
                )
            })
            .collect();

        // Every session runs its command with the host side's own HOME, PATH
        // and deck endpoints, so the deck's own calls there reach the
        // fixtures above rather than this user's real files, service manager
        // or running daemon. A command naming an absolute path is not
        // intercepted (see the module comment).
        let wrapper = root.join("host-session.sh");
        let env = [
            ("HOME", home.clone()),
            (
                "PATH",
                PathBuf::from(format!("{}:/usr/bin:/bin", stubs.display())),
            ),
            ("XDG_RUNTIME_DIR", runtime.clone()),
            ("XDG_CONFIG_HOME", home.join(".config")),
            ("DOT_AGENT_DECK_ATTACH_SOCKET", daemon.attach_socket.clone()),
            ("DOT_AGENT_DECK_SOCKET", daemon.hook_socket.clone()),
            ("DOT_AGENT_DECK_STATE_DIR", root.join("host-state")),
        ];
        let assignments: Vec<String> = env
            .iter()
            .map(|(k, v)| format!("{k}={}", quoted(v)))
            .collect();
        script(
            &wrapper,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$SSH_ORIGINAL_COMMAND\" >> {log}\ncd {home} || exit 1\ncmd=$SSH_ORIGINAL_COMMAND\ncase $cmd in *'list --formula'*)\n{brew_rewrites}  printf 'rewritten\\n' >> {probes}\nesac\nset -- env -i {env} USER=\"$USER\" LOGNAME=\"$USER\" SHELL=/bin/sh LANG=C.UTF-8 DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS=300 /bin/sh\nif [ -n \"$cmd\" ]; then exec \"$@\" -c \"$cmd\"; fi\nexec \"$@\"\n",
                log = quoted(&commands),
                home = quoted(&home),
                probes = quoted(&probes),
                env = assignments.join(" "),
            ),
        );

        let known_hosts = root.join("known_hosts");
        let ssh_config = root.join("ssh_config");
        let log = root.join("sshd.log");
        let sshd_config = root.join("sshd_config");
        let supervisor = root.join("sshd-supervisor.sh");
        script(&supervisor, SSHD_SUPERVISOR);
        // The one forward the test needs: `remote test`'s tunnel to the
        // sandbox daemon's attach socket. sshd's `PermitOpen` list covers
        // Unix-socket forwards as well as TCP ones, and a bracketed path names
        // exactly one socket, so every other socket and every TCP destination
        // is refused (measured: `PermitOpen none` refuses this tunnel too).
        let tunnel = daemon.attach_socket.to_str().unwrap();
        assert!(
            !tunnel.contains([']', ' ', '\t', '\n']),
            "the sandbox daemon's socket must fit sshd's bracketed PermitOpen form: {tunnel}"
        );
        let host_pub = fs::read_to_string(host_key.with_extension("pub")).unwrap();
        let host_pub: Vec<&str> = host_pub.split_whitespace().take(2).collect();

        // A port another process takes between the probe and sshd's bind makes
        // sshd exit; try a fresh one a few times.
        for attempt in 1..=5 {
            let port = std::net::TcpListener::bind("127.0.0.1:0")
                .and_then(|l| l.local_addr())
                .expect("probe a free loopback port")
                .port();
            // `remote test`'s tunnel is a `-L` to the daemon's Unix socket,
            // which needs `AllowStreamLocalForwarding local` AND
            // `AllowTcpForwarding local`: sshd also gates a session's local
            // stream forwards on the latter, and with `no` it logs "Received
            // request to connect to path …, but the request was denied" (seen
            // on this test's third lane-2 run). `PermitOpen` then narrows
            // those local forwards to the sandbox daemon's socket alone.
            // Remote forwards stay off. ForceCommand does not apply to the
            // tunnel, which opens no session.
            fs::write(
                &sshd_config,
                format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_key}\nPidFile {pid}\nAuthorizedKeysFile {keys}\nPubkeyAuthentication yes\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nAllowUsers {user}\nForceCommand {wrapper}\nAllowTcpForwarding local\nAllowStreamLocalForwarding local\nPermitOpen [{tunnel}]:*\nPermitListen none\nAllowAgentForwarding no\nX11Forwarding no\nPermitTunnel no\nPermitUserEnvironment no\nPrintMotd no\nLogLevel VERBOSE\n",
                    host_key = host_key.display(),
                    pid = root.join("sshd.pid").display(),
                    keys = root.join("authorized_keys").display(),
                    wrapper = wrapper.display(),
                ),
            )
            .unwrap();
            let sshd = Sshd::spawn(&supervisor, &sshd_config, &log);
            let exited = RefCell::new(sshd);
            let gone = || exited.borrow_mut().exited();
            common::wait_until(Duration::from_secs(15), || {
                gone() || fs::read_to_string(&log).is_ok_and(|l| l.contains("Server listening"))
            });
            let listening =
                fs::read_to_string(&log).is_ok_and(|l| l.contains("Server listening")) && !gone();
            let sshd = exited.into_inner();
            if listening {
                fs::write(
                    &known_hosts,
                    format!("[127.0.0.1]:{port} {} {}\n", host_pub[0], host_pub[1]),
                )
                .unwrap();
                fs::write(
                    &ssh_config,
                    "Host *\n  ControlMaster no\n  ControlPath none\n  UpdateHostKeys no\n",
                )
                .unwrap();
                let client_ssh = client_bin.join("ssh");
                script(
                    &client_ssh,
                    &format!(
                        "#!/bin/sh\nexec {ssh} -F {config} -o IdentityFile={key} -o IdentitiesOnly=yes -o IdentityAgent=none -o UserKnownHostsFile={known} -o GlobalKnownHostsFile=/dev/null -o StrictHostKeyChecking=yes \"$@\"\n",
                        ssh = quoted(&ssh_tool("ssh").unwrap()),
                        config = quoted(&ssh_config),
                        key = quoted(&client_key),
                        known = quoted(&known_hosts),
                    ),
                );
                let host = Self {
                    _sshd: sshd,
                    port,
                    user,
                    home,
                    commands,
                    refused,
                    probes,
                    client_ssh,
                    client_bin,
                    log,
                    daemon,
                    _dir: dir,
                };
                host.assert_reachable();
                return host;
            }
            drop(sshd);
            eprintln!(
                "test host sshd attempt {attempt} on port {port} did not listen: {}",
                fs::read_to_string(&log).unwrap_or_default()
            );
        }
        panic!("the test host's sshd never listened");
    }

    /// The pane's `ssh` logs in to the host without a prompt, as the briefing
    /// requires before `remote add`, and lands in the host side's sandbox.
    fn assert_reachable(&self) {
        let output = Command::new(&self.client_ssh)
            .args(["-o", "BatchMode=yes", "-p", &self.port.to_string(), "--"])
            .arg(format!("{}@127.0.0.1", self.user))
            .arg("printf '%s\\n%s\\n' \"$HOME\" \"$DOT_AGENT_DECK_ATTACH_SOCKET\"")
            .stdin(Stdio::null())
            .output()
            .expect("run ssh against the test host");
        assert!(
            output.status.success(),
            "the test host must accept the test key without a prompt: {}\nsshd log:\n{}",
            String::from_utf8_lossy(&output.stderr),
            fs::read_to_string(&self.log).unwrap_or_default()
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!(
                "{}\n{}\n",
                self.home.display(),
                self.daemon.attach_socket.display()
            ),
            "a session on the test host must run in the host side's own HOME and advertise the sandbox daemon"
        );
    }

    fn commands(&self) -> String {
        fs::read_to_string(&self.commands).unwrap_or_default()
    }

    fn refused_calls(&self) -> String {
        fs::read_to_string(&self.refused).unwrap_or_default()
    }

    fn probes(&self) -> String {
        fs::read_to_string(&self.probes).unwrap_or_default()
    }
}

/// Runs the test host's sshd and bounds its life (reviews R4, R7 and R8 of
/// issue #2663).
///
/// `$1` is the most seconds the server may live; the rest is its command.
/// [`Sshd::spawn`] starts this script as the leader of its own process group,
/// and every kill in it is `kill -s KILL 0`, which signals that group: the
/// script, its two watchers and the server's master process, whatever pids
/// they have, and no process outside the group. No kill names a numeric pid,
/// so a pid the system has reused cannot be hit.
///
/// The script starts both watchers before writing the PID handshake:
/// - the lifeline: the script's stdin is a pipe whose only write end the test
///   process holds, so the watcher reads end-of-file when the test drops it or
///   the test process dies, `SIGKILL` included, and kills the group;
/// - the timer: it kills the group when the lifetime runs out.
///
/// Only then does it print the server's pid on stdout, as the handshake that
/// says both are armed, with `SIGPIPE` ignored so that a test that has
/// already gone cannot stop the script there. When the server exits by
/// itself, the script kills the group to end the watchers.
///
/// What this does not cover: the master process is the one sshd the group
/// holds. A session sshd accepted runs in a session of its own, so killing
/// the group does not end a session that was already accepted; such a session
/// ends when its client disconnects.
///
/// When [`SUPERVISOR_BARRIER_ENV`] names a FIFO, the script first blocks
/// until it reads a line from it, so a test can act before any of the above
/// runs (review R11). [`Sshd::start`] removes that variable unless a test asks
/// for the barrier, so a real sshd run never waits on it.
const SSHD_SUPERVISOR: &str = r#"#!/bin/sh
if [ -n "${DAD_SSHD_SUPERVISOR_BARRIER:-}" ]; then
  read -r _ < "$DAD_SSHD_SUPERVISOR_BARRIER"
fi
max=$1
shift
exec 3<&0 0</dev/null
"$@" >/dev/null 3<&- &
server=$!
( read -r _ <&3; kill -s KILL 0 ) >/dev/null 2>&1 &
exec 3<&-
( sleep "$max"; kill -s KILL 0 ) >/dev/null 2>&1 &
trap '' PIPE
printf '%s\n' "$server" 2>/dev/null
exec >/dev/null
wait "$server"
kill -s KILL 0
"#;

/// The variable naming the FIFO [`SSHD_SUPERVISOR`] blocks on before its
/// body; set only by a test that asks for the barrier.
const SUPERVISOR_BARRIER_ENV: &str = "DAD_SSHD_SUPERVISOR_BARRIER";

/// The test host's sshd under [`SSHD_SUPERVISOR`], held from the moment it is
/// spawned: dropping it, on any path including a panic before [`TestHost`]
/// exists, closes the lifeline, kills the supervisor's process group unless
/// the supervisor was already reaped, and reaps it.
struct Sshd {
    supervisor: Child,
    /// The write end of the supervisor's lifeline; dropping it kills the group.
    lifeline: Option<std::process::ChildStdin>,
    /// Whether the supervisor has been reaped. From then on its pid, which is
    /// its group's id, is no longer reserved for it, so nothing signals that
    /// id (review R10).
    reaped: bool,
}

impl Sshd {
    /// Start `command` under [`SSHD_SUPERVISOR`] as a new process group,
    /// without waiting for its handshake. `barrier`, when given, is a FIFO
    /// the script reads a line from before it does anything else.
    fn start(supervisor: &Path, command: &Command, stderr: Stdio, barrier: Option<&Path>) -> Child {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg(supervisor).arg(DECK_LIFETIME_SECS);
        cmd.arg(command.get_program()).args(command.get_args());
        match barrier {
            Some(fifo) => cmd.env(SUPERVISOR_BARRIER_ENV, fifo),
            None => cmd.env_remove(SUPERVISOR_BARRIER_ENV),
        };
        cmd.process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .spawn()
            .expect("start the test host's sshd supervisor")
    }

    fn spawn(supervisor: &Path, config: &Path, log: &Path) -> Self {
        let mut server = Command::new(sshd_binary().unwrap());
        server.args(["-D", "-e", "-f"]).arg(config);
        Self::supervise(supervisor, &server, log)
    }

    /// Start `server` under [`SSHD_SUPERVISOR`], with its stderr in `log`, and
    /// wait for the handshake that says both watchers are armed.
    fn supervise(supervisor: &Path, server: &Command, log: &Path) -> Self {
        let mut child = Self::start(
            supervisor,
            server,
            fs::File::create(log).unwrap().into(),
            None,
        );
        let lifeline = child.stdin.take();
        let stdout = child.stdout.take();
        let sshd = Self {
            supervisor: child,
            lifeline,
            reaped: false,
        };
        let mut first = String::new();
        if let Some(stdout) = stdout {
            use std::io::BufRead;
            let _ = std::io::BufReader::new(stdout).read_line(&mut first);
        }
        assert!(
            first.trim().parse::<libc::pid_t>().is_ok(),
            "the sshd supervisor must report the server's pid once both watchers are armed, got {first:?}"
        );
        sshd
    }

    /// Whether the server has gone: the supervisor exits right after it.
    /// Seeing the exit reaps the supervisor, which is recorded so that
    /// [`Sshd::finish`] does not signal its group id afterwards.
    fn exited(&mut self) -> bool {
        let gone = self.supervisor.try_wait().ok().flatten().is_some();
        self.reaped |= gone;
        gone
    }

    /// Close the lifeline, kill the supervisor's group if the supervisor has
    /// not been reaped, and reap it. Returns whether it signalled the group.
    ///
    /// Once the supervisor is reaped nothing here signals its id. Whatever of
    /// its group outlived it is ended by the group itself: closing the
    /// lifeline makes a surviving lifeline watcher kill its own group, and
    /// the timer does so when the lifetime runs out.
    fn finish(&mut self) -> bool {
        drop(self.lifeline.take());
        let signalled = !self.reaped;
        if signalled {
            kill_supervisor_group(&self.supervisor);
        }
        let _ = self.supervisor.wait();
        self.reaped = true;
        signalled
    }
}

/// Kill the process group `supervisor` leads. Call it only while the
/// supervisor is unreaped: no [`Child::wait`] and no [`Child::try_wait`] that
/// returned its exit status has run on it.
///
/// The group id is the supervisor's pid, and the supervisor is this process's
/// own child: until it is reaped, that pid is not reused, and the system gives
/// no new process an id that a live group still holds. So, called while the
/// supervisor is unreaped, this reaches the supervisor's group and nothing
/// else.
fn kill_supervisor_group(supervisor: &Child) {
    // SAFETY: killpg(2) on a group our own unreaped child leads; see above.
    unsafe { libc::killpg(supervisor.id() as libc::pid_t, libc::SIGKILL) };
}

impl Drop for Sshd {
    fn drop(&mut self) {
        // Closing the lifeline has the supervisor kill its own group. While
        // the supervisor is unreaped, kill the group from here as well, in
        // case the supervisor did not get there; then reap. Never a pattern
        // another sshd could match.
        self.finish();
    }
}

/// Make a FIFO at `path` for [`SSHD_SUPERVISOR`]'s barrier.
fn make_fifo(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: mkfifo(3) on a NUL-terminated path we own.
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
    assert_eq!(
        rc,
        0,
        "make the supervisor's barrier FIFO: {}",
        std::io::Error::last_os_error()
    );
}

/// Scenario: Start the sshd supervisor with `true` in place of sshd, so the
/// server exits at once and the supervisor follows it, the way a sshd that
/// fails to bind does. Poll for the exit the way the readiness loop does, then
/// end the supervisor the way dropping it does: once polling has reaped the
/// supervisor, ending it must not signal its group id, which is no longer
/// reserved.
#[test]
fn sshd_supervisor_group_is_not_signalled_after_a_failed_start_reaped_it() {
    common::init_test_env();
    let dir = common::harness_tempdir().expect("supervisor test temp root");
    let supervisor = dir.path().join("sshd-supervisor.sh");
    script(&supervisor, SSHD_SUPERVISOR);
    let server = Command::new("true");
    let sshd = RefCell::new(Sshd::supervise(
        &supervisor,
        &server,
        &dir.path().join("sshd.log"),
    ));
    assert!(
        common::wait_until(Duration::from_secs(30), || sshd.borrow_mut().exited()),
        "the supervisor must exit once its server has"
    );
    let mut sshd = sshd.into_inner();
    assert!(
        sshd.reaped,
        "seeing the supervisor's exit reaps it, and that must be recorded"
    );
    assert!(
        !sshd.finish(),
        "ending a supervisor already reaped must not signal its group id"
    );
    assert!(
        !sshd.finish(),
        "nor must a second end, which dropping it runs"
    );
}

/// Scenario: Start the sshd supervisor with a harmless `sleep 600` in place of
/// sshd, held at a barrier before its script runs, and close both of the
/// test's pipe ends to it while it is held, so they are closed before it
/// prints its handshake, the way a test killed right after the spawn leaves
/// them. Then release the barrier: the supervisor and its stand-in server must
/// both be gone within a bound, since the pipe they share as stderr reads
/// end-of-file only once every process holding it has exited.
#[test]
fn sshd_supervisor_ends_its_server_when_the_test_goes_before_the_handshake() {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    common::init_test_env();
    let dir = common::harness_tempdir().expect("supervisor test temp root");
    let supervisor = dir.path().join("sshd-supervisor.sh");
    script(&supervisor, SSHD_SUPERVISOR);
    let barrier = dir.path().join("barrier");
    make_fifo(&barrier);
    let mut server = Command::new("sleep");
    server.arg("600");
    let mut child = Sshd::start(&supervisor, &server, Stdio::piped(), Some(&barrier));
    drop(child.stdin.take());
    drop(child.stdout.take());

    // Release the barrier: a non-blocking open for writing succeeds once the
    // script has the FIFO open for reading, so this waits for that bounded.
    let release = RefCell::new(None);
    let opened = common::wait_until(Duration::from_secs(30), || {
        let fifo = fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&barrier)
            .ok();
        let ready = fifo.is_some();
        *release.borrow_mut() = fifo;
        ready
    });
    let mut release = release.into_inner();
    match release.as_mut() {
        Some(fifo) => fifo
            .write_all(b"go\n")
            .expect("release the supervisor's barrier"),
        None => kill_supervisor_group(&child),
    }
    drop(release);

    let mut stderr = child.stderr.take().expect("the supervisor's stderr");
    let closed = Arc::new(AtomicBool::new(false));
    let reader = {
        let closed = Arc::clone(&closed);
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = stderr.read_to_end(&mut sink);
            closed.store(true, Ordering::SeqCst);
        })
    };
    let gone = common::wait_until(Duration::from_secs(30), || closed.load(Ordering::SeqCst));
    if !gone {
        kill_supervisor_group(&child);
    }
    let _ = child.wait();
    let _ = reader.join();
    assert!(opened, "the supervisor must reach its barrier");
    assert!(
        gone,
        "the supervisor and its server must be gone once both of the test's pipe ends close"
    );
}

fn remote_list(deck: &TuiDeck) -> String {
    let output = deck.run_deck_cli(deck.home_dir(), &["remote", "list"]);
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}

/// The deck list's row for `name`, as the deck itself wrote it.
fn remote_row(deck: &TuiDeck, name: &str) -> Option<toml::Value> {
    let path = deck.home_dir().join(".config/dot-agent-deck/remotes.toml");
    let parsed: toml::Value = toml::from_str(&fs::read_to_string(path).ok()?).ok()?;
    parsed
        .get("remotes")?
        .as_array()?
        .iter()
        .find(|row| row.get("name").and_then(|n| n.as_str()) == Some(name))
        .cloned()
}

/// The add-deck pane `remote setup` started: its agent id and pane identity.
fn add_deck_agent(deck: &TuiDeck) -> Option<(String, String)> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| {
            serde_json::to_value(record).is_ok_and(|value| value["authoring_kind"] == "add-deck")
        })
        .and_then(|record| Some((record.id.clone(), record.pane_id_env.clone()?)))
}

fn diagnostics(deck: &TuiDeck, host: &TestHost, agent: &str) -> String {
    format!(
        "=== agent pane ===\n{}\n=== deck grid ===\n{}\n=== remote list ===\n{}\n=== remotes row ===\n{:?}\n=== host commands ===\n{}\n=== install probes ===\n{}\n=== refused service-manager calls ===\n{}\n=== sshd log ===\n{}",
        common::pane_search_key_on(deck.attach_socket_path(), agent),
        deck.snapshot_grid(),
        remote_list(deck),
        fs::read_to_string(deck.home_dir().join(".config/dot-agent-deck/remotes.toml"))
            .unwrap_or_default(),
        host.commands(),
        host.probes(),
        host.refused_calls(),
        fs::read_to_string(&host.log).unwrap_or_default(),
    )
}

/// Wait until `done` holds, answering the agent the way a user would when it
/// goes quiet first (it may stop to confirm): at most two `nudge`s. Each nudge
/// ends in a `[<label>-<n>]` tag, its `submit_claude_prompt` probe, which is
/// on screen nowhere before it is typed.
fn wait_nudging(
    deck: &TuiDeck,
    events: &EventSub,
    agent: &str,
    budget: Duration,
    nudge: &str,
    label: &str,
    done: impl Fn() -> bool,
) -> bool {
    let socket = deck.attach_socket_path().to_path_buf();
    let deadline = Instant::now() + common::load_scaled(budget);
    let mut nudges = 0;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        let quiet = common::wait_until_panes_settled(
            &socket,
            &[agent.to_string()],
            Duration::from_secs(20),
            Duration::from_secs(1),
            Duration::from_secs(30),
        );
        if quiet && !done() && nudges < 2 {
            nudges += 1;
            eprintln!("add-deck agent went quiet before {label}; nudge {nudges}");
            let probe = format!("[{label}-{nudges}]");
            deck.submit_claude_prompt(events, agent, &format!("{nudge} {probe}"), &probe);
        }
    }
}

/// Scenario: Start a real sshd as a throwaway test host with a sandbox deck daemon behind it, start the real TUI, and from a terminal run `dot-agent-deck remote setup --command` with interactive Claude Haiku; press `1` in the TUI to open the new `add a deck` card's pane. Once Haiku has read the briefing and asked for the machine, type the address, port, login and a unique deck name into its pane, asking for no service.
/// The agent runs `remote add` without `--service`, which installs the deck on the host through its download step, then `remote test`, which records the daemon's socket in the deck list and reports Reachable; no service manager is ever called on the host.
#[spec("remote/setup/003")]
#[test]
fn remote_setup_003_live_haiku_adds_a_deck_on_a_real_ssh_host() {
    skip_unless!(common::check_claude_available());
    skip_unless!(check_openssh_available());

    let host = TestHost::start();
    let name = format!("e2e-deck-{}", unique_token());

    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_imported_claude_credentials()
        .with_env(
            "PATH",
            format!(
                "{}:{}",
                host.client_bin.display(),
                common::path_with_binary_dir()
            ),
        )
        .with_env(
            "DOT_AGENT_DECK_E2E_SSH_PROGRAM",
            host.client_ssh.to_str().unwrap(),
        )
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", DECK_LIFETIME_SECS)
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    assert!(
        remote_list(&deck).contains("No remotes configured"),
        "the deck list starts empty: {}",
        remote_list(&deck)
    );

    // `remote setup` starts the agent in HOME, so that is the folder Claude
    // must already trust.
    let cwd = deck.home_dir().to_path_buf();
    let mut trust_paths = vec![cwd.to_string_lossy().into_owned()];
    if let Ok(canonical) = cwd.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !trust_paths.contains(&canonical) {
            trust_paths.push(canonical);
        }
    }
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_paths)
        .expect("seed Claude onboarding and per-folder trust");
    let events = deck.subscribe_events();

    // The briefing spells the deck by the running deck's own path (the
    // contained link under test), so the allow rule names that path as well as
    // the bare word; anything else still stops at Claude's permission prompt.
    // `AskUserQuestion` is withheld so Haiku asks in the conversation, as the
    // briefing says, and the user's typed answer lands in its prompt: with the
    // tool, Haiku asked through a multi-step choice form instead (seen on this
    // test's second lane-2 run), which typed text cannot answer reliably.
    let command = format!(
        "claude --model {HAIKU_MODEL} --disallowedTools AskUserQuestion --allowedTools 'Bash({deck_bin}:*)' 'Bash(dot-agent-deck:*)' 'Bash(ssh:*)' Read",
        deck_bin = common::contained_deck_binary().display(),
    );
    let setup = deck.run_deck_cli(deck.home_dir(), &["remote", "setup", "--command", &command]);
    let setup_out = String::from_utf8_lossy(&setup.stdout).into_owned();
    assert!(
        setup.status.success() && setup_out.contains(dot_agent_deck::remote_setup::DISPLAY_NAME),
        "remote setup must start the agent and name its card; stdout={setup_out} stderr={}",
        String::from_utf8_lossy(&setup.stderr)
    );

    assert!(
        common::wait_until(AGENT_WAIT, || add_deck_agent(&deck).is_some()),
        "remote setup must start an add-deck agent; grid:\n{}",
        deck.snapshot_grid()
    );
    // The TUI attached to this daemon shows the new card; `1` in command mode
    // opens card 1's pane for typing, as a user would.
    assert!(
        deck.wait_for_grid_string_within(
            dot_agent_deck::remote_setup::DISPLAY_NAME,
            common::load_scaled(AGENT_WAIT)
        ),
        "the TUI must show the add a deck card; grid:\n{}",
        deck.snapshot_grid()
    );
    deck.send_keys(b"1");
    let (agent, pane) = add_deck_agent(&deck).unwrap();
    assert!(
        deck.wait_for_grid_string_within("Claude Code v", common::load_scaled(AGENT_WAIT)),
        "the genuine interactive Claude UI must render in the add-deck pane; grid:\n{}",
        deck.snapshot_grid()
    );

    // The briefing reaches the agent through its inbox; wait until Haiku has
    // taken it, then until the pane is quiet, which is Haiku waiting on the
    // user after asking for the machine.
    let socket = deck.attach_socket_path().to_path_buf();
    let taken = common::wait_until(common::load_scaled(AGENT_WAIT), || {
        inbox_view::messages(&socket, &pane).iter().any(|m| {
            m.text
                .as_deref()
                .is_some_and(|t| t.contains(" remote add ") && t.contains(" remote test "))
                && m.state != StateName::Queued
        })
    });
    assert!(
        taken,
        "interactive Haiku must take the add-deck briefing from its inbox\n{}",
        diagnostics(&deck, &host, &agent)
    );
    assert!(
        common::wait_until_panes_settled(
            &socket,
            std::slice::from_ref(&agent),
            Duration::from_secs(5),
            Duration::from_secs(8),
            common::load_scaled(AGENT_WAIT),
        ),
        "Haiku must finish reading the briefing and wait for the user\n{}",
        diagnostics(&deck, &host, &agent)
    );
    let asked = common::pane_search_key_on(&socket, &agent).to_lowercase();
    assert!(
        asked.contains("address") || asked.contains("host"),
        "the briefed agent must ask for the machine before doing anything\n{}",
        diagnostics(&deck, &host, &agent)
    );

    // The deck name is the probe: unique, space-free and on screen nowhere
    // until this answer is typed.
    let answer = format!(
        "Name the deck {name}. The machine's address is 127.0.0.1 and its ssh server listens on port {port}, so pass --port {port}. Log in as {user}. ssh already logs in there without any prompt: the key and the host key are set up. I do not want the deck's daemon run as a service on that machine, so leave out --service. Nothing else is needed there. Go ahead now without asking me anything else.",
        port = host.port,
        user = host.user,
    );
    deck.submit_claude_prompt(&events, &agent, &answer, &name);

    let registered = wait_nudging(
        &deck,
        &events,
        &agent,
        REGISTER_WAIT,
        &format!("Yes, go ahead: run remote add for {name} now, without --service."),
        "remote-add",
        || remote_row(&deck, &name).is_some(),
    );
    assert!(
        registered,
        "the briefed agent must register the host with remote add, so the deck list names {name}\n{}",
        diagnostics(&deck, &host, &agent)
    );

    // The deck's own state: the row names the host and port the user gave and
    // a version, so later upgrades manage it (not `unmanaged`).
    let list = remote_list(&deck);
    let line = list
        .lines()
        .find(|line| line.split_whitespace().next() == Some(name.as_str()))
        .unwrap_or_else(|| panic!("remote list must have a row for {name}: {list}"));
    assert!(
        line.contains(&format!("{}@127.0.0.1:{}", host.user, host.port)),
        "the row must name the login, address and port the user gave: {line}"
    );
    assert!(
        !line.contains("unmanaged"),
        "a deck this agent added is installed by the deck: {line}"
    );
    // ...and on the host: the deck installed through its own download step
    // (the test host's `curl`) and set up the hooks there.
    let commands = host.commands();
    assert!(
        commands.contains("curl ") && commands.contains("hooks install"),
        "remote add must install through its download step and set up hooks on the host:\n{commands}"
    );
    assert!(
        host.home.join(".local/bin/dot-agent-deck").is_file(),
        "the deck must be installed in the host's ~/.local/bin"
    );
    // Not through a Homebrew install on the machine running the test: the
    // install probe ran with every Homebrew candidate pointed away, and the
    // row records the ~/.local/bin install rather than a Homebrew binary.
    let probes = host.probes();
    assert!(
        probes.contains("rewritten") && !probes.contains("missing"),
        "remote add's install probe must reach the host with every Homebrew prefix pointed away; a `missing` line means the probe stopped naming one:\n{probes}\nhost commands:\n{commands}"
    );
    let row = remote_row(&deck, &name).expect("the row the agent registered");
    assert_eq!(
        row.get("install").and_then(|v| v.as_str()),
        Some(dot_agent_deck::remote::INSTALL_LOCAL_BIN),
        "remote add must have installed the build under test, not adopted a Homebrew deck: {row:?}"
    );
    assert!(
        row.get("binary").is_none(),
        "a ~/.local/bin install records no other binary path: {row:?}"
    );

    // The briefing's finish: `remote test` reaches the deck's daemon on the
    // host through an ssh tunnel, reports Reachable, and records where that
    // daemon listens in the row.
    let reachable = format!("remote test {name}: Reachable");
    let expected_socket = host.daemon.attach_socket.to_str().unwrap().to_owned();
    let recorded = || {
        remote_row(&deck, &name)
            .and_then(|row| row.get("socket")?.as_str().map(str::to_owned))
            .as_deref()
            == Some(expected_socket.as_str())
    };
    let tested = wait_nudging(
        &deck,
        &events,
        &agent,
        TEST_WAIT,
        &format!("Now run remote test {name}, as the instructions say."),
        "remote-test",
        recorded,
    );
    assert!(
        tested,
        "the briefed agent must run remote test, which records the host daemon's socket {expected_socket} in the row for {name}\n{}",
        diagnostics(&deck, &host, &agent)
    );
    // A recorded socket says a daemon answered, whatever its verdict, and
    // Claude Code folds the command's output into "Ran N shell commands", so
    // the verdict line itself need not render, and how Haiku words its report
    // varies run to run. So: the deck's own event stream shows this agent ran
    // `remote test <name>` (Claude Code's tool hook, as the card shows it), and
    // the same `remote test`, run here with the deck's environment, reports
    // Reachable.
    let ran_remote_test = format!("remote test {name}");
    assert!(
        events.snapshot().iter().any(|e| {
            e.agent_id.as_deref() == Some(agent.as_str())
                && e.event_type == dot_agent_deck::event::EventType::ToolStart
                && e.tool_name.as_deref() == Some("Bash")
                && e.tool_detail
                    .as_deref()
                    .is_some_and(|d| d.contains(&ran_remote_test))
        }),
        "the deck's events must show the agent running {ran_remote_test:?}\n{}",
        diagnostics(&deck, &host, &agent)
    );
    let verdict = deck.run_deck_cli(deck.home_dir(), &["remote", "test", &name]);
    let stdout = String::from_utf8_lossy(&verdict.stdout);
    assert!(
        verdict.status.success() && stdout.contains(&reachable),
        "remote test {name} must report {reachable:?} for the deck the agent added: {stdout}{}",
        String::from_utf8_lossy(&verdict.stderr)
    );

    // No `--service`, so no `daemon install` ran on the host, and no session
    // called the stub service managers or sudo on PATH. (A call by absolute
    // path would not show here; see the module comment.)
    let commands = host.commands();
    assert!(
        !commands.contains("daemon install"),
        "the user asked for no service, so remote add must not run daemon install on the host:\n{commands}"
    );
    assert_eq!(
        host.refused_calls(),
        "",
        "no session on the test host may call the PATH's systemctl, loginctl, launchctl or sudo"
    );
}
