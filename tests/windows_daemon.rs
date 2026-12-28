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

#[path = "support/windows_deck.rs"]
mod windows_deck;

use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, RestartDaemonRequest};
use dot_agent_deck::daemon_protocol::{RestartDaemonReply, RestartSuccessor};
use windows_deck::process_identity::Reaper;
use windows_deck::*;
use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, DETACHED_PROCESS};

/// The limits of a job a stand-in puts itself into first; set only for one.
const JOB_LIMITS: &str = "DAD_TEST_JOB_LIMITS";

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
        if serving(&daemon.runtime, &daemon.attach) != Some(daemon.process) {
            failures.push(format!("{how:?}: the daemon did not survive the Ctrl-C"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Scenario: Ask whether this process runs, then ask the same of its pid with
/// another start, as an ended process whose pid went to a new one has. Only the
/// first runs, and ending the second ends nothing.
#[test]
fn a_reused_pid_is_not_the_process_that_had_it() {
    let current = Process::current();
    assert!(current.runs());
    assert_eq!(current.to_string().parse(), Ok(current));
    let earlier = Process {
        born: current.born - 1,
        ..current
    };
    assert!(!earlier.runs());
    earlier.end();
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

/// Not a test of its own: started by [`stand_in_with_background_processes`].
/// Leaves a process running in the background, writes which it is and ends.
#[test]
fn stand_in_that_leaves_a_process() {
    let Some(dir) = stand_in_dir() else {
        return;
    };
    #[allow(clippy::zombie_processes, reason = "it has to outlive this one")]
    let left = background(0).expect("a background process");
    let left = Process::of(left.id()).expect("the process it left");
    publish(&dir, "grandchild", &left.to_string());
}

/// Not a test of its own: the agent of
/// `killing_the_daemon_ends_its_agents_processes`. It leaves a detached
/// grandchild running whose parent is gone, tries to start a process outside
/// its job, writes which process it is itself and how that went, and stays.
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
        Ok(child) => format!("started {}", Process::of(child.id()).expect("it started")),
        Err(e) => format!("refused {}", e.raw_os_error().unwrap_or_default()),
    };
    publish(&dir, "outside", &outside);
    publish(&dir, "agent", &Process::current().to_string());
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
    let agent: Process = written(&dir, "agent").parse().unwrap();
    let grandchild: Process = written(&dir, "grandchild").parse().unwrap();
    let outside = written(&dir, "outside");
    let mut reaper = Reaper(vec![agent, grandchild]);
    reaper.0.extend(
        outside
            .strip_prefix("started ")
            .map(|process| process.parse::<Process>().expect("a process")),
    );
    assert_eq!(
        outside,
        format!("refused {ERROR_ACCESS_DENIED}"),
        "a program must not be able to leave its agent's job"
    );
    assert!(agent.runs() && grandchild.runs(), "precondition: both run");

    daemon.kill();
    let gone = wait_until(Duration::from_secs(10), || {
        !agent.runs() && !grandchild.runs()
    });
    assert!(
        gone,
        "10 s after the daemon was killed the agent is running: {}, the process it left: {}",
        agent.runs(),
        grandchild.runs()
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
            second = serving(&daemon.runtime, &attach);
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
        if !wait_until(Duration::from_secs(10), || !second.runs()) {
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
    let old = daemon.process;
    daemon.start_agent(
        &stand_in("stand_in_that_restarts_its_deck"),
        &[(STAND_IN_DIR.into(), dir.to_str().unwrap().into())],
    );
    let mut new = None;
    let replaced = wait_until(WAIT, || {
        new = serving(&daemon.runtime, &daemon.attach).filter(|process| *process != old);
        new.is_some()
    });
    assert!(
        replaced,
        "no new daemon answered; the old one is running: {}, and answered {:?}",
        old.runs(),
        std::fs::read_to_string(dir.join("restart"))
    );
    daemon.process = new.expect("it answered");
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        daemon.process.runs(),
        "the new daemon ended with the old one"
    );
    assert!(!old.runs(), "the old daemon is still running");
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
        serving(&daemon.runtime, &daemon.attach),
        Some(daemon.process),
        "the daemon did not survive"
    );
}

/// How a client that would end with the daemon it replaces begins its refusal.
const REFUSED: &str = "Nothing was stopped";
