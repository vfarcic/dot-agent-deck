//! The real daemon on native Windows, and the processes under it (PRD #2828):
//! a Ctrl-C typed into a pane stops the program there, an agent's processes end
//! with the daemon and cannot opt out of it, and replacing the daemon from
//! inside a pane never leaves the deck without one by surprise.
//!
//! Each test starts the built deck's daemon with the creation flags the deck
//! starts it with, on pipes and in a state folder of its own, and drives it as
//! a client does. Stand-in agents are this test binary run again with one of
//! the `stand_in_*` tests below named, which do nothing in an ordinary run.
//!
//! Fast tier, because `build-windows` runs no other: no agent and no
//! credential.
#![cfg(windows)]

#[path = "../src/test_temp.rs"]
mod test_temp;

use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use dot_agent_deck::daemon_client::{
    AttachConnection, DaemonClient, GatedQuery, RestartDaemonRequest, StartAgentOptions,
};
use dot_agent_deck::daemon_protocol::{RestartDaemonReply, RestartSuccessor};
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, DETACHED_PROCESS,
};

/// How long a daemon or a pane may take to do what is waited for. Generous for
/// a debug build on a loaded runner; every wait ends as soon as it is done.
const WAIT: Duration = Duration::from_secs(60);

/// Names the folder a stand-in writes what it did to; set only for one.
const STAND_IN_DIR: &str = "DAD_TEST_STAND_IN_DIR";
/// The limits of a job a stand-in puts itself into first; set only for one.
const JOB_LIMITS: &str = "DAD_TEST_JOB_LIMITS";

fn system32() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
        .join("System32")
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

