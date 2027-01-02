//! Real-process coverage for `dot-agent-deck daemon supervise`, what the
//! Windows Task Scheduler logon task runs (PRD #164; see `tests/CATALOG.md`'s
//! `daemon/service` section).
//!
//! Each test starts the built deck's `daemon supervise`, which starts the real
//! `daemon serve`, and then ends that daemon one of the ways it ends in use.
//! The command is compiled on every platform, so the lifecycle runs on Unix
//! too, where nothing registers it. The forced stop is Windows only: there the
//! exit code says who ended the daemon, and a `SIGKILL` leaves none.
//!
//! Fast tier, because `build-windows` runs no other: no PTY and no agent.

#[path = "support/process_identity.rs"]
mod process_identity;
// Issue #322: fast-tier and does not link `tests/common/lib.rs`, so the
// crate's temp-root resolver is `#[path]`-included instead.
#[allow(clippy::duplicate_mod)] // once per file of a `fast_*` target
#[path = "../src/test_temp.rs"]
mod test_temp;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, RestartDaemonRequest};
use dot_agent_deck::daemon_protocol::{RestartDaemonReply, RestartSuccessor};
use dot_agent_deck::daemon_supervise::RESTART_DELAY;
use process_identity::Process;
use spec::spec;

/// How long a daemon may take to start or to go away. Generous: a debug build
/// starting on a loaded CI runner is the slow case, and every wait ends as
/// soon as its condition holds.
const WAIT: Duration = Duration::from_secs(60);

/// How long past [`RESTART_DELAY`] a stopped daemon is watched for coming back.
const STAYS_STOPPED: Duration = Duration::from_secs(4);

/// `daemon supervise` running on its own endpoints and state directory.
struct Supervised {
    supervisor: Child,
    attach: PathBuf,
    runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
}

impl Supervised {
    fn start() -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let (hook, attach) = endpoints(dir.path());
        let mut command = deck(dir.path());
        command.args(["daemon", "supervise"]);
        // The way the task passes them, and the only place the endpoints are
        // named: a daemon answering there proves they were handed on.
        for (name, value) in [
            ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS", Path::new("0")),
            ("DOT_AGENT_DECK_SOCKET", &hook),
            ("DOT_AGENT_DECK_ATTACH_SOCKET", &attach),
            ("DOT_AGENT_DECK_STATE_DIR", &dir.path().join("state")),
        ] {
            command
                .arg("--env")
                .arg(format!("{name}={}", value.display()));
        }
        let supervisor = command.spawn().expect("start `daemon supervise`");
        let supervised = Self {
            supervisor,
            attach,
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("client runtime"),
            dir,
        };
        assert!(
            wait_until(WAIT, || supervised.hello_supervised() == Some(true)),
            "no supervised daemon answered"
        );
        supervised
    }

    /// The daemon that answers at the endpoint, or `None` when none does.
    fn serving(&self) -> Option<Process> {
        self.runtime.block_on(async {
            let stream = dot_agent_deck::platform::ipc::IpcStream::connect(&self.attach)
                .await
                .ok()?;
            Process::of(dot_agent_deck::platform::peercred::peer_pid(&stream).ok()?)
        })
    }

    /// Whether the daemon that answers says a supervisor started it, or `None`
    /// when none answers.
    fn hello_supervised(&self) -> Option<bool> {
        self.runtime
            .block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    DaemonClient::new(self.attach.clone()).probe_running(),
                )
                .await
            })
            .ok()?
            .ok()?
            .map(|hello| hello.supervised)
    }

    /// Wait for another daemon than `old` to answer, and return it.
    fn wait_for_a_new_daemon(&self, old: Process, after: &str) -> Process {
        let mut new = None;
        assert!(
            wait_until(WAIT, || {
                new = self.serving().filter(|process| *process != old);
                new.is_some() && self.hello_supervised() == Some(true)
            }),
            "no new daemon was started after {after}"
        );
        new.expect("set when the wait succeeded")
    }

    /// Assert that supervision ended with a success and that no daemon comes
    /// back once [`RESTART_DELAY`] has passed.
    fn assert_stays_stopped(&mut self, after: &str) {
        let mut status: Option<ExitStatus> = None;
        assert!(
            wait_until(WAIT, || {
                status = self.supervisor.try_wait().expect("poll the supervisor");
                status.is_some()
            }),
            "`daemon supervise` is still running after {after}"
        );
        assert!(
            status.is_some_and(|status| status.success()),
            "`daemon supervise` must end cleanly after {after}: {status:?}"
        );
        let deadline = Instant::now() + RESTART_DELAY + STAYS_STOPPED;
        while Instant::now() < deadline {
            assert_eq!(
                self.serving(),
                None,
                "a daemon is running again after {after}"
            );
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!(
                "daemon.log:\n{}",
                std::fs::read_to_string(self.dir.path().join("state").join("daemon.log"))
                    .unwrap_or_default()
            );
        }
        // The supervisor first, so it cannot answer the daemon's end.
        let _ = self.supervisor.kill();
        let _ = self.supervisor.wait();
        if let Some(daemon) = self.serving() {
            end_from_outside(daemon.pid);
        }
    }
}

