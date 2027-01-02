#![cfg(all(feature = "e2e", target_os = "linux"))]

//! PRD #143 — `dot-agent-deck daemon install` starts the service and does not
//! report success until the daemon it started answers where this shell looks,
//! and a second install beside that live daemon starts nothing.
//!
//! The service manager is a stand-in `systemctl` that plays systemd's part for
//! `enable --now`: it reads `ExecStart`, `Environment` and `WorkingDirectory`
//! from the unit the command just wrote and starts that `daemon serve` in the
//! background. So the daemon that answers is the one the generated unit
//! describes, while the host's own systemd user manager is never touched. The
//! write-and-enable decisions without a daemon are `tests/daemon_service.rs`;
//! the unit under a real systemd is the PRD's recorded verification.
//!
//! Issue #2861: the same stand-in answers `show` with whatever state the test
//! puts in `unit-state`, so a slow stop of the service lasts exactly as long
//! as the test wants and no real waiting is involved.

dot_agent_deck_test_harness::link!();

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::Duration;

use spec::spec;

/// systemd's part for `enable --now`. The daemon's idle shutdown is
/// overridden to a minute (the unit's own `0` comes first, and `env` keeps the
/// last value) so a daemon this test leaks by being killed exits by itself.
const SYSTEMCTL_STUB: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$STUB_DIR/systemctl.log"
case "$*" in
  *is-active*) exit 3 ;;
  *FragmentPath*) printf '%s\n' "$XDG_CONFIG_HOME/systemd/user/dot-agent-deck.service" ;;
  *ActiveState*)
    mv "$STUB_DIR/answer-late" "$STUB_DIR/answered-late" 2>/dev/null && exec sleep 60
    cat "$STUB_DIR/unit-state" 2>/dev/null ;;
  *"enable --now"*)
    unit="$XDG_CONFIG_HOME/systemd/user/dot-agent-deck.service"
    bin=$(sed -n 's/^ExecStart="\(.*\)" daemon serve$/\1/p' "$unit")
    envs=$(sed -n 's/^Environment="\(.*\)"$/\1/p' "$unit")
    [ "$(sed -n 's/^WorkingDirectory=//p' "$unit")" = "~" ] && cd "$HOME"
    env $envs DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=60 "$bin" daemon serve \
      </dev/null >>"$STUB_DIR/serve.log" 2>&1 &
    echo $! > "$STUB_DIR/serve.pid"
    ;;
esac
exit 0
"#;

/// Stops the daemon the stand-in started, by its own pid (CLAUDE.md rule
/// 12's teardown bullet), however the test ends.
struct ServeGuard(PathBuf);

