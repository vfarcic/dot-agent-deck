#![cfg(feature = "e2e")]

//! L2 lifecycle test for the daemon-side "exit-when-orphaned" watchdog
//! (PRD #77 catalog `lifecycle/orphan-exit/001`).
//!
//! The e2e harness spawns idle-disabled (`DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS=0`)
//! `daemon serve` processes and only cleans them up in `Drop`, which never runs
//! on SIGKILL / panic-abort / nextest-timeout / Ctrl-C — so daemons used to
//! orphan to PID 1 and live for hours. The fix is an env-gated daemon-side
//! watchdog: with `DOT_AGENT_DECK_EXIT_WHEN_ORPHANED=1` the daemon captures its
//! parent pid at startup and gracefully exits once it is orphaned. This test
//! proves it: it runs the daemon under a short-lived intermediate `sh` parent
//! (so the test can orphan the daemon without killing itself), kills that
//! parent, and asserts the daemon process terminates within a few seconds —
//! even though idle shutdown is disabled, so ONLY the watchdog can kill it.
//!
//! Decision 21: all bounded polling lives in `common` (`wait_until` /
//! `process_running`), never as a raw `sleep` in this test body.
//!
//! `lifecycle/sigterm/001` covers the sibling production path: the daemon used
//! to install NO signal handler at all, so the SIGTERM that `daemon stop` /
//! `daemon restart` send (see `daemon_stop`) hit the default disposition — the
//! process died instantly, its agents died by PTY hangup rather than an orderly
//! registry teardown, and NOTHING was logged. A daemon that vanished
//! mid-session left no evidence of whether it was stopped, crashed, or was
//! OOM-killed.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use spec::spec;

/// Scenario: Launch `dot-agent-deck daemon serve` (idle shutdown DISABLED) from
/// a short-lived intermediate `sh` parent that backgrounds it and records its
/// pid, with `DOT_AGENT_DECK_EXIT_WHEN_ORPHANED=1`. Wait for the daemon to bind
/// its attach socket with a bounded load-scaled startup wait (watchdog armed),
/// then SIGKILL the intermediate parent so the daemon is orphaned to init.
/// Assert the daemon process terminates within a few seconds — proving the
/// watchdog gracefully shuts an orphaned, otherwise never-exiting test daemon
/// down instead of leaking it to PID 1.
#[spec("lifecycle/orphan-exit/001")]
#[test]
fn orphan_exit_001_orphaned_daemon_self_exits() {
    let bin = env!("CARGO_BIN_EXE_dot-agent-deck");
    let dir = common::race_safe_tempdir();
    let work = dir.path();
    let home = work.join("home");
    std::fs::create_dir_all(&home).expect("create HOME");
    let attach_socket = work.join("attach.sock");
    let hook_socket = work.join("hook.sock");
    let state_dir = work.join("state");
    let pidfile = work.join("daemon.pid");

    // Intermediate parent: a shell that backgrounds the daemon (so the daemon's
    // parent is THIS shell, not the test), records the daemon pid, then sleeps.
    // Killing the shell orphans the daemon without touching the test process.
    // `exec` makes the sleep REPLACE the shell (same pid, still the daemon's
    // parent) rather than run as its child: a child `sleep` survives the
    // SIGKILL below as an orphan holding this test's stdout/stderr for 60 s,
    // which nextest reports as LEAK.
    let script = format!(
        "'{bin}' daemon serve >/dev/null 2>&1 &\necho $! > '{pid}'\nexec sleep 60\n",
        bin = bin,
        pid = pidfile.display(),
    );

    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut parent = std::process::Command::new("sh")
        .arg("-c")
        .arg(&script)
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &home)
        .env("DOT_AGENT_DECK_SOCKET", &hook_socket)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_socket)
        .env("DOT_AGENT_DECK_STATE_DIR", &state_dir)
        // Disable idle shutdown so ONLY the orphan watchdog can end the daemon.
        .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
        // The behavior under test.
        .env("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED", "1")
        .spawn()
        .expect("spawn intermediate sh parent");

    // Read the daemon pid once the shell has backgrounded it.
    let read_pid = || -> Option<i32> {
        std::fs::read_to_string(&pidfile)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
    };
    assert!(
        common::wait_until(Duration::from_secs(10), || read_pid().is_some()),
        "intermediate parent never wrote the daemon pid"
    );
    let daemon_pid = read_pid().expect("daemon pid recorded");

    // Wait for the daemon to bind its attach socket — by then the watchdog has
    // captured its original parent pid and is polling. Startup is a fixture
    // precondition, not the watchdog's shutdown budget; allow for I/O starvation.
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            attach_socket.exists()
        }),
        "daemon never bound its attach socket"
    );
    assert!(
        common::process_running(daemon_pid),
        "precondition: the daemon must be alive before we orphan it"
    );

    // Orphan the daemon: SIGKILL the intermediate parent (Drop never gets a
    // chance — exactly the leak scenario). The daemon reparents to init.
    let _ = parent.kill();
    let _ = parent.wait();

    // The watchdog (polling ~1/s) must notice the orphaning and gracefully
    // shut the daemon down within a few seconds — despite idle being disabled.
    assert!(
        common::wait_until(Duration::from_secs(10), || !common::process_running(
            daemon_pid
        )),
        "orphaned daemon (pid {daemon_pid}) did not self-exit — the \
         exit-when-orphaned watchdog failed to fire"
    );

    // Defensive: if somehow still alive, don't leak it out of the test.
    if common::process_running(daemon_pid) {
        // SAFETY: best-effort cleanup kill.
        unsafe {
            libc::kill(daemon_pid, libc::SIGKILL);
        }
    }
}

