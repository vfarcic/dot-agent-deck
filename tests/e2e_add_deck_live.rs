#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! Lane-2 proof of "Add a deck" (issue #2663): the real TUI starts the
//! `add a deck` briefed agent as a genuine interactive Claude Haiku, the user
//! answers its questions in the pane, and the agent registers a test host with
//! the deck's own `remote add` and checks it with `remote test`.
//!
//! The test host is a real OpenSSH `sshd` this test starts as the current user
//! on a free loopback port, with a throwaway host key and an authorized key in
//! the test's temp root. A sandbox `daemon serve` of the build under test plays
//! the deck running on that host. What keeps the host off the developer's own
//! machine state:
//!
//! - the sshd's `ForceCommand` runs every session's command under `env -i`
//!   with `HOME` and `XDG_RUNTIME_DIR` pointed at host-side directories in the
//!   temp root, `DOT_AGENT_DECK_ATTACH_SOCKET` at the sandbox daemon, and a
//!   `PATH` whose `curl` copies the build under test instead of downloading a
//!   release and whose `systemctl`, `loginctl`, `launchctl` and `sudo` refuse
//!   (and log that they were called). So nothing reaches the user's real home,
//!   service manager, running daemon or the network. This matters beyond
//!   tidiness: the sshd runs as the developer's own uid, so a `daemon install`
//!   that reached the real user manager would install a service for the
//!   developer's real account. The user's answer tells the agent to leave out
//!   `--service`, and the test asserts that no service manager was called;
//! - the pane's `PATH` starts with an `ssh` that runs the real client with the
//!   test key, a pre-seeded `known_hosts` and no agent forced through `-o`,
//!   because OpenSSH reads `~/.ssh` from the password database, not from
//!   `$HOME`, and would otherwise use the user's real files. `-o` rather than
//!   only `-F`, because `remote test` passes its own `-F` (which wins over an
//!   earlier one) while an `-o` value wins over any config file. `remote test`
//!   takes the same `ssh` through `DOT_AGENT_DECK_E2E_SSH_PROGRAM`, since it
//!   resolves ssh from a fixed list rather than `PATH`.
//!
//! The sshd is stopped by its own pid, and the sandbox daemon by its own
//! process group, when the test ends.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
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
/// by this test: the sshd is stopped by its pid on drop, the daemon by its
/// process group ([`DaemonProc`]'s drop).
struct TestHost {
    child: Child,
    port: u16,
    user: String,
    /// The host side's HOME, where `remote add` installs the deck.
    home: PathBuf,
    /// Every command a session ran on the host, one per line.
    commands: PathBuf,
    /// Every call to a refused service-manager stub on the host.
    refused: PathBuf,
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

        // Every session runs its command with the host side's own HOME, PATH
        // and deck endpoints, so the deck installed there touches none of
        // this user's real files, service manager or running daemon.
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
                "#!/bin/sh\nprintf '%s\\n' \"$SSH_ORIGINAL_COMMAND\" >> {log}\ncd {home} || exit 1\nset -- env -i {env} USER=\"$USER\" LOGNAME=\"$USER\" SHELL=/bin/sh LANG=C.UTF-8 DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS=300 /bin/sh\nif [ -n \"$SSH_ORIGINAL_COMMAND\" ]; then exec \"$@\" -c \"$SSH_ORIGINAL_COMMAND\"; fi\nexec \"$@\"\n",
                log = quoted(&commands),
                home = quoted(&home),
                env = assignments.join(" "),
            ),
        );

        let known_hosts = root.join("known_hosts");
        let ssh_config = root.join("ssh_config");
        let log = root.join("sshd.log");
        let sshd_config = root.join("sshd_config");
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
            // on this test's third lane-2 run). Remote forwards stay off.
            // ForceCommand does not apply to the tunnel, which opens no
            // session.
            fs::write(
                &sshd_config,
                format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {host_key}\nPidFile {pid}\nAuthorizedKeysFile {keys}\nPubkeyAuthentication yes\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nUsePAM no\nStrictModes no\nAllowUsers {user}\nForceCommand {wrapper}\nAllowTcpForwarding local\nAllowStreamLocalForwarding local\nPermitListen none\nAllowAgentForwarding no\nX11Forwarding no\nPermitTunnel no\nPermitUserEnvironment no\nPrintMotd no\nLogLevel VERBOSE\n",
                    host_key = host_key.display(),
                    pid = root.join("sshd.pid").display(),
                    keys = root.join("authorized_keys").display(),
                    wrapper = wrapper.display(),
                ),
            )
            .unwrap();
            let child = Command::new(sshd_binary().unwrap())
                .arg("-D")
                .arg("-e")
                .arg("-f")
                .arg(&sshd_config)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(fs::File::create(&log).unwrap())
                .spawn()
                .expect("start the test host's sshd");
            let child = RefCell::new(child);
            let exited = || child.borrow_mut().try_wait().ok().flatten().is_some();
            common::wait_until(Duration::from_secs(15), || {
                exited() || fs::read_to_string(&log).is_ok_and(|l| l.contains("Server listening"))
            });
            let listening =
                fs::read_to_string(&log).is_ok_and(|l| l.contains("Server listening")) && !exited();
            let mut child = child.into_inner();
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
                    child,
                    port,
                    user,
                    home,
                    commands,
                    refused,
                    client_ssh,
                    client_bin,
                    log,
                    daemon,
                    _dir: dir,
                };
                host.assert_reachable();
                return host;
            }
            let _ = child.kill();
            let _ = child.wait();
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
}