/// Whether process `pid` is running: not exited, whoever holds a handle to it.
fn alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: `OpenProcess` takes no pointer; a null handle is checked below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` was opened above with the right to wait on it.
    let waited = unsafe { WaitForSingleObject(handle, 0) };
    // SAFETY: `handle` is a handle this function opened and closes once.
    unsafe { CloseHandle(handle) };
    waited == WAIT_TIMEOUT
}

/// Ends, when dropped, every process it was given that is still running.
#[derive(Default)]
struct Reaper(Vec<u32>);

impl Drop for Reaper {
    fn drop(&mut self) {
        for pid in self.0.iter().copied().filter(|pid| alive(*pid)) {
            let _ = dot_agent_deck::platform::proc::force_kill_pid(pid);
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("client runtime")
}

/// The pid of the daemon serving `attach`, or `None` when none does.
fn serving_pid(runtime: &tokio::runtime::Runtime, attach: &Path) -> Option<u32> {
    runtime.block_on(async {
        let stream = dot_agent_deck::platform::ipc::IpcStream::connect(attach)
            .await
            .ok()?;
        dot_agent_deck::platform::peercred::peer_pid(&stream).ok()
    })
}

/// The hook and attach pipes of the daemon `name` under `dir`.
fn pipes(dir: &Path, name: &str) -> (String, String) {
    let unique = dir.file_name().expect("named").to_string_lossy();
    let pipe = |role: &str| format!(r"\\.\pipe\dot-agent-deck-{unique}-{name}-{role}");
    (pipe("hook"), pipe("attach"))
}

/// The variables that keep a daemon under `dir` away from the developer's own
/// deck, agents and settings, with nothing but the system's programs on `PATH`.
fn isolated(dir: &Path, name: &str) -> Vec<(String, String)> {
    let text = |path: PathBuf| path.to_str().expect("UTF-8 path").to_string();
    let home = dir.join(format!("{name}-home"));
    std::fs::create_dir_all(&home).expect("create the home folder");
    let (hook, attach) = pipes(dir, name);
    vec![
        ("PATH".into(), text(system32())),
        ("CLAUDE_CONFIG_DIR".into(), text(home.join(".claude"))),
        ("CODEX_HOME".into(), text(home.join(".codex"))),
        ("DOT_AGENT_DECK_SOCKET".into(), hook),
        ("DOT_AGENT_DECK_ATTACH_SOCKET".into(), attach),
        ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into()),
        (
            "DOT_AGENT_DECK_STATE_DIR".into(),
            text(dir.join(format!("{name}-state"))),
        ),
        (
            "DOT_AGENT_DECK_SCHEDULES".into(),
            text(dir.join(format!("{name}-schedules.toml"))),
        ),
        // A daemon this test lost track of ends by itself.
        ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS".into(), "240".into()),
    ]
}

/// How a test's daemon is started.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Start {
    /// As the TUI and the CLI start one (`platform::detach`).
    Detached,
    /// By `daemon supervise`, which the logon task runs.
    Supervised,
}

struct Daemon {
    started: Child,
    pid: u32,
    attach: PathBuf,
    runtime: tokio::runtime::Runtime,
    dir: tempfile::TempDir,
}

impl Daemon {
    fn start(how: Start) -> Self {
        let dir = test_temp::tempdir().expect("tempdir");
        let env = isolated(dir.path(), "deck");
        let mut command = Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("DOT_AGENT_DECK_") {
                command.env_remove(name);
            }
        }
        command
            .envs(env)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        let log = std::fs::File::create(dir.path().join("daemon-output")).expect("a log file");
        command.stderr(log);
        match how {
            Start::Detached => command
                .args(["daemon", "serve"])
                .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP),
            Start::Supervised => command.args(["daemon", "supervise"]),
        };
        let started = command.spawn().expect("start the daemon");
        let attach = PathBuf::from(pipes(dir.path(), "deck").1);
        let runtime = runtime();
        let mut pid = None;
        let answered = wait_until(WAIT, || {
            pid = serving_pid(&runtime, &attach);
            pid.is_some()
        });
        let daemon = Self {
            started,
            pid: pid.unwrap_or_default(),
            attach,
            runtime,
            dir,
        };
        assert!(answered, "{how:?}: no daemon answered");
        daemon
    }

    fn client(&self) -> DaemonClient {
        DaemonClient::new(self.attach.clone())
    }

    fn start_agent(&self, command: &str, env: &[(String, String)]) -> String {
        self.runtime
            .block_on(self.client().start_agent(StartAgentOptions {
                command: Some(command.to_string()),
                cwd: Some(self.dir.path().to_str().unwrap().to_string()),
                env: env.to_vec(),
                ..StartAgentOptions::default()
            }))
            .unwrap_or_else(|e| panic!("start `{command}`: {e:?}"))
    }

    fn pane(&self, agent: &str) -> Pane<'_> {
        let connection = self
            .runtime
            .block_on(self.client().attach(agent))
            .expect("attach to the agent");
        Pane {
            runtime: &self.runtime,
            connection,
            shown: String::new(),
        }
    }

    /// End the daemon the way Task Manager does, without a word to it.
    fn kill(&self) {
        let killed = Command::new(system32().join("taskkill.exe"))
            .args(["/F", "/PID", &self.pid.to_string()])
            .output()
            .expect("run taskkill");
        assert!(killed.status.success(), "{killed:?}");
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // The process this test started first: a supervisor would otherwise
        // answer the daemon's end with a new one.
        let _ = self.started.kill();
        let _ = self.started.wait();
        if self.pid != 0 && alive(self.pid) {
            let _ = dot_agent_deck::platform::proc::force_kill_pid(self.pid);
        }
        if std::thread::panicking() {
            for log in ["daemon-output", r"deck-state\daemon.log"] {
                eprintln!(
                    "{log}:\n{}",
                    std::fs::read_to_string(self.dir.path().join(log)).unwrap_or_default()
                );
            }
        }
    }
}

/// An attached client: what the pane showed since the last [`Self::wait_for`].
struct Pane<'a> {
    runtime: &'a tokio::runtime::Runtime,
    connection: AttachConnection,
    shown: String,
}

impl Pane<'_> {
    /// Wait for `text` in what the pane shows, and forget what came before it.
    fn wait_for(&mut self, text: &str, limit: Duration) -> Result<(), String> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(at) = self.shown.find(text) {
                self.shown.drain(..at + text.len());
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let output = self.runtime.block_on(async {
                tokio::time::timeout(left, self.connection.next_output()).await
            });
            match output {
                Ok(Ok(Some(bytes))) => self.shown.push_str(&String::from_utf8_lossy(&bytes)),
                other => {
                    return Err(format!(
                        "the pane never showed {text:?} ({other:?}); it shows {:?}",
                        self.shown
                    ));
                }
            }
        }
    }

    fn type_bytes(&mut self, bytes: &[u8]) {
        self.runtime
            .block_on(self.connection.write_input(bytes))
            .expect("type into the pane");
    }
}

/// This test binary, as a command line for a pane, running one `stand_in_*`.
fn stand_in(name: &str) -> String {
    format!(
        "\"{}\" --exact {name} --nocapture",
        std::env::current_exe().unwrap().display()
    )
}

/// Scenario: Start the daemon the way the TUI starts it, and again through
/// `daemon supervise`, as the logon task does. In a `cmd.exe` pane run
/// `ping -t`, which never ends by itself, and press Ctrl-C. Ping must stop and
/// the prompt take the next command, and the daemon must still be running.
#[test]
fn ctrl_c_in_a_pane_stops_the_program_and_not_the_daemon() {
    let mut failures = Vec::new();
    for how in [Start::Detached, Start::Supervised] {
        let daemon = Daemon::start(how);
        let agent = daemon.start_agent("cmd.exe", &[]);
        let mut pane = daemon.pane(&agent);
        pane.wait_for(">", WAIT).expect("the prompt");
        pane.type_bytes(b"ping -t 127.0.0.1\r");
        pane.wait_for("TTL=", WAIT).expect("ping is running");
        pane.type_bytes(b"\x03");
        if let Err(why) = pane.wait_for("Control-C", Duration::from_secs(15)) {
            failures.push(format!("{how:?}: ping was not stopped: {why}"));
            continue;
        }
        pane.type_bytes(b"echo back-%OS%\r");
        if let Err(why) = pane.wait_for("back-Windows_NT", Duration::from_secs(15)) {
            failures.push(format!("{how:?}: the shell is gone: {why}"));
        }
        if serving_pid(&daemon.runtime, &daemon.attach) != Some(daemon.pid) {
            failures.push(format!("{how:?}: the daemon did not survive the Ctrl-C"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// What a stand-in wrote to `name` in `dir`, once it has.
fn written(dir: &Path, name: &str) -> String {
    let path = dir.join(name);
    assert!(
        wait_until(WAIT, || path.exists()),
        "the stand-in never wrote {}",
        path.display()
    );
    std::fs::read_to_string(path).unwrap()
}

/// Write `text` to `name` in `dir` so that a reader never sees half of it.
fn publish(dir: &Path, name: &str, text: &str) {
    let partial = dir.join(format!("{name}.partial"));
    std::fs::write(&partial, text).unwrap();
    std::fs::rename(partial, dir.join(name)).unwrap();
}

/// `ping` with no console, which runs for four minutes by itself.
fn background(flags: u32) -> std::io::Result<Child> {
    Command::new(system32().join("ping.exe"))
        .args(["-n", "240", "127.0.0.1"])
        .creation_flags(DETACHED_PROCESS | flags)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// The folder this process is to write to as a stand-in, or `None` in an
/// ordinary run.
fn stand_in_dir() -> Option<PathBuf> {
    std::env::var_os(STAND_IN_DIR).map(PathBuf::from)
}

/// Not a test of its own: started by [`stand_in_with_background_processes`].
/// Leaves a process running in the background, writes its pid and ends.
#[test]
fn stand_in_that_leaves_a_process() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let left = background(0).expect("a background process");
    publish(&dir, "grandchild", &left.id().to_string());
}

/// Not a test of its own: the agent of
/// `killing_the_daemon_ends_its_agents_processes`. It leaves a detached
/// grandchild running whose parent is gone, tries to start a process outside
/// its job, writes its own pid and how that went, and stays.
#[test]
fn stand_in_with_background_processes() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let between = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "stand_in_that_leaves_a_process"])
        .creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("the process between");
    assert!(between.success(), "{between:?}");
    let outside = match background(CREATE_BREAKAWAY_FROM_JOB) {
        Ok(child) => format!("started {}", child.id()),
        Err(e) => format!("refused {}", e.raw_os_error().unwrap_or_default()),
    };
    publish(&dir, "outside", &outside);
    publish(&dir, "agent", &std::process::id().to_string());
    std::thread::sleep(Duration::from_secs(240));
}

/// Scenario: Start an agent that leaves a process running in the background,
/// with no console and its parent gone, and that also tries to start one
/// outside its job. The second must be refused. Kill the daemon with
/// `taskkill /F`: the agent and the process it left must be gone shortly
/// after, so a new daemon can rely on nothing of an old agent still running.
#[test]
fn killing_the_daemon_ends_its_agents_processes() {
    let daemon = Daemon::start(Start::Detached);
    let dir = daemon.dir.path().to_path_buf();
    daemon.start_agent(
        &stand_in("stand_in_with_background_processes"),
        &[(STAND_IN_DIR.into(), dir.to_str().unwrap().into())],
    );
    let agent: u32 = written(&dir, "agent").parse().unwrap();
    let grandchild: u32 = written(&dir, "grandchild").parse().unwrap();
    let outside = written(&dir, "outside");
    let mut reaper = Reaper(vec![agent, grandchild]);
    reaper.0.extend(
        outside
            .strip_prefix("started ")
            .map(|pid| pid.parse::<u32>().expect("a pid")),
    );
    assert_eq!(
        outside,
        format!("refused {ERROR_ACCESS_DENIED}"),
        "a program must not be able to leave its agent's job"
    );
    assert!(alive(agent) && alive(grandchild), "precondition: both run");

    daemon.kill();
    let gone = wait_until(Duration::from_secs(10), || {
        !alive(agent) && !alive(grandchild)
    });
    assert!(
        gone,
        "10 s after the daemon was killed the agent is running: {}, the process it left: {}",
        alive(agent),
        alive(grandchild)
    );
}

/// Not a test of its own: the agent of
/// `a_daemon_started_in_a_pane_starts_and_ends_with_the_pane`. It starts a
/// daemon through the deck's own function, and stays.
#[test]
fn stand_in_that_starts_a_daemon() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let _job = std::env::var(JOB_LIMITS)
        .ok()
        .map(|limits| join_a_job(limits.parse().expect("job limits")));
    let state = PathBuf::from(std::env::var_os("DOT_AGENT_DECK_STATE_DIR").expect("a state dir"));
    let started = dot_agent_deck::platform::detach::spawn_daemon_serve_detached_with_exe(
        &state,
        Path::new(env!("CARGO_BIN_EXE_dot-agent-deck")),
    );
    publish(&dir, "started", &format!("{started:?}"));
    std::thread::sleep(Duration::from_secs(240));
}

/// Put this process into a new job with these limits, and answer the job's
/// handle, which the caller leaves open.
fn join_a_job(flags: u32) -> windows_sys::Win32::Foundation::HANDLE {
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: an anonymous job with default security; the limits are plain old
    // data for which zeroes are valid, passed with their true size; the
    // current process's pseudo-handle needs no closing.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        assert!(!job.is_null(), "{}", std::io::Error::last_os_error());
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = flags;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        );
        assert_ne!(set, 0, "{}", std::io::Error::last_os_error());
        let joined = AssignProcessToJobObject(job, GetCurrentProcess());
        assert_ne!(joined, 0, "{}", std::io::Error::last_os_error());
        job
    }
}

/// Scenario: In an agent's pane, start a second daemon with the function the
/// deck starts every daemon with: from a program of the pane's own, from one
/// in a job like the Codex wrapper's, and from one in a job like the one Node
/// puts its children into. Each time it must start and answer, although the
/// pane's job lets nothing out. Close the pane: the second daemon ends with it.
#[test]
fn a_daemon_started_in_a_pane_starts_and_ends_with_the_pane() {
    use windows_sys::Win32::System::JobObjects::{
        JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK,
    };
    const WRAPPER: u32 = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    let mut failures = Vec::new();
    for (from, limits) in [
        ("the pane", None),
        ("a job like the wrapper's", Some(WRAPPER)),
        (
            "a job like Node's",
            Some(WRAPPER | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK),
        ),
    ] {
        let daemon = Daemon::start(Start::Detached);
        let dir = daemon.dir.path().to_path_buf();
        let mut env = isolated(&dir, "second");
        env.push((STAND_IN_DIR.into(), dir.to_str().unwrap().into()));
        env.extend(limits.map(|limits| (JOB_LIMITS.to_string(), limits.to_string())));
        let agent = daemon.start_agent(&stand_in("stand_in_that_starts_a_daemon"), &env);
        let attach = PathBuf::from(pipes(&dir, "second").1);
        let mut second = None;
        let answered = wait_until(WAIT, || {
            second = serving_pid(&daemon.runtime, &attach);
            second.is_some()
        });
        let Some(second) = second.filter(|_| answered) else {
            failures.push(format!(
                "from {from}: the second daemon never answered; its start: {:?}",
                std::fs::read_to_string(dir.join("started"))
            ));
            continue;
        };
        let _reaper = Reaper(vec![second]);

        daemon
            .runtime
            .block_on(daemon.client().stop_agent(&agent))
            .expect("close the pane");
        if !wait_until(Duration::from_secs(10), || !alive(second)) {
            failures.push(format!("from {from}: the second daemon outlived the pane"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The attach endpoint of the deck this stand-in runs in.
fn own_deck() -> PathBuf {
    PathBuf::from(std::env::var_os("DOT_AGENT_DECK_ATTACH_SOCKET").expect("the deck's endpoint"))
}

/// Not a test of its own: the agent of
/// `a_restart_asked_for_in_a_pane_leaves_a_new_daemon_running`. It asks its
/// own deck to restart onto the installed build, confirming what that stops.
#[test]
fn stand_in_that_restarts_its_deck() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let client = DaemonClient::new(own_deck());
    let answer = runtime().block_on(async {
        let mut request = RestartDaemonRequest {
            confirm: None,
            expected_version: None,
            successor: RestartSuccessor::Installed,
        };
        let first = client.restart_daemon(request.clone()).await;
        let Ok(GatedQuery::Answered(RestartDaemonReply::NeedsConfirmation { at_stake, .. })) =
            first
        else {
            return format!("{first:?}");
        };
        request.confirm = Some(at_stake);
        format!("{:?}", client.restart_daemon(request).await)
    });
    publish(&dir, "restart", &answer);
    std::thread::sleep(Duration::from_secs(240));
}

/// Scenario: From inside an agent's pane, ask the deck to restart onto the
/// installed build and confirm it. The old daemon ends and takes the pane with
/// it, the program that asked included; a new daemon must answer all the same,
/// because the old one starts it.
#[test]
fn a_restart_asked_for_in_a_pane_leaves_a_new_daemon_running() {
    let mut daemon = Daemon::start(Start::Detached);
    let dir = daemon.dir.path().to_path_buf();
    let old = daemon.pid;
    daemon.start_agent(
        &stand_in("stand_in_that_restarts_its_deck"),
        &[(STAND_IN_DIR.into(), dir.to_str().unwrap().into())],
    );
    let mut new = None;
    let replaced = wait_until(WAIT, || {
        new = serving_pid(&daemon.runtime, &daemon.attach).filter(|pid| *pid != old);
        new.is_some()
    });
    assert!(
        replaced,
        "no new daemon answered; the old one is running: {}, and answered {:?}",
        alive(old),
        std::fs::read_to_string(dir.join("restart"))
    );
    daemon.pid = new.expect("it answered");
    std::thread::sleep(Duration::from_secs(2));
    assert!(alive(daemon.pid), "the new daemon ended with the old one");
    assert!(!alive(old), "the old daemon is still running");
}

/// Not a test of its own: the agent of
/// `a_client_in_a_pane_does_not_replace_the_daemon_itself`. It asks its own
/// deck's daemon to stop so that this process can start the next one, as the
/// desktop app's Replace does.
#[test]
fn stand_in_that_replaces_its_daemon() {
    use dot_agent_deck::daemon_client::{Endpoint, LocalEndpoint};
    use dot_agent_deck::daemon_upgrade::{DaemonPort as _, WireDaemonPort};
    let Some(dir) = stand_in_dir() else {
        return;
    };
    let runtime = runtime();
    let port = WireDaemonPort::new(
        &Endpoint::Local(LocalEndpoint::at(own_deck())),
        runtime.handle().clone(),
        Box::new(|| Ok(())),
    )
    .expect("a port to the deck");
    let answer = port.restart(&RestartDaemonRequest {
        confirm: None,
        expected_version: None,
        successor: RestartSuccessor::ClientSpawns,
    });
    publish(&dir, "replace", &format!("{answer:?}"));
    std::thread::sleep(Duration::from_secs(240));
}

/// Scenario: Two clients run inside an agent's pane and want to replace the
/// daemon with one they start themselves: the desktop app's Replace, and the
/// TUI of another build, where the user presses `s` to restart. Either would
/// end with the pane before it could start the new daemon, so each must refuse
/// and say to do it outside the deck, and the daemon must still be running.
#[test]
fn a_client_in_a_pane_does_not_replace_the_daemon_itself() {
    let daemon = Daemon::start(Start::Detached);
    let dir = daemon.dir.path().to_path_buf();
    daemon.start_agent(
        &stand_in("stand_in_that_replaces_its_daemon"),
        &[(STAND_IN_DIR.into(), dir.to_str().unwrap().into())],
    );
    let replace = written(&dir, "replace");
    assert!(replace.contains(REFUSED), "Replace: {replace}");

    let tui = daemon.start_agent(
        &format!("\"{}\"", env!("CARGO_BIN_EXE_dot-agent-deck")),
        &[(
            "DOT_AGENT_DECK_BUILD_ID_OVERRIDE".into(),
            "another-build".into(),
        )],
    );
    let mut pane = daemon.pane(&tui);
    pane.wait_for("another-build", WAIT)
        .expect("the question about the other build");
    pane.wait_for("estart", WAIT).expect("its choices");
    // Once the prompt reads keys; one typed earlier is kept for it.
    pane.type_bytes(b"s");
    pane.wait_for(REFUSED, WAIT).expect("the TUI's refusal");
    assert_eq!(
        serving_pid(&daemon.runtime, &daemon.attach),
        Some(daemon.pid),
        "the daemon did not survive"
    );
}

/// How a client that would end with the daemon it replaces begins its refusal.
const REFUSED: &str = "Nothing was stopped";