fn wait_until(limit: Duration, mut holds: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if holds() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The hook and attach endpoints under (or, for a pipe, named after) `dir`.
fn endpoints(dir: &Path) -> (PathBuf, PathBuf) {
    if cfg!(windows) {
        let name = dir.file_name().expect("named").to_string_lossy();
        let pipe = |role: &str| PathBuf::from(format!(r"\\.\pipe\dot-agent-deck-{name}-{role}"));
        (pipe("hook"), pipe("attach"))
    } else {
        (dir.join("hook.sock"), dir.join("attach.sock"))
    }
}

/// The built deck, away from the developer's own deck, agents and settings.
/// Windows reads the profile folder from the system rather than the
/// environment, so there the agents are kept out of reach instead: nothing but
/// the system's own programs on `PATH`, and the two that honour a variable
/// for their settings folder pointed into `dir`.
fn deck(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
    let home = dir.join("home");
    std::fs::create_dir_all(&home).expect("create the home directory");
    if cfg!(windows) {
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
                command.env_remove(name);
            }
        }
        command
            .env("PATH", system32())
            .env("CLAUDE_CONFIG_DIR", home.join(".claude"))
            .env("CODEX_HOME", home.join(".codex"));
    } else {
        command
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin");
    }
    command
        .current_dir(&home)
        .env("DOT_AGENT_DECK_SCHEDULES", dir.join("schedules.toml"))
        // A daemon this test lost track of ends by itself.
        .env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "240")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn system32() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
}

/// End process `pid` the way something other than the deck does: `SIGKILL`,
/// or `taskkill /F`, which ends it with exit code 1 as Task Manager does.
fn end_from_outside(pid: u32) {
    #[cfg(unix)]
    // SAFETY: `kill` takes no pointers; `pid` is the daemon this test started.
    unsafe {
        libc::kill(pid as i32, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = Command::new(system32().join("taskkill.exe"))
            .args(["/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Scenario: Start the real `daemon supervise` and wait for the daemon it starts. Kill that daemon from outside, then ask its successor to restart onto the installed build as an upgrade does; each time a new daemon answers at the same endpoint. Then run the real `daemon stop`: the supervisor ends and no daemon comes back.
#[spec("daemon/service/010")]
#[test]
fn service_010_supervise_restarts_after_a_kill_and_an_upgrade_and_stops_on_daemon_stop() {
    let mut supervised = Supervised::start();

    let first = supervised.serving().expect("a daemon is serving");
    end_from_outside(first.pid);
    let second = supervised.wait_for_a_new_daemon(first, "the daemon was killed");

    let reply = supervised
        .runtime
        .block_on(DaemonClient::new(supervised.attach.clone()).restart_daemon(
            RestartDaemonRequest {
                confirm: None,
                expected_version: Some(dot_agent_deck::daemon_upgrade::CLIENT_VERSION.into()),
                successor: RestartSuccessor::Installed,
            },
        ))
        .expect("the daemon answers the restart request");
    assert!(
        matches!(
            reply,
            GatedQuery::Answered(RestartDaemonReply::Accepted { .. })
        ),
        "{reply:?}"
    );
    supervised.wait_for_a_new_daemon(second, "an accepted upgrade restart");

    let stopped = deck(supervised.dir.path())
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", &supervised.attach)
        .args(["daemon", "stop"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run `daemon stop`");
    assert!(stopped.status.success(), "{stopped:?}");
    supervised.assert_stays_stopped("`daemon stop`");
}

/// Scenario: On Windows, start the real `daemon supervise` and freeze the daemon it starts, so it cannot answer a stop. Run the stop `daemon stop --force` makes once it has asked the daemon, with a short grace window: it has to terminate the daemon. The supervisor must end and no daemon may come back after the restart delay.
#[cfg(windows)]
#[spec("daemon/service/011")]
#[test]
fn service_011_a_forced_stop_that_terminates_the_daemon_stays_stopped() {
    use dot_agent_deck::build_version_handshake::{TerminateOutcome, terminate_daemon_graceful};
    use dot_agent_deck::daemon_client::LocalEndpoint;

    let mut supervised = Supervised::start();
    let pid = supervised.serving().expect("a daemon is serving").pid;
    // `daemon stop` holds this pin from its `Hello` to the end, too.
    let pinned = dot_agent_deck::platform::proc::pin_process(pid)
        .expect("pin the daemon")
        .expect("the daemon is running");
    suspend(pid);
    let outcome = supervised
        .runtime
        .block_on(terminate_daemon_graceful(
            pid,
            &LocalEndpoint::at(supervised.attach.clone()),
            Duration::from_millis(500),
            Some(Duration::from_secs(10)),
        ))
        .expect("the forced stop succeeds");
    drop(pinned);
    assert_eq!(
        outcome,
        TerminateOutcome::Killed,
        "a frozen daemon has to be terminated, so a graceful stop means the test froze nothing"
    );
    supervised.assert_stays_stopped("a forced stop that terminated the daemon");
}

/// Suspend every thread of process `pid`.
#[cfg(windows)]
fn suspend(pid: u32) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, SuspendThread, THREAD_SUSPEND_RESUME};
    let mut suspended = 0;
    // SAFETY: the snapshot and each thread handle are checked before use and
    // closed once; `entry` is a stack value with `dwSize` set, as the calls
    // require.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        assert_ne!(snapshot, INVALID_HANDLE_VALUE, "list the threads");
        let mut entry = THREADENTRY32 {
            dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut more = Thread32First(snapshot, &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if !thread.is_null() {
                    if SuspendThread(thread) != u32::MAX {
                        suspended += 1;
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    assert!(suspended > 0, "no thread of the daemon was suspended");
}