/// Scenario: Start `dot-agent-deck daemon serve` with idle shutdown DISABLED and
/// file logging pointed at a tempdir, allow a bounded load-scaled wait for its
/// attach socket, then send it a plain SIGTERM — the same signal `daemon stop` /
/// `daemon restart` use. Assert the daemon exits within a few seconds AND that it left a
/// log line naming the signal, so a daemon that vanishes mid-session is never
/// again silent about why.
#[spec("lifecycle/sigterm/001")]
#[test]
fn sigterm_001_daemon_logs_and_exits_gracefully_on_sigterm() {
    let bin = env!("CARGO_BIN_EXE_dot-agent-deck");
    let dir = common::race_safe_tempdir();
    let work = dir.path();
    let home = work.join("home");
    std::fs::create_dir_all(&home).expect("create HOME");
    let attach_socket = work.join("attach.sock");
    let hook_socket = work.join("hook.sock");
    let state_dir = work.join("state");
    let log_path = work.join("deck.log");

    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut daemon = std::process::Command::new(bin)
        .arg("daemon")
        .arg("serve")
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &home)
        .env("DOT_AGENT_DECK_SOCKET", &hook_socket)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_socket)
        .env("DOT_AGENT_DECK_STATE_DIR", &state_dir)
        // Only the signal handler may end this daemon.
        .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
        .env("DOT_AGENT_DECK_LOG", &log_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn `dot-agent-deck daemon serve`");

    let daemon_pid = daemon.id() as i32;

    // Bound the wait on readiness: once the attach socket exists the signal
    // handler is installed (both are set up before the hook loop runs).
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            attach_socket.exists()
        }),
        "daemon never bound its attach socket"
    );

    // The behavior under test: a plain SIGTERM, exactly what `daemon stop` sends.
    // SAFETY: kill(2) with a real pid and SIGTERM; ESRCH/EPERM are ignored.
    unsafe {
        libc::kill(daemon_pid, libc::SIGTERM);
    }

    assert!(
        common::wait_until(Duration::from_secs(10), || !common::process_running(
            daemon_pid
        )),
        "daemon (pid {daemon_pid}) did not exit on SIGTERM"
    );
    let _ = daemon.wait();

    // The point of the fix: the termination is ON THE RECORD. Without the
    // handler the default disposition killed the process with an empty log.
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        log.contains("received termination signal"),
        "the daemon exited on SIGTERM but logged nothing about it — the whole \
         point of the handler is that a vanished daemon explains itself.\n\
         log was:\n{log}"
    );
    assert!(
        log.contains("SIGTERM"),
        "the termination log line must name the signal that caused it.\n\
         log was:\n{log}"
    );

    // Defensive: never leak the daemon out of the test.
    if common::process_running(daemon_pid) {
        // SAFETY: best-effort cleanup kill.
        unsafe {
            libc::kill(daemon_pid, libc::SIGKILL);
        }
    }
}