impl Drop for ServeGuard {
    fn drop(&mut self) {
        let Some(pid) = std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
        else {
            return;
        };
        // SAFETY: kill(2) on the pid the stand-in recorded; errors are ignored.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
        if !common::wait_until(Duration::from_secs(10), || !common::process_running(pid)) {
            // SAFETY: as above.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }
}

fn run(root: &Path, args: &[&str]) -> Output {
    deck(root, &root.join("home/.local/bin/dot-agent-deck"))
        .args(args)
        .output()
        .expect("run the real deck binary")
}

/// `program` in the sandbox: its home, endpoints, state and stand-ins.
fn deck(root: &Path, program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .env_clear()
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", root.join("stubs").display()),
        )
        .env("DOT_AGENT_DECK_SOCKET", root.join("hook.sock"))
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", root.join("attach.sock"))
        .env("DOT_AGENT_DECK_STATE_DIR", root.join("state"))
        .env("DOT_AGENT_DECK_LOG", root.join("deck.log"))
        .env("DOT_AGENT_DECK_EXPERIMENTAL", "0")
        .env(
            dot_agent_deck::daemon_attach::DAEMON_START_TIMEOUT_ENV,
            common::daemon_start_timeout_for_launch()
                .as_millis()
                .to_string(),
        )
        .env("STUB_DIR", root.join("stubs"));
    command
}

/// An isolated home with the built deck at `~/.local/bin` and the stand-ins.
fn sandbox(root: &Path) -> PathBuf {
    let bin = root.join("home/.local/bin");
    std::fs::create_dir_all(&bin).expect("create ~/.local/bin");
    std::os::unix::fs::symlink(
        env!("CARGO_BIN_EXE_dot-agent-deck"),
        bin.join("dot-agent-deck"),
    )
    .expect("install the built deck at ~/.local/bin");
    let stubs = root.join("stubs");
    std::fs::create_dir_all(&stubs).expect("create stub dir");
    for (name, body) in [
        ("systemctl", SYSTEMCTL_STUB),
        ("loginctl", "#!/bin/sh\necho yes\n"),
    ] {
        std::fs::write(stubs.join(name), body).expect("write stub");
        std::fs::set_permissions(stubs.join(name), std::fs::Permissions::from_mode(0o755))
            .expect("chmod stub");
    }
    stubs
}

/// What the stand-in `systemctl show` says about the unit from now on: its
/// state, and the endpoint the service's daemon listens at.
fn unit_is(root: &Path, active: &str, sub: &str) {
    let stubs = root.join("stubs");
    std::fs::write(
        stubs.join("unit-state.tmp"),
        format!(
            "ActiveState={active}\nSubState={sub}\nEnvironment=DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0 \
             DOT_AGENT_DECK_SOCKET={} DOT_AGENT_DECK_ATTACH_SOCKET={}\n",
            root.join("hook.sock").display(),
            root.join("attach.sock").display()
        ),
    )
    .expect("write the unit state");
    std::fs::rename(stubs.join("unit-state.tmp"), stubs.join("unit-state"))
        .expect("publish the unit state");
}

/// Have `systemctl show` not answer the next question about the unit's state,
/// as on a starved machine: the deck gives up on that one after three seconds.
fn next_answer_is_late(root: &Path) {
    std::fs::write(root.join("stubs/answer-late"), "").expect("arm the late answer");
}

/// How often the deck has asked `systemctl` for the unit's state.
fn state_queries(root: &Path) -> usize {
    std::fs::read_to_string(root.join("stubs/systemctl.log"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("ActiveState"))
        .count()
}

/// A `daemon serve` this test started, killed by its own pid at the end.
struct Serve(Child);

impl Serve {
    /// As a client starts one: nothing supervises it.
    fn by_a_client(root: &Path) -> Self {
        Self::start(root, None, &[])
    }

    /// As systemd starts the unit's `ExecStart`: `INVOCATION_ID`, and a
    /// `SYSTEMD_EXEC_PID` naming the daemon's own pid.
    fn by_systemd(root: &Path) -> Self {
        Self::by_systemd_at(root, &[])
    }

    /// [`Self::by_systemd`], with these endpoint variables set otherwise.
    fn by_systemd_at(root: &Path, endpoints: &[(&str, &str)]) -> Self {
        Self::start(
            root,
            Some("SYSTEMD_EXEC_PID=$$; export SYSTEMD_EXEC_PID; exec \"$0\" daemon serve"),
            endpoints,
        )
    }

    fn start(root: &Path, supervised: Option<&str>, endpoints: &[(&str, &str)]) -> Self {
        let binary = root.join("home/.local/bin/dot-agent-deck");
        let mut command = match supervised {
            Some(script) => {
                let mut command = deck(root, Path::new("/bin/sh"));
                command
                    .args(["-c", script])
                    .arg(&binary)
                    .env("INVOCATION_ID", "dad-e2e-2861");
                command
            }
            None => {
                let mut command = deck(root, &binary);
                command.args(["daemon", "serve"]);
                command
            }
        };
        for (variable, socket) in endpoints {
            command.env(variable, root.join(socket));
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(root.join("serve.log"))
            .expect("serve log");
        Self(
            command
                .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
                .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "300")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .expect("start daemon serve"),
        )
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }

    /// Its exit status, once it has exited within `WAIT`.
    fn exited(&mut self) -> Option<ExitStatus> {
        let child = std::cell::RefCell::new(&mut self.0);
        let status = std::cell::Cell::new(None);
        common::wait_until(WAIT, || {
            status.set(child.borrow_mut().try_wait().expect("poll daemon serve"));
            status.get().is_some()
        });
        status.get()
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const WAIT: Duration = Duration::from_secs(60);

/// The pid of whatever daemon listens at the sandbox's hook socket.
fn serving_pid(root: &Path) -> Option<u32> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("probe runtime")
        .block_on(async {
            let stream = dot_agent_deck::platform::ipc::IpcStream::connect(&root.join("hook.sock"))
                .await
                .ok()?;
            dot_agent_deck::platform::peercred::peer_pid(&stream).ok()
        })
}

fn serve_log(root: &Path) -> String {
    std::fs::read_to_string(root.join("serve.log")).unwrap_or_default()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Scenario: In an isolated home with the deck installed at `~/.local/bin` and a stand-in `systemctl` that starts the generated unit's `daemon serve` on `enable --now`, run `dot-agent-deck daemon install` with nothing running. It reports the daemon running only once that daemon answers `daemon probe` at the sandbox endpoint; a second `daemon install` then sees the live daemon, enables the service without `--now` and says it was not started, so no second daemon is launched.
#[spec("daemon/service/004")]
#[test]
fn daemon_service_004_install_starts_the_service_and_never_a_second_daemon() {
    let dir = common::race_safe_tempdir();
    let root = dir.path();
    let stubs = sandbox(root);
    let _guard = ServeGuard(stubs.join("serve.pid"));

    let first = run(root, &["daemon", "install"]);
    let stdout = text(&first.stdout);
    assert!(
        first.status.success(),
        "install failed: stdout={stdout} stderr={} serve.log={}",
        text(&first.stderr),
        std::fs::read_to_string(stubs.join("serve.log")).unwrap_or_default()
    );
    assert!(
        stdout.contains("running as dot-agent-deck.service"),
        "{stdout}"
    );
    let probe = run(root, &["daemon", "probe"]);
    assert!(
        text(&probe.stdout).starts_with("running"),
        "install reported success but no daemon answers: {}",
        text(&probe.stdout)
    );
    let first_pid = std::fs::read_to_string(stubs.join("serve.pid")).expect("serve.pid");

    let second = run(root, &["daemon", "install"]);
    let stdout = text(&second.stdout);
    assert!(second.status.success(), "{stdout} {}", text(&second.stderr));
    assert!(stdout.contains("not started"), "{stdout}");
    let calls = std::fs::read_to_string(stubs.join("systemctl.log")).unwrap_or_default();
    assert_eq!(
        calls.lines().filter(|l| l.contains("--now")).count(),
        1,
        "the second install started the service again beside a live daemon: {calls}"
    );
    assert!(
        calls
            .lines()
            .any(|l| l == "--user enable dot-agent-deck.service"),
        "{calls}"
    );
    assert_eq!(
        std::fs::read_to_string(stubs.join("serve.pid")).expect("serve.pid"),
        first_pid,
        "a second daemon was started"
    );
}

/// Scenario: A stand-in systemd is still stopping the deck's service, as it is after an upgrade while a leftover process ignores SIGTERM, and a client runs `daemon serve` the way **Start daemon** does on a remote deck. While the stop lasts nothing takes the sockets; once systemd starts the service again, the service's own daemon is the one serving them, and the client's `daemon serve` exits cleanly instead of running beside it.
#[spec("daemon/service/006")]
#[test]
fn daemon_service_006_a_client_start_waits_for_a_service_that_is_still_stopping() {
    let dir = common::race_safe_tempdir();
    let root = dir.path();
    sandbox(root);
    unit_is(root, "deactivating", "stop-sigterm");

    let mut client = Serve::by_a_client(root);
    common::wait_until(WAIT, || {
        state_queries(root) >= 3 || serving_pid(root).is_some()
    });
    assert_eq!(
        serving_pid(root),
        None,
        "an unsupervised daemon (the client started pid {}) took the sockets while systemd was \
         still stopping the service; log:\n{}",
        client.pid(),
        serve_log(root)
    );

    // Then systemd is about to start it, then its daemon runs but does not
    // listen yet.
    for (active, sub) in [("activating", "auto-restart"), ("active", "running")] {
        unit_is(root, active, sub);
        let queries = state_queries(root);
        assert!(
            common::wait_until(WAIT, || state_queries(root) >= queries + 2),
            "{active}/{sub}: the client's start stopped waiting for the service; log:\n{}",
            serve_log(root)
        );
    }
    let service = Serve::by_systemd(root);
    assert!(
        common::wait_until(WAIT, || serving_pid(root).is_some()),
        "no daemon serves the sockets; log:\n{}",
        serve_log(root)
    );
    assert_eq!(
        serving_pid(root),
        Some(service.pid()),
        "the daemon in use is not the service's; log:\n{}",
        serve_log(root)
    );
    assert!(
        client.exited().is_some_and(|status| status.success()),
        "the client's start did not stand down for the service; log:\n{}",
        serve_log(root)
    );
}

/// Scenario: The control for 006: with the service stopped for good, as after `daemon stop`, and with the service of a deck at other sockets still stopping, a client's `daemon serve` takes the sockets at once.
#[spec("daemon/service/006")]
#[test]
fn daemon_service_006_control_a_client_start_does_not_wait_for_a_stopped_or_unrelated_service() {
    for (active, sub, other) in [
        ("inactive", "dead", false),
        ("deactivating", "stop-sigterm", true),
    ] {
        let dir = common::race_safe_tempdir();
        let root = dir.path();
        sandbox(root);
        unit_is(root, active, sub);
        if other {
            let state = root.join("stubs/unit-state");
            let text = std::fs::read_to_string(&state).expect("read the unit state");
            std::fs::write(&state, text.replace("hook.sock", "elsewhere.sock"))
                .expect("point the unit elsewhere");
        }
        let client = Serve::by_a_client(root);
        assert!(
            common::wait_until(WAIT, || serving_pid(root) == Some(client.pid())),
            "{active}/{sub}: the client's daemon never served; log:\n{}",
            serve_log(root)
        );
        assert!(
            state_queries(root) <= 1,
            "{active}/{sub}: the start waited for the service"
        );
    }
}

/// Scenario: A daemon a client started holds the deck's sockets when systemd starts the service. The service's `daemon serve` must exit with a status `Restart=on-failure` does not answer, so the service stops instead of failing every two seconds without end, and it says which daemon is in the way. The same conflict without a service manager still fails.
#[spec("daemon/service/007")]
#[test]
fn daemon_service_007_a_service_that_finds_another_daemon_stops_instead_of_retrying_forever() {
    let dir = common::race_safe_tempdir();
    let root = dir.path();
    sandbox(root);
    let holder = Serve::by_a_client(root);
    assert!(
        common::wait_until(WAIT, || serving_pid(root) == Some(holder.pid())),
        "the first daemon never served; log:\n{}",
        serve_log(root)
    );

    let by_hand = Serve::by_a_client(root)
        .exited()
        .expect("a second daemon beside a live one exits");
    assert!(
        !by_hand.success(),
        "control: an unsupervised conflict fails"
    );

    let service = Serve::by_systemd(root)
        .exited()
        .expect("the service's daemon beside a live one exits");
    assert!(
        serve_log(root).contains("daemon already running"),
        "{}",
        serve_log(root)
    );
    assert!(
        service.success(),
        "the service's daemon exited with {service}, which Restart=on-failure retries every two \
         seconds for as long as the other daemon runs; log:\n{}",
        serve_log(root)
    );
    assert_eq!(serving_pid(root), Some(holder.pid()));

    // The same daemon met at the attach endpoint alone is the same conflict.
    let service = Serve::by_systemd_at(root, &[("DOT_AGENT_DECK_SOCKET", "other.sock")])
        .exited()
        .expect("the service's daemon at a held attach endpoint exits");
    assert!(service.success(), "{service}; log:\n{}", serve_log(root));

    // Endpoints that collide with each other name no other daemon.
    let misconfigured = Serve::by_systemd_at(
        root,
        &[
            ("DOT_AGENT_DECK_SOCKET", "one.sock"),
            ("DOT_AGENT_DECK_ATTACH_SOCKET", "one.sock"),
        ],
    )
    .exited()
    .expect("a daemon with colliding endpoints exits");
    assert!(
        !misconfigured.success(),
        "a configuration error was reported as another daemon; log:\n{}",
        serve_log(root)
    );
}

/// Scenario: Launch the TUI while a stand-in systemd is still stopping the deck's service, and let the stop outlast the TUI's own wait for a daemon; systemd does not answer one of the questions in time. The TUI must not report a failed start: once the service's daemon is up the dashboard appears, attached to that daemon.
#[spec("daemon/service/008")]
#[test]
fn daemon_service_008_the_tui_opens_on_a_service_whose_stop_outlasts_its_start_wait() {
    let dir = common::race_safe_tempdir();
    let root = dir.path();
    let stubs = sandbox(root);
    unit_is(root, "deactivating", "stop-sigterm");

    let path = format!("{}:{}", stubs.display(), common::path_with_binary_dir());
    let started = std::time::Instant::now();
    // The shortest the TUI can be told to wait, so this stop has to be real.
    let start_wait = dot_agent_deck::daemon_attach::DAEMON_START_POLL_TIMEOUT;
    let deck = common::TuiDeck::builder()
        .with_env("PATH", path)
        .with_env("STUB_DIR", stubs.to_string_lossy())
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            root.join("hook.sock").to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            root.join("attach.sock").to_string_lossy(),
        )
        .with_env(
            dot_agent_deck::daemon_attach::DAEMON_START_TIMEOUT_ENV,
            start_wait.as_millis().to_string(),
        )
        .launch_with_fixture("minimal");
    assert!(
        common::wait_until(WAIT, || state_queries(root) >= 3),
        "nothing waits for the service; screen:\n{}",
        deck.snapshot_grid()
    );
    // A late answer says nothing about the service, so the wait goes on: what
    // is asked after it shows that.
    next_answer_is_late(root);
    let asked_late = root.join("stubs/answered-late");
    assert!(
        common::wait_until(WAIT, || asked_late.exists()),
        "nothing asked systemd again; screen:\n{}",
        deck.snapshot_grid()
    );
    let queries = state_queries(root);
    assert!(
        common::wait_until(WAIT, || state_queries(root) >= queries + 2
            || serving_pid(root).is_some()),
        "the wait ended with the late answer; screen:\n{}",
        deck.snapshot_grid()
    );
    assert_eq!(
        serving_pid(root),
        None,
        "a daemon started beside the service after a late answer; screen:\n{}",
        deck.snapshot_grid()
    );
    // The TUI began its wait before the daemon it started asked anything.
    let hold = started.elapsed() + start_wait + Duration::from_secs(1);
    common::wait_until(WAIT, || started.elapsed() > hold);
    assert_eq!(serving_pid(root), None, "{}", deck.snapshot_grid());

    unit_is(root, "active", "running");
    let service = Serve::by_systemd(root);
    deck.wait_for_string("No active agents");
    assert_eq!(
        serving_pid(root),
        Some(service.pid()),
        "the TUI is not on the service's daemon; log:\n{}",
        serve_log(root)
    );
}