impl Drop for TestHost {
    fn drop(&mut self) {
        // By this sshd's own pid only, never a pattern another sshd could match.
        // The sandbox daemon goes with its `DaemonProc` field, by its own
        // process group.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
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

/// The add-deck pane the dialog started: its agent id and pane identity.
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
        "=== agent pane ===\n{}\n=== deck grid ===\n{}\n=== remote list ===\n{}\n=== remotes row ===\n{:?}\n=== host commands ===\n{}\n=== refused service-manager calls ===\n{}\n=== sshd log ===\n{}",
        common::pane_search_key_on(deck.attach_socket_path(), agent),
        deck.snapshot_grid(),
        remote_list(deck),
        fs::read_to_string(deck.home_dir().join(".config/dot-agent-deck/remotes.toml"))
            .unwrap_or_default(),
        host.commands(),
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

/// Scenario: Start a real sshd as a throwaway test host with a sandbox deck daemon behind it, open New Agent in the real TUI, pick the `add a deck` mode and start interactive Claude Haiku. Once Haiku has read the briefing and asked for the machine, type the address, port, login and a unique deck name into its pane, asking for no service.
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

    let cwd = deck.workdir().to_path_buf();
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

    // New Agent → the add a deck mode, as `prompt/new-pane/021` reaches it:
    // the Mode field is focused when the dialog opens and right saturates at
    // the last built-in mode.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    deck.send_keys(b"\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C\x1b[C");
    deck.wait_for_string("[add a deck]");
    deck.send_keys(b"\r\r");
    deck.send_keys(&[0x7f; 128]);
    // The briefing spells the deck by the running deck's own path (the
    // contained link under test), so the allow rule names that path as well as
    // the bare word; anything else still stops at Claude's permission prompt.
    // `AskUserQuestion` is withheld so Haiku asks in the conversation, as the
    // briefing says, and the user's typed answer lands in its prompt: with the
    // tool, Haiku asked through a multi-step choice form instead (seen on this
    // test's second lane-2 run), which typed text cannot answer reliably.
    deck.send_keys(
        format!(
            "claude --model {HAIKU_MODEL} --disallowedTools AskUserQuestion --allowedTools 'Bash({deck_bin}:*)' 'Bash(dot-agent-deck:*)' 'Bash(ssh:*)' Read",
            deck_bin = common::contained_deck_binary().display(),
        )
        .as_bytes(),
    );
    deck.send_keys(b"\r");

    assert!(
        common::wait_until(AGENT_WAIT, || add_deck_agent(&deck).is_some()),
        "the dialog must start an add-deck agent; grid:\n{}",
        deck.snapshot_grid()
    );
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

    // The sandbox held: no `--service`, so no `daemon install` ran on the host,
    // and nothing on the host ever reached for a service manager or sudo.
    let commands = host.commands();
    assert!(
        !commands.contains("daemon install"),
        "the user asked for no service, so remote add must not run daemon install on the host:\n{commands}"
    );
    assert_eq!(
        host.refused_calls(),
        "",
        "nothing on the test host may call systemctl, loginctl, launchctl or sudo"
    );
}