/// Scenario: Start a daemon with a bounded load-scaled readiness wait, then send
/// it TWO SIGTERMs in a row. The first begins graceful shutdown; the second must
/// leave the process gone rather than being swallowed. Installing a handler
/// replaces the default disposition process-wide, so without this escape hatch a wedged shutdown
/// could no longer be ended with `pkill` — which sends SIGTERM by default.
#[spec("lifecycle/sigterm/002")]
#[test]
fn sigterm_002_second_signal_forces_exit_instead_of_being_swallowed() {
    let bin = env!("CARGO_BIN_EXE_dot-agent-deck");
    let dir = common::race_safe_tempdir();
    let work = dir.path();
    let home = work.join("home");
    std::fs::create_dir_all(&home).expect("create HOME");
    let attach_socket = work.join("attach.sock");
    let hook_socket = work.join("hook.sock");
    let state_dir = work.join("state");
    let log_path = work.join("deck.log");

    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut daemon = std::process::Command::new(bin)
        .arg("daemon")
        .arg("serve")
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &home)
        .env("DOT_AGENT_DECK_SOCKET", &hook_socket)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_socket)
        .env("DOT_AGENT_DECK_STATE_DIR", &state_dir)
        .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
        .env("DOT_AGENT_DECK_LOG", &log_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn `dot-agent-deck daemon serve`");

    let daemon_pid = daemon.id() as i32;
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            attach_socket.exists()
        }),
        "daemon never bound its attach socket"
    );

    // First signal: begins graceful shutdown. Wait for the handler to have
    // consumed it (its log line is the observable), so the second signal is
    // unambiguously the SECOND one rather than a race with the first.
    // SAFETY: kill(2) with a real pid and SIGTERM.
    unsafe {
        libc::kill(daemon_pid, libc::SIGTERM);
    }
    assert!(
        common::wait_until(Duration::from_secs(10), || {
            std::fs::read_to_string(&log_path)
                .unwrap_or_default()
                .contains("received termination signal")
        }),
        "the daemon never logged the first termination signal"
    );

    // Second signal. Either the daemon already finished its graceful exit (fine
    // — the hatch was simply not needed), or it is still shutting down and this
    // must force it out. Both outcomes are "the process is gone"; what must NOT
    // happen is the signal being swallowed and the daemon lingering.
    // SAFETY: kill(2) with a real pid and SIGTERM; ESRCH is ignored.
    unsafe {
        libc::kill(daemon_pid, libc::SIGTERM);
    }
    assert!(
        common::wait_until(Duration::from_secs(10), || !common::process_running(
            daemon_pid
        )),
        "daemon (pid {daemon_pid}) survived two SIGTERMs — the second was \
         swallowed by the installed handler, so a wedged shutdown could not be \
         killed with `pkill`"
    );
    let _ = daemon.wait();

    if common::process_running(daemon_pid) {
        // SAFETY: best-effort cleanup kill.
        unsafe {
            libc::kill(daemon_pid, libc::SIGKILL);
        }
    }
}

/// Scenario: Start a real `daemon serve` with file logging and a bounded
/// load-scaled readiness wait, ask it over its attach socket to start one agent
/// carrying an orchestration `TabMembership` (so the daemon registers a real
/// orchestration role for that pane), then send
/// a plain SIGTERM. Assert the daemon's log names the pane, the role, the
/// orchestration and the fact that the registration is gone for good — a stray
/// signal must leave a record of what it destroyed, not just that it happened.
#[spec("lifecycle/sigterm/003")]
#[tokio::test]
async fn sigterm_003_signal_shutdown_names_the_agents_and_roles_it_destroys() {
    use dot_agent_deck::daemon_client::issue_command;
    use dot_agent_deck::daemon_protocol::{AttachRequest, TabMembership};
    use dot_agent_deck::platform::ipc::IpcStream;

    const PANE: &str = "sched-issue-work-1109-r0";
    const ORCHESTRATION: &str = "issue-work";
    const ROLE: &str = "orchestrator";

    let bin = env!("CARGO_BIN_EXE_dot-agent-deck");
    let dir = common::race_safe_tempdir();
    let work = dir.path();
    let home = work.join("home");
    std::fs::create_dir_all(&home).expect("create HOME");
    let attach_socket = work.join("attach.sock");
    let hook_socket = work.join("hook.sock");
    let state_dir = work.join("state");
    let log_path = work.join("deck.log");

    let path_env = std::env::var("PATH").unwrap_or_default();
    let mut daemon = std::process::Command::new(bin)
        .arg("daemon")
        .arg("serve")
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &home)
        .env("DOT_AGENT_DECK_SOCKET", &hook_socket)
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &attach_socket)
        .env("DOT_AGENT_DECK_STATE_DIR", &state_dir)
        // Only the signal handler may end this daemon — an idle shutdown would
        // drain the registry first and the disclosure would have nothing left
        // to name, which is the false green `lifecycle/teardown-inventory/002`
        // pins from the other side.
        .env("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", "0")
        .env("DOT_AGENT_DECK_LOG", &log_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn `dot-agent-deck daemon serve`");

    let daemon_pid = daemon.id() as i32;
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            // Not `exists()`: the file appears at `bind(2)`, before the daemon
            // listens, and the connect below would be refused.
            std::os::unix::net::UnixStream::connect(&attach_socket).is_ok()
        }),
        "daemon never took connections on its attach socket"
    );

    // One agent, registered as an orchestration role by the production
    // `StartAgent` handler — the same path `spawn` takes. A stand-in command,
    // because the disclosure reads the registry and the role maps and neither
    // cares what the child is.
    let stream = IpcStream::connect(&attach_socket)
        .await
        .expect("connect to the attach socket");
    let (mut rd, mut wr) = stream.into_split();
    let resp = issue_command(
        &mut rd,
        &mut wr,
        &AttachRequest::StartAgent {
            command: Some("sleep 60".into()),
            cwd: Some(work.display().to_string()),
            display_name: Some(ROLE.into()),
            rows: 24,
            cols: 80,
            env: vec![("DOT_AGENT_DECK_PANE_ID".into(), PANE.into())],
            tab_membership: Some(TabMembership::Orchestration {
                name: ORCHESTRATION.to_string(),
                role_index: 0,
                role_name: ROLE.to_string(),
                is_start_role: true,
                orchestration_cwd: Some(work.display().to_string()),
                display_title: None,
                orchestration_id: Some("inst-1109".to_string()),
            }),
            agent_type: None,
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        },
    )
    .await
    .expect("start-agent round trip");
    assert!(resp.ok, "start-agent failed: {:?}", resp.error);
    drop(rd);
    drop(wr);

    // The behaviour under test: a plain SIGTERM, exactly what a stray
    // `pkill -f "daemon serve"` delivers.
    // SAFETY: kill(2) with a real pid and SIGTERM; ESRCH/EPERM are ignored.
    unsafe {
        libc::kill(daemon_pid, libc::SIGTERM);
    }
    assert!(
        common::wait_until(Duration::from_secs(20), || !common::process_running(
            daemon_pid
        )),
        "daemon (pid {daemon_pid}) did not exit on SIGTERM"
    );
    let _ = daemon.wait();

    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    for expected in [
        "terminating 1 managed agent(s)",
        "destroying 1 orchestration role registration(s)",
        PANE,
        ROLE,
        ORCHESTRATION,
        "can never delegate again",
    ] {
        assert!(
            log.contains(expected),
            "the signal shutdown must name {expected:?}. Issue #1109: the signal \
             path deliberately does NOT refuse — a refused SIGTERM is escalated \
             to SIGKILL by its sender — so the record it leaves is the whole \
             mitigation, and #428's occurrence #5 needed log archaeology \
             precisely because this line named nothing.\nlog was:\n{log}"
        );
    }

    // Defensive: never leak the daemon out of the test.
    if common::process_running(daemon_pid) {
        // SAFETY: best-effort cleanup kill.
        unsafe {
            libc::kill(daemon_pid, libc::SIGKILL);
        }
    }
}
