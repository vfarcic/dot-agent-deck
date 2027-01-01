//! PRD #1666 part 3 (Q35-14b's review, Q84): an installed generation's
//! observer (`src/composer_probe/observe.rs`) on real processes, its own
//! thread running: a temporary instance whose helper copy is a copy of
//! `/bin/sh` that blocks reading a FIFO, so a "helper" is a live process
//! running the helper copy and never `exec`s anything else; connections
//! registered by a real pidfd standing in for `SO_PEERPIDFD`; markers
//! written into `inv/G/` as a helper writes them; and an agent `A` launched
//! as the deck launches a direct one, so the permission settles and the
//! child scan runs. Every process a test starts is killed by its captured
//! handle or pid.

#![cfg(target_os = "linux")]

use std::ffi::OsString;
use std::fs::{File, OpenOptions, Permissions};
use std::io::Write;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use dot_agent_deck::composer_probe::Permission;
use dot_agent_deck::composer_probe::epoch::GenerationInput;
use dot_agent_deck::composer_probe::install::{Originals, PaneClass, ProbeAgent, install};
use dot_agent_deck::composer_probe::instance::{
    DaemonId, Instance, InstanceReader, open_root, splittable,
};
use dot_agent_deck::composer_probe::observe::{
    Bell, ControlOp, ControlRefusal, DRAIN_RETRIES, E2_AFTER, Observer, SCAN_PERIOD, Spawned,
};
use dot_agent_deck::composer_probe::record::{
    Attribution, Decision, NotConsumed, RecordKey, Settlement,
};
use dot_agent_deck::doorbell_activation::{
    EditorProbe, EditorSelection, ExportShape, KeymapSource, LatchedRelease, Measurement,
    PasteToggles,
};
use dot_agent_deck::event::{
    AgentType, ComposerClaim, ComposerDecision, ComposerInvocationRequest,
};
use semver::Version;
use spec::spec;

const G: u64 = 7;

/// When this test binary runs as a helper copy with this variable naming a
/// directory, it holds itself where a helper is partway through its
/// `execve(2)`: running the helper copy (its `/proc/<pid>/exe` already names
/// it) with no argv published yet (its `/proc/<pid>/cmdline` reads empty).
/// Once it holds there it writes its pid to `<dir>/ready`; it leaves that
/// state when `<dir>/release` is written, then stays alive.
const HOLD_MID_EXEC: &str = "DOT_AGENT_DECK_TEST_HOLD_MID_EXEC";

/// When a copy of this test binary runs with this variable set, it is an
/// agent that takes any arguments and only stays alive.
const STAND_IN: &str = "DOT_AGENT_DECK_TEST_STAND_IN";

/// [`STAND_IN`]: alive until killed, and for two minutes at most.
fn stand_in() -> ! {
    // SAFETY: plain calls; `SIGALRM`'s default action ends the process.
    unsafe { libc::alarm(120) };
    loop {
        unsafe { libc::pause() };
    }
}

ctor::declarative::ctor! {
    /// The helper-copy role of this test binary: see [`HOLD_MID_EXEC`]. The
    /// test process itself returns at once.
    #[ctor(unsafe)]
    fn helper_copy_role_before_main() {
        if let Some(dir) = std::env::var_os(HOLD_MID_EXEC) {
            hold_mid_exec(Path::new(&dir));
        }
        if std::env::var_os(STAND_IN).is_some() {
            stand_in();
        }
    }
}

/// `/proc/self/stat`'s fields, indexed by their 1-based field numbers.
fn own_stat_fields() -> Vec<u64> {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let mut fields = vec![0, 0, 0];
    fields.extend(
        stat[stat.rfind(')').unwrap() + 2..]
            .split_whitespace()
            .map(|f| f.parse::<u64>().unwrap_or(0)),
    );
    fields
}

/// `struct prctl_mm_map` from `<linux/prctl.h>`, which `libc` doesn't
/// export.
#[repr(C)]
struct PrctlMmMap {
    start_code: u64,
    end_code: u64,
    start_data: u64,
    end_data: u64,
    start_brk: u64,
    brk: u64,
    start_stack: u64,
    arg_start: u64,
    arg_end: u64,
    env_start: u64,
    env_end: u64,
    auxv: *mut u64,
    auxv_size: u32,
    exe_fd: u32,
}

/// Point this process's argv at `[start, end)` with `PR_SET_MM_MAP`, which
/// an unprivileged process may do to itself while it changes no executable.
/// An empty range is what `/proc/<pid>/cmdline` shows before `execve(2)`
/// has published the new argv.
fn set_own_argv(start: u64, end: u64) -> std::io::Result<()> {
    let f = own_stat_fields();
    let map = PrctlMmMap {
        start_code: f[26],
        end_code: f[27],
        start_data: f[45],
        end_data: f[46],
        start_brk: f[47],
        // SAFETY: `sbrk(0)` only reads the current break.
        brk: unsafe { libc::sbrk(0) } as u64,
        start_stack: f[28],
        arg_start: start,
        arg_end: end,
        env_start: f[50],
        env_end: f[51],
        auxv: std::ptr::null_mut(),
        auxv_size: 0,
        exe_fd: u32::MAX,
    };
    // SAFETY: `map` is a complete `prctl_mm_map` that outlives the call.
    let r = unsafe {
        libc::prctl(
            libc::PR_SET_MM,
            libc::PR_SET_MM_MAP,
            &map as *const PrctlMmMap,
            std::mem::size_of::<PrctlMmMap>(),
            0,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn hold_mid_exec(dir: &Path) -> ! {
    // SAFETY: `prctl(PR_SET_PDEATHSIG, SIGKILL)` on this process: it goes
    // when `A`, its parent, does.
    unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
    let f = own_stat_fields();
    let (start, end) = (f[48], f[49]);
    if let Err(error) = set_own_argv(start, start) {
        let _ = std::fs::write(dir.join("failed"), error.to_string());
        std::process::exit(1);
    }
    // Tell the test this process has reached its hold: until now its
    // `/proc/<pid>/cmdline` could also read empty because the real
    // `execve(2)` had not yet published the argv it was started with, which
    // a scan would then see. Written aside and renamed, so `ready` never
    // holds a partial pid.
    let staged = dir.join("ready.staged");
    if let Err(error) = std::fs::write(&staged, std::process::id().to_string())
        .and_then(|()| std::fs::rename(&staged, dir.join("ready")))
    {
        let _ = std::fs::write(dir.join("failed"), error.to_string());
        std::process::exit(1);
    }
    let _ = std::fs::read(dir.join("release"));
    if let Err(error) = set_own_argv(start, end) {
        let _ = std::fs::write(dir.join("failed"), error.to_string());
        std::process::exit(1);
    }
    loop {
        // SAFETY: `pause(2)` has no preconditions.
        unsafe { libc::pause() };
    }
}

/// The release the latch reports, the one the e2e stand-ins draw for Claude.
fn release() -> Version {
    Version::new(2, 1, 310)
}

/// An editor-probe record for that release, as the `e2e` build assumes one.
fn assumed() -> &'static [(AgentType, Version, EditorProbe<'static>)] {
    static ASSUMED: OnceLock<Vec<(AgentType, Version, EditorProbe<'static>)>> = OnceLock::new();
    ASSUMED.get_or_init(|| {
        vec![(
            AgentType::ClaudeCode,
            release(),
            EditorProbe {
                export: ExportShape::ClaudeTmpdir,
                selection: EditorSelection::ClaudeCode,
                paste_toggles: PasteToggles {
                    disables: 1,
                    enables: 1,
                },
                keymap_sources: &[KeymapSource::ClaudeKeybindings],
                keymap_loaded_at_start: Measurement::Verified(()),
                inert_candidates: &[],
                pasted_bel_is_text: Measurement::Absent,
            },
        )]
    })
}

fn tempdir() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("observer")
        .rand_bytes(8)
        .tempdir_in(std::env::temp_dir())
        .unwrap();
    assert!(splittable(dir.path()), "{}", dir.path().display());
    std::fs::set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
    assert!(
        open_root(dir.path()).is_ok(),
        "{} passes through a directory another user could change: point TMPDIR at one that doesn't",
        dir.path().display()
    );
    dir
}

fn start_of(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let after = &stat[stat.rfind(')').unwrap() + 1..];
    after.split_whitespace().nth(19).unwrap().parse().unwrap()
}

fn key_of(pid: u32) -> RecordKey {
    RecordKey {
        pid,
        start: start_of(pid),
    }
}

fn pidfd(pid: u32) -> OwnedFd {
    // SAFETY: `pidfd_open(pid, 0)`; a non-negative result is a new
    // descriptor we own.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    assert!(fd >= 0, "pidfd_open({pid})");
    // SAFETY: just opened, owned by nothing else.
    unsafe { OwnedFd::from_raw_fd(fd as i32) }
}

fn alive(child: &mut Child) -> bool {
    child.try_wait().unwrap().is_none()
}

fn wait_for(budget: Duration, mut done: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + budget;
    while Instant::now() < until {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

fn request(decision: ComposerDecision) -> ComposerInvocationRequest {
    ComposerInvocationRequest {
        pane_id: "p".into(),
        token: None,
        generation: G,
        decision,
        claim: Some(ComposerClaim::Owned),
        seg_seen: Some(0),
        native_seen: Some(0),
        argv: vec!["/tmp/claude-1000/claude-prompt-1.md".into()],
    }
}

/// A temporary instance with generation `G` installed for a direct Claude
/// and its observer running.
struct Harness {
    dir: tempfile::TempDir,
    instance: Instance,
    observer: Arc<Observer>,
    /// Every process the test started, killed when the harness goes.
    started: Vec<Child>,
    /// The agent the deck's shell forked, which isn't the test's own child:
    /// killed through its pidfd when the harness goes.
    forked: Option<OwnedFd>,
}

impl Harness {
    /// `agent` gives the launch from the helper copy's path: `A`'s argv,
    /// executed by the test as the deck executes a direct command, or none.
    fn start(agent: impl FnOnce(&Path) -> Option<Vec<OsString>>) -> Harness {
        Harness::start_on(None, None, agent)
    }

    /// [`Harness::start`] with the helper copy made from `helper` rather
    /// than `/bin/sh`.
    fn start_with_helper(
        helper: &Path,
        agent: impl FnOnce(&Path) -> Option<Vec<OsString>>,
    ) -> Harness {
        Harness::start_from(helper, None, None, agent)
    }

    /// [`Harness::start`] with `path` as the agent's `PATH` (Q85), and `A`
    /// executed as `execvp` executes its program word from the directory
    /// `run_from`: the file of that name there, the word as `argv[0]`.
    fn start_on(
        path: Option<&Path>,
        run_from: Option<&Path>,
        agent: impl FnOnce(&Path) -> Option<Vec<OsString>>,
    ) -> Harness {
        Harness::start_from(Path::new("/bin/sh"), path, run_from, agent)
    }

    /// [`Harness::start_on`] with the helper copy made from `helper`.
    fn start_from(
        helper: &Path,
        path: Option<&Path>,
        run_from: Option<&Path>,
        agent: impl FnOnce(&Path) -> Option<Vec<OsString>>,
    ) -> Harness {
        let env = path
            .map(|dir| ("PATH".to_string(), dir.to_str().unwrap().to_string()))
            .into_iter()
            .collect();
        Harness::observe(helper, env, |helper| {
            let launch = agent(helper)?;
            let program = match run_from {
                Some(dir) => dir.join(&launch[0]),
                None => PathBuf::from(&launch[0]),
            };
            let a = Command::new(program)
                .arg0(&launch[0])
                .args(&launch[1..])
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            let cmdline = format!("/proc/{}/cmdline", a.id());
            assert!(wait_for(Duration::from_secs(5), || std::fs::read(&cmdline)
                .is_ok_and(|c| c.starts_with(launch[0].as_encoded_bytes()))));
            Some((launch, a))
        })
    }

    /// An observer over the PTY child `start` started: it gets the helper
    /// copy's path and answers the launch the deck records (its argv) and
    /// the running child, or none. `env` is what the deck set for the spawn.
    fn observe(
        helper: &Path,
        env: Vec<(String, String)>,
        start: impl FnOnce(&Path) -> Option<(Vec<OsString>, Child)>,
    ) -> Harness {
        let dir = tempdir();
        let daemon = DaemonId {
            pid: std::process::id(),
            start: start_of(std::process::id()),
            boot: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".to_string(),
            nonce: "00112233445566778899aabbccddeeff".to_string(),
        };
        let instance = Instance::create(
            &dir.path().join("state").join("editor"),
            daemon,
            &mut File::open(helper).unwrap(),
        )
        .unwrap();
        let mut installation = install(
            &instance,
            PaneClass::Direct(ProbeAgent::Claude),
            &G.to_string(),
            &Originals::default(),
        )
        .unwrap();
        let mut started = Vec::new();
        let mut launch = Vec::new();
        let child = start(instance.helper()).map(|(argv, a)| {
            launch = argv;
            let pid = a.id();
            started.push(a);
            (pid, start_of(pid))
        });
        installation.set_launch(launch);
        let bell: Arc<OnceLock<Arc<Bell>>> = Arc::new(OnceLock::new());
        let observer = Observer::start(
            installation,
            Spawned {
                agent_id: G.to_string(),
                agent: Some(AgentType::ClaudeCode),
                env,
                child,
                input: Arc::new(GenerationInput::default()),
                latch: Box::new(|_| LatchedRelease::Known(release())),
                assumed: assumed(),
            },
            &bell,
        )
        .expect("observer");
        Harness {
            dir,
            instance,
            observer,
            started,
            forked: None,
        }
    }

    fn inv(&self) -> PathBuf {
        self.instance.dir().join("inv").join(G.to_string())
    }

    fn fifo(&self, name: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        path
    }

    /// A live process running `program` as `sh -c 'read x < fifo'`: blocked
    /// in a builtin, never `exec`ing anything else.
    fn blocked(&mut self, program: &Path, name: &str) -> u32 {
        let fifo = self.fifo(name);
        let child = Command::new(program)
            .args(["-c", "read x < \"$0\""])
            .arg(&fifo)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        self.started.push(child);
        let program = std::fs::canonicalize(program).unwrap();
        assert!(wait_for(Duration::from_secs(5), || std::fs::read_link(
            format!("/proc/{pid}/exe")
        )
        .is_ok_and(|exe| exe == program)));
        pid
    }

    fn helper(&mut self, name: &str) -> u32 {
        let program = self.instance.helper().to_path_buf();
        self.blocked(&program, name)
    }

    fn process(&mut self, pid: u32) -> &mut Child {
        self.started.iter_mut().find(|c| c.id() == pid).unwrap()
    }

    /// Write `pid`'s marker as a helper creates one: exclusively and
    /// 0600 by the `open(2)` that makes it, its mode then set on that
    /// descriptor, never again by path. The observer applies a marker and
    /// renames it `.seen` when a pass lists it, so the name can be
    /// gone before a second call by path reaches it.
    fn marker(&self, pid: u32, decision: &str) {
        let name = format!("{pid}-{}-{decision}-0-0", start_of(pid));
        let path = self.inv().join(name);
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        file.set_permissions(Permissions::from_mode(0o600)).unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.observer.stop();
        if let Some(forked) = &self.forked {
            // SAFETY: `pidfd_send_signal(fd, SIGKILL, NULL, 0)` on a pidfd
            // the harness holds: it signals only the process it names.
            unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    std::os::fd::AsRawFd::as_raw_fd(forked),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
            }
        }
        for child in &mut self.started {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Scenario: Start an observer, connect two live helper copies by their pidfds and have one declare `Armed` and the other `Unarmed`, then write armed markers naming an unrelated live process and a third helper copy that never connected. Past E2's bound only the connected `Armed` helper is killed, by `SIGKILL`; the unrelated process, the marker-named helper and the editor-bearing helper all live on, though each marker's decision was recorded.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_e2_signals_only_a_helper_the_daemon_attested() {
    let mut h = Harness::start(|_| None);
    let armed = h.helper("armed");
    let editor = h.helper("editor");
    let named = h.helper("named");
    let stranger = h.blocked(Path::new("/bin/sh"), "stranger");

    let armed_conn = h.observer.connect(Ok(Some(pidfd(armed)))).expect("helper");
    let editor_conn = h.observer.connect(Ok(Some(pidfd(editor)))).expect("helper");
    assert!(
        h.observer.connect(Ok(Some(pidfd(stranger)))).is_none(),
        "not the helper copy: no capability"
    );
    h.observer
        .invocation(&armed_conn, &request(ComposerDecision::Armed));
    h.observer
        .invocation(&editor_conn, &request(ComposerDecision::Unarmed));
    h.marker(stranger, "armed");
    h.marker(named, "armed");
    let input = h.observer.input();
    assert!(
        wait_for(Duration::from_secs(5), || [stranger, named].iter().all(
            |p| {
                input
                    .record(key_of(*p))
                    .is_some_and(|r| r.decision == Some(Decision::Armed))
            }
        )),
        "each marker's decision is recorded"
    );

    assert!(
        wait_for(E2_AFTER + Duration::from_secs(5), || !alive(
            h.process(armed)
        )),
        "the attested armed helper is killed past its bound"
    );
    let status = h.process(armed).wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
    // Every other one is past its bound by now too.
    std::thread::sleep(Duration::from_secs(1));
    for pid in [stranger, named, editor] {
        assert!(alive(h.process(pid)), "{pid} must not be signalled");
    }
    drop((armed_conn, editor_conn));
}

/// Scenario: A helper's `Unarmed` invocation is recorded and its connection closed, then `inv/G/` is filled past what a pass reads and the helper killed: its exit is observed but the record isn't drained while the read overflows, for as long as this test waits, which is well within the drain's retries; once the extra names go it drains in the ordinary way and is pruned. The same with `inv/G/` moved away (a failed read) instead: not drained until it is back.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_an_overflowed_or_failed_marker_read_is_no_drain() {
    let mut h = Harness::start(|_| None);
    let input = h.observer.input();

    // Overflow.
    let helper = h.helper("overflow");
    let key = key_of(helper);
    let conn = h.observer.connect(Ok(Some(pidfd(helper)))).unwrap();
    h.observer
        .invocation(&conn, &request(ComposerDecision::Unarmed));
    drop(conn);
    let junk: Vec<PathBuf> = (0..300)
        .map(|i| h.inv().join(format!("junk-{i}")))
        .collect();
    for path in &junk {
        std::fs::write(path, b"").unwrap();
    }
    h.process(helper).kill().unwrap();
    h.process(helper).wait().unwrap();
    assert!(wait_for(Duration::from_secs(5), || input
        .record(key)
        .is_some_and(|r| r.exit_observed.is_some())));
    std::thread::sleep(SCAN_PERIOD * 20);
    let r = input.record(key).expect("kept while the read overflows");
    assert!(!r.drained, "an overflowed read is no drain");
    for path in &junk {
        std::fs::remove_file(path).unwrap();
    }
    assert!(
        wait_for(Duration::from_secs(5), || input
            .record(key)
            .is_none_or(|r| r.drained)),
        "drained once the read is complete"
    );
    let fact = h.observer.exit_fact(key).unwrap();
    assert_eq!(fact.decision, Some(Decision::Unarmed));

    // A failed read.
    let helper = h.helper("failed");
    let key = key_of(helper);
    let conn = h.observer.connect(Ok(Some(pidfd(helper)))).unwrap();
    h.observer
        .invocation(&conn, &request(ComposerDecision::Unarmed));
    drop(conn);
    let away = h.inv().with_extension("away");
    std::fs::rename(h.inv(), &away).unwrap();
    h.process(helper).kill().unwrap();
    h.process(helper).wait().unwrap();
    assert!(wait_for(Duration::from_secs(5), || input
        .record(key)
        .is_some_and(|r| r.exit_observed.is_some())));
    std::thread::sleep(SCAN_PERIOD * 20);
    assert!(
        !input.record(key).expect("kept").drained,
        "a failed read is no drain"
    );
    std::fs::rename(&away, h.inv()).unwrap();
    assert!(wait_for(Duration::from_secs(5), || input
        .record(key)
        .is_none_or(|r| r.drained)));
}

/// Scenario: With `inv/G/` kept past what a pass reads, a killed helper's drain is retried until its bound and then given up: the record is drained but kept, its markers not taken as deleted, and it is still there after the extra names go.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_drain_still_unread_after_its_retries_is_given_up_and_kept() {
    let mut h = Harness::start(|_| None);
    let input = h.observer.input();
    let helper = h.helper("bounded");
    let key = key_of(helper);
    let conn = h.observer.connect(Ok(Some(pidfd(helper)))).unwrap();
    h.observer
        .invocation(&conn, &request(ComposerDecision::Unarmed));
    drop(conn);
    let junk: Vec<PathBuf> = (0..300)
        .map(|i| h.inv().join(format!("junk-{i}")))
        .collect();
    for path in &junk {
        std::fs::write(path, b"").unwrap();
    }
    h.process(helper).kill().unwrap();
    h.process(helper).wait().unwrap();
    assert!(
        wait_for(SCAN_PERIOD * (DRAIN_RETRIES + 100), || input
            .record(key)
            .is_some_and(|r| r.drained)),
        "given up after its retries"
    );
    for path in &junk {
        std::fs::remove_file(path).unwrap();
    }
    std::thread::sleep(SCAN_PERIOD * 20);
    assert!(
        input.record(key).is_some(),
        "an uncertain drain infers no deletion"
    );
}

/// Scenario: Launch `A` as the deck launches a direct Claude, with two helper copies as its children, and start four control publications alongside the observer's own settlement (not forced to overlap it): the permission settles `Armable` once, `A` stays bound and `gen-G` names it. The scan records both helpers; each gets a registered connection and is killed. The connection carrying a decision still in flight keeps the drain waiting past the read deadline until that `Unarmed` decision is applied and the connection closes, so the exit settles `NotConsumed(Unarmed)`; the control connection, with nothing in flight, closes at its deadline and its helper's exit settles with no decision.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_decision_in_flight_at_the_exit_is_applied_before_the_drain() {
    let bin = tempdir();
    let agent_exe = bin.path().join("claude");
    std::fs::copy("/bin/sh", &agent_exe).unwrap();
    std::fs::set_permissions(&agent_exe, Permissions::from_mode(0o700)).unwrap();
    let fifos = bin.path().join("fifos");
    std::fs::create_dir(&fifos).unwrap();
    for name in ["in-flight", "quiet"] {
        let c = std::ffi::CString::new(fifos.join(name).as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    }
    let h = Harness::start(|helper| {
        Some(vec![
            agent_exe.clone().into(),
            "-c".into(),
            "\"$1\" -c 'read x < \"$0\"' \"$2\" & \"$1\" -c 'read x < \"$0\"' \"$3\" & wait".into(),
            "a".into(),
            helper.into(),
            fifos.join("in-flight").into(),
            fifos.join("quiet").into(),
        ])
    });

    let racers: Vec<_> = (0..4)
        .map(|_| {
            let observer = Arc::clone(&h.observer);
            std::thread::spawn(move || observer.control(G, ControlOp::Publish))
        })
        .collect();
    for racer in racers {
        assert_eq!(racer.join().unwrap(), Ok(1), "published once, idempotently");
    }
    assert_eq!(h.observer.permission(), Permission::Armable);
    let a = h.started[0].id();
    let bound = h.observer.bound_agent().expect("A stays bound");
    assert_eq!(bound.pid, a);
    let reader = InstanceReader::open(h.instance.dir()).unwrap();
    assert_eq!(reader.identity(&G.to_string()), Some(bound));

    // Both helpers, as `A`'s children, recorded by the scan.
    let helper_id = std::fs::read_link(h.instance.helper()).unwrap_or(h.instance.helper().into());
    let mut helpers = Vec::new();
    assert!(wait_for(Duration::from_secs(10), || {
        helpers = std::fs::read_to_string(format!("/proc/{a}/task/{a}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|p| p.parse::<u32>().ok())
            .filter(|p| std::fs::read_link(format!("/proc/{p}/exe")).is_ok_and(|e| e == helper_id))
            .collect();
        helpers.len() == 2
    }));
    let input = h.observer.input();
    assert!(wait_for(Duration::from_secs(5), || helpers
        .iter()
        .all(|p| input.record(key_of(*p)).is_some())));
    let (in_flight, quiet) = (helpers[0], helpers[1]);
    let (in_flight_key, quiet_key) = (key_of(in_flight), key_of(quiet));
    let busy = h.observer.connect(Ok(Some(pidfd(in_flight)))).unwrap();
    let idle = h.observer.connect(Ok(Some(pidfd(quiet)))).unwrap();

    for pid in [in_flight, quiet] {
        // SAFETY: a pid this test captured, of a process alive until now.
        assert_eq!(unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) }, 0);
    }
    assert!(wait_for(Duration::from_secs(5), || [
        in_flight_key,
        quiet_key
    ]
    .iter()
    .all(|k| input
        .record(*k)
        .is_some_and(|r| r.exit_observed.is_some()))));
    // Each connection learns its helper's exit and its read deadline passes.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), busy.read_deadline())
            .await
            .expect("read deadline");
        tokio::time::timeout(Duration::from_secs(2), idle.read_deadline())
            .await
            .expect("read deadline");
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !input.record(in_flight_key).unwrap().drained,
        "no timer drains an open connection"
    );

    // The control: nothing pending at its deadline, so its reader closes it.
    drop(idle);
    assert!(wait_for(Duration::from_secs(5), || h
        .observer
        .exit_fact(quiet_key)
        .is_some()));
    let quiet_fact = h.observer.exit_fact(quiet_key).unwrap();
    assert_eq!(quiet_fact.decision, None);
    assert_eq!(
        quiet_fact.settlement,
        Settlement::NotConsumed(NotConsumed::Unproven)
    );
    assert!(!input.record(in_flight_key).unwrap().drained);

    // The decision in flight is applied, then its connection closes.
    h.observer
        .invocation(&busy, &request(ComposerDecision::Unarmed));
    drop(busy);
    assert!(wait_for(Duration::from_secs(5), || h
        .observer
        .exit_fact(in_flight_key)
        .is_some()));
    let fact = h.observer.exit_fact(in_flight_key).unwrap();
    assert_eq!(fact.decision, Some(Decision::Unarmed));
    assert_eq!(
        fact.settlement,
        Settlement::NotConsumed(NotConsumed::Unarmed)
    );
}

/// A native install's layout (Q85): two versioned executables, and `claude`
/// on the agent's `PATH` a symlink to version `named`. `A` is launched as the
/// deck launches a direct `claude`, blocked reading a FIFO, and the file it
/// runs is version `runs`: from that `PATH` when the two are the same, and
/// from another directory's `claude` symlink when they aren't.
fn native_install(named: &str, runs: &str) -> (tempfile::TempDir, Harness) {
    let bin = tempdir();
    let versions = bin.path().join("versions");
    std::fs::create_dir(&versions).unwrap();
    for version in ["2.1.309", "2.1.310"] {
        let exe = versions.join(version);
        std::fs::copy("/bin/sh", &exe).unwrap();
        std::fs::set_permissions(&exe, Permissions::from_mode(0o700)).unwrap();
    }
    let path = bin.path().join("path");
    std::fs::create_dir(&path).unwrap();
    std::os::unix::fs::symlink(versions.join(named), path.join("claude")).unwrap();
    let run_from = if runs == named {
        path.clone()
    } else {
        let other = bin.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(versions.join(runs), other.join("claude")).unwrap();
        other
    };
    let fifo = bin.path().join("fifo");
    let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    let h = Harness::start_on(Some(&path), Some(&run_from), |_| {
        Some(vec![
            "claude".into(),
            "-c".into(),
            "read x < \"$0\"".into(),
            fifo.clone().into(),
        ])
    });
    (bin, h)
}

/// Scenario: Lay Claude out as its native installer does, `claude` on the agent's `PATH` a symlink to a versioned executable, and launch it by that name as the deck launches a direct Claude: `A` binds to the launched process, so a control publication succeeds. The control: the symlink on `PATH` names another version than the one the launched process runs, and nothing binds, so the publication is refused and no `A` is bound.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_native_install_binds_through_its_path_symlink() {
    let (_bin, h) = native_install("2.1.310", "2.1.310");
    assert_eq!(h.observer.control(G, ControlOp::Publish), Ok(1));
    assert_eq!(h.observer.permission(), Permission::Armable);
    let bound = h
        .observer
        .bound_agent()
        .expect("A binds through the symlink");
    assert_eq!(bound.pid, h.started[0].id());

    let (_bin, h) = native_install("2.1.309", "2.1.310");
    assert!(
        matches!(
            h.observer.control(G, ControlOp::Publish),
            Err(ControlRefusal::Permission(_))
        ),
        "nothing published while no A is bound"
    );
    assert!(h.observer.bound_agent().is_none());
}

/// The deck executable the shims of [`OuterDecks`] run.
const DECK: &str = env!("CARGO_BIN_EXE_dot-agent-deck");

/// What the stand-in agent runs, blocked reading the FIFO named after it.
const BLOCKED: [&str; 2] = ["-c", "read x < \"$0\""];

/// A machine on which other decks run (issue #2915): their telemetry shim
/// directories as a deck installs them, and the real `claude` as its native
/// installer lays it out, a symlink to a versioned executable.
struct OuterDecks {
    root: tempfile::TempDir,
    /// The first other deck's shim directory, and the second's.
    shims: [PathBuf; 2],
    /// The directory on `PATH` that holds the real `claude`.
    bin: PathBuf,
    /// The executable that `claude` runs.
    real: PathBuf,
    fifo: PathBuf,
}

impl OuterDecks {
    fn new() -> OuterDecks {
        let root = tempdir();
        let shims = ["first", "second"].map(|deck| {
            dot_agent_deck::telemetry::shim::install(&root.path().join(deck), DECK).unwrap()
        });
        let fifo = root.path().join("fifo");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (bin, real) = install_claude(root.path(), "real", Path::new("/bin/sh"));
        OuterDecks {
            root,
            shims,
            bin,
            real,
            fifo,
        }
    }

    fn shim(&self, deck: usize) -> PathBuf {
        self.shims[deck].join("claude")
    }

    /// `word` with the stand-in agent's arguments: what the deck records as
    /// the launch, and, with another `argv[0]`, what the agent runs with.
    fn argv(&self, word: impl Into<OsString>) -> Vec<OsString> {
        let mut argv = vec![word.into()];
        argv.extend(BLOCKED.map(OsString::from));
        argv.push(self.fifo.clone().into());
        argv
    }

    /// The environment the deck sets for a spawn: `dirs` as its `PATH`, and
    /// `extra`.
    fn env(&self, dirs: &[&Path], extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let path = std::env::join_paths(dirs).unwrap().into_string().unwrap();
        std::iter::once(("PATH", &*path))
            .chain(extra.iter().copied())
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    /// The deck under test launches `launch` with `dirs` as its `PATH`, and
    /// the kernel, the shell and the shims do the rest: what runs in the end
    /// is whatever they `exec`. `program` is the file the launch's program
    /// word names on that `PATH`.
    fn launched(&self, dirs: &[&Path], launch: Vec<OsString>, program: &Path) -> Harness {
        self.launched_with(dirs, &[], launch, program, &self.real)
    }

    /// [`Self::launched`] with `extra` in the spawn's environment too, and
    /// `real` the executable that runs in the end.
    fn launched_with(
        &self,
        dirs: &[&Path],
        extra: &[(&str, &str)],
        launch: Vec<OsString>,
        program: &Path,
        real: &Path,
    ) -> Harness {
        let env = self.env(dirs, extra);
        let mut forked = None;
        let mut h = Harness::observe(Path::new("/bin/sh"), env.clone(), |_| {
            let child = Command::new(program)
                .arg0(&launch[0])
                .args(&launch[1..])
                .env_clear()
                .envs(env)
                .env(STAND_IN, "1")
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id();
            assert!(
                wait_for(Duration::from_secs(20), || runs(pid, real).is_some()),
                "the shims never ran the real claude for {launch:?}"
            );
            forked = runs(pid, real).filter(|agent| *agent != pid).map(pidfd);
            Some((launch, child))
        });
        h.forked = forked;
        h
    }

    /// The deck under test recorded `launch` with `dirs` as its `PATH`, and
    /// its PTY child is a process running `exe` with `argv`, however it got
    /// there.
    fn recorded(
        &self,
        dirs: &[&Path],
        launch: Vec<OsString>,
        exe: &Path,
        argv: Vec<OsString>,
    ) -> Harness {
        self.recorded_with(dirs, &[], launch, exe, argv)
    }

    /// [`Self::recorded`] with `extra` in the spawn's environment too.
    fn recorded_with(
        &self,
        dirs: &[&Path],
        extra: &[(&str, &str)],
        launch: Vec<OsString>,
        exe: &Path,
        argv: Vec<OsString>,
    ) -> Harness {
        Harness::observe(Path::new("/bin/sh"), self.env(dirs, extra), |_| {
            let child = Command::new(exe)
                .arg0(&argv[0])
                .args(&argv[1..])
                .env_clear()
                .env(STAND_IN, "1")
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            let pid = child.id();
            assert!(wait_for(Duration::from_secs(5), || runs(pid, exe) == Some(pid)));
            Some((launch, child))
        })
    }
}

/// A case for [`OuterDecks::recorded`]: its name, the `PATH`'s directories,
/// the launch, and the executable and argv of the process.
type Recorded<'a> = (
    String,
    Vec<&'a Path>,
    Vec<OsString>,
    &'a Path,
    Vec<OsString>,
);

/// `<root>/<name>/claude`, a symlink to a versioned executable beside it, as
/// the native installer lays Claude out: the directory and the executable, a
/// copy of `runs`.
fn install_claude(root: &Path, name: &str, runs: &Path) -> (PathBuf, PathBuf) {
    let exe = root.join(format!("{name}-versions")).join("2.1.310");
    std::fs::create_dir(exe.parent().unwrap()).unwrap();
    std::fs::copy(runs, &exe).unwrap();
    std::fs::set_permissions(&exe, Permissions::from_mode(0o700)).unwrap();
    let bin = root.join(name);
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(&exe, bin.join("claude")).unwrap();
    (bin, exe)
}

/// An executable script at `<root>/<name>/claude`: its directory.
fn script_named_claude(root: &Path, name: &str, body: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("claude"), body).unwrap();
    std::fs::set_permissions(dir.join("claude"), Permissions::from_mode(0o700)).unwrap();
    dir
}

/// `pid` or its one child, whichever runs `exe` with its argv set. A
/// process inside `execve(2)` already names `exe` in `/proc/<pid>/exe`
/// before the kernel sets its argv, and its `/proc/<pid>/cmdline` reads
/// empty until then, a window that grows under memory pressure; the
/// observer's walk passes over such a process and reads it on a later walk.
fn runs(pid: u32, exe: &Path) -> Option<u32> {
    let exe = std::fs::canonicalize(exe).unwrap();
    let children =
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap_or_default();
    std::iter::once(pid)
        .chain(children.split_whitespace().filter_map(|c| c.parse().ok()))
        .find(|p| {
            std::fs::read_link(format!("/proc/{p}/exe")).is_ok_and(|e| e == exe)
                && std::fs::read(format!("/proc/{p}/cmdline")).is_ok_and(|argv| !argv.is_empty())
        })
}

/// `check` over every case, each on its own thread: what each reported.
fn at_once<C: Send>(
    cases: impl IntoIterator<Item = C>,
    check: impl Fn(C) -> Option<String> + Sync,
) -> Vec<String> {
    let check = &check;
    std::thread::scope(|scope| {
        let running: Vec<_> = cases
            .into_iter()
            .map(|case| scope.spawn(move || check(case)))
            .collect();
        running
            .into_iter()
            .filter_map(|case| case.join().unwrap())
            .collect()
    })
}

/// What the user gets from a bound `A`: the probe can be armed. `Err` says
/// what happened instead.
fn bound(h: &Harness) -> Result<u32, String> {
    let published = h.observer.control(G, ControlOp::Publish);
    match (published, h.observer.bound_agent()) {
        (Ok(1), Some(a)) => Ok(a.pid),
        (published, a) => Err(format!(
            "published={published:?} permission={:?} bound={:?}",
            h.observer.permission(),
            a.map(|a| a.pid)
        )),
    }
}

/// What `h` bound or published where nothing may bind, or `None`.
fn wrongly_bound(h: &Harness, case: &str) -> Option<String> {
    match h.observer.control(G, ControlOp::Publish) {
        Err(ControlRefusal::Permission(_)) if h.observer.bound_agent().is_none() => None,
        other => Some(format!(
            "{case}: {other:?}, bound {:?}",
            h.observer.bound_agent().map(|a| a.pid)
        )),
    }
}

/// Why `agent` is not what `h` bound, or `None` when it is.
fn unbound_agent(h: &Harness, agent: u32, case: &str) -> Option<String> {
    match bound(h) {
        Ok(pid) if pid == agent => None,
        Ok(pid) => Some(format!("{case}: {pid} is bound, not the agent {agent}")),
        Err(why) => Some(format!("{case}: {why}; running argv {:?}", argv_of(agent))),
    }
}

/// The argv `pid` runs with.
fn argv_of(pid: u32) -> Vec<OsString> {
    use std::os::unix::ffi::OsStringExt;
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    line.strip_suffix(b"\0")
        .unwrap_or(&line)
        .split(|b| *b == 0)
        .map(|arg| OsString::from_vec(arg.to_vec()))
        .collect()
}

/// The shim directory of a deck whose executable has been deleted since.
fn gone_deck(root: &Path) -> PathBuf {
    let deck = root.join("deleted/dot-agent-deck");
    dot_agent_deck::telemetry::shim::install(&root.join("gone"), deck.to_str().unwrap()).unwrap()
}

/// Scenario: Launch a direct Claude through the shim of another deck whose executable has been deleted, as a removed development checkout leaves one: by its bare name, by the shim's own path, in front of a working deck's shim, and under the deck's `sh -c` line. That shim finds the real Claude itself and runs it under the full path it found. Each time that process is the probe's agent and a control publication succeeds (issue #2915).
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_shim_whose_deck_is_gone_binds_the_program_it_runs() {
    let m = OuterDecks::new();
    let gone = gone_deck(m.root.path());
    let (gone, first, bin) = (&*gone, &*m.shims[0], &*m.bin);
    let shim = gone.join("claude");
    let line = format!("claude -c 'read x < \"$0\"' '{}'", m.fifo.display());
    let unbound = at_once(
        [
            (
                "a bare name",
                vec![gone, bin],
                m.argv("claude"),
                shim.clone(),
            ),
            (
                "the shim's own path",
                vec![gone, bin],
                m.argv(shim.clone()),
                shim.clone(),
            ),
            (
                "a working deck's shim behind it",
                vec![gone, first, bin],
                m.argv("claude"),
                shim.clone(),
            ),
            (
                "the deck's shell",
                vec![gone, bin],
                vec!["/bin/sh".into(), "-c".into(), line.into()],
                PathBuf::from("/bin/sh"),
            ),
        ],
        |(case, dirs, launch, program)| {
            let h = m.launched(&dirs, launch, &program);
            let agent = runs(h.started[0].id(), &m.real).unwrap();
            assert_eq!(
                argv_of(agent),
                m.argv(m.bin.join("claude")),
                "{case}: the shim runs the program under the path it found"
            );
            unbound_agent(&h, agent, case)
        },
    );
    assert!(
        unbound.is_empty(),
        "a direct Claude behind a deleted deck's shim has no probe:\n{}",
        unbound.join("\n")
    );
}

/// The conversation the deck brings a pane back with, and another.
const CONVERSATION: &str = "01234567-89ab-4cde-8fab-0123456789ab";
const ANOTHER: &str = "fedcba98-7654-4321-8fed-cba987654321";

/// The request the deck puts in the environment of a spawn it starts again,
/// as `src/agent_restore.rs` does: `keys` are the shim's own names for a
/// restore's or a start over's, `token` is good once.
fn started_again<'a>(
    keys: [&'a str; 3],
    program: &'a str,
    session: &'a str,
    token: &'a str,
) -> [(&'a str, &'a str); 3] {
    [(keys[0], program), (keys[1], session), (keys[2], token)]
}

/// Scenario: Start a direct Claude again as the deck does after a restart: its own shim first on `PATH` and the request in the spawn's environment, for a restore (the shim puts `--resume` and the conversation in front of the launch's arguments) and for a start over (`--session-id` and the new one), by name, with another deck's shim behind its own, and under the deck's `sh -c` line; then once more with the request already spent, so that the shim adds nothing. Each time the process running the real Claude is the probe's agent and a control publication succeeds, so a press reaches a pane that came back as it did before the restart (issue #2915).
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_claude_the_deck_started_again_binds() {
    use dot_agent_deck::telemetry::shim::{FRESH_ENV_KEYS, RESUME_ENV_KEYS};
    let m = OuterDecks::new();
    let (bin, real) = install_claude(
        m.root.path(),
        "any-arguments",
        &std::env::current_exe().unwrap(),
    );
    // The deck under test's own shim, and another deck's.
    let (own, outer, bin) = (&*m.shims[0], &*m.shims[1], &*bin);
    let launch = || -> Vec<OsString> { ["claude", "--model", "haiku"].map(Into::into).into() };
    let mut cases = Vec::new();
    for (what, keys, option) in [
        ("a restore", RESUME_ENV_KEYS, "--resume"),
        ("a start over", FRESH_ENV_KEYS, "--session-id"),
    ] {
        for (how, dirs, launch, program) in [
            ("by name", vec![own, bin], launch(), m.shim(0)),
            (
                "another deck's shim behind its own",
                vec![own, outer, bin],
                launch(),
                m.shim(0),
            ),
            (
                "under the deck's shell",
                vec![own, bin],
                vec!["/bin/sh".into(), "-c".into(), "claude --model haiku".into()],
                PathBuf::from("/bin/sh"),
            ),
        ] {
            let token = format!("token-{}", cases.len());
            cases.push((
                format!("{what}, {how}"),
                keys,
                option,
                token,
                dirs,
                launch,
                program,
            ));
        }
    }
    let mut unbound = at_once(
        cases,
        |(case, keys, option, token, dirs, launch, program)| {
            let request = started_again(keys, "claude", CONVERSATION, &token);
            let h = m.launched_with(&dirs, &request, launch, &program, &real);
            let agent = runs(h.started[0].id(), &real).unwrap();
            assert_eq!(
                argv_of(agent),
                ["claude", option, CONVERSATION, "--model", "haiku"],
                "{case}: what the deck's shim added"
            );
            unbound_agent(&h, agent, &case)
        },
    );
    // The shim spends the request's token on the pane's first launch. A later
    // one with the same environment, as `/clear` makes, adds nothing.
    let request = started_again(RESUME_ENV_KEYS, "claude", CONVERSATION, "spent");
    let again = || m.launched_with(&[own, bin], &request, launch(), &m.shim(0), &real);
    drop(again());
    let h = again();
    let agent = runs(h.started[0].id(), &real).unwrap();
    assert_eq!(argv_of(agent), launch(), "the request was spent");
    unbound.extend(unbound_agent(
        &h,
        agent,
        "a later launch, its request spent",
    ));
    assert!(
        unbound.is_empty(),
        "a pane the deck started again has no probe:\n{}",
        unbound.join("\n")
    );
}

/// Scenario: Give the observer a pane the deck started again, with its request in the spawn's environment, whose process has other arguments than that request adds: another conversation, the conversation twice, after the launch's arguments, joined to its option or under the other request's option, `--continue`, an argument more or one fewer; a request for another program or for something that is no conversation id; no request at all; or another `claude` than the first real one on `PATH`. Nothing binds in any of them and the control publication is refused; the launch's own arguments under the same request do bind (issue #2915).
#[spec("inbox/probe/072")]
#[test]
fn probe_072_only_what_the_decks_own_request_adds_binds() {
    use dot_agent_deck::telemetry::shim::{FRESH_ENV_KEYS, RESUME_ENV_KEYS};
    let m = OuterDecks::new();
    let anything = std::env::current_exe().unwrap();
    let (bin, real) = install_claude(m.root.path(), "any-arguments", &anything);
    let (second_bin, second) = install_claude(m.root.path(), "any-arguments-too", &anything);
    let dirs = [&*m.shims[0], &*bin, &*second_bin];
    let resume = |session| started_again(RESUME_ENV_KEYS, "claude", session, "unused").to_vec();
    let fresh = |session| started_again(FRESH_ENV_KEYS, "claude", session, "unused").to_vec();
    let other = started_again(RESUME_ENV_KEYS, "codex", CONVERSATION, "unused").to_vec();
    let joined = format!("--resume={CONVERSATION}");
    let launch = || -> Vec<OsString> { ["claude", "--model", "haiku"].map(Into::into).into() };
    // The control: with the same request and no shim in the way, the launch's
    // own arguments bind.
    let request = resume(CONVERSATION);
    let control = m.recorded_with(&[&*bin], &request, launch(), &real, launch());
    assert_eq!(bound(&control), Ok(control.started[0].id()));
    let wrongly = at_once(
        [
            (
                "another conversation",
                resume(CONVERSATION),
                &real,
                vec!["--resume", ANOTHER, "--model", "haiku"],
            ),
            (
                "a start over's under another id",
                fresh(CONVERSATION),
                &real,
                vec!["--session-id", ANOTHER, "--model", "haiku"],
            ),
            (
                "a start over's option for a restore",
                resume(CONVERSATION),
                &real,
                vec!["--session-id", CONVERSATION, "--model", "haiku"],
            ),
            (
                "a restore's option for a start over",
                fresh(CONVERSATION),
                &real,
                vec!["--resume", CONVERSATION, "--model", "haiku"],
            ),
            (
                "the conversation twice",
                resume(CONVERSATION),
                &real,
                vec![
                    "--resume",
                    CONVERSATION,
                    "--resume",
                    CONVERSATION,
                    "--model",
                    "haiku",
                ],
            ),
            (
                "the conversation after the launch's arguments",
                resume(CONVERSATION),
                &real,
                vec!["--model", "haiku", "--resume", CONVERSATION],
            ),
            (
                "the conversation joined to its option",
                resume(CONVERSATION),
                &real,
                vec![&*joined, "--model", "haiku"],
            ),
            (
                "the latest conversation",
                resume(CONVERSATION),
                &real,
                vec!["--continue", "--model", "haiku"],
            ),
            (
                "an argument more",
                resume(CONVERSATION),
                &real,
                vec![
                    "--resume",
                    CONVERSATION,
                    "--model",
                    "haiku",
                    "--dangerously-skip-permissions",
                ],
            ),
            (
                "an argument fewer",
                resume(CONVERSATION),
                &real,
                vec!["--resume", CONVERSATION, "--model"],
            ),
            (
                "a request for another program",
                other,
                &real,
                vec!["--resume", CONVERSATION, "--model", "haiku"],
            ),
            (
                "a request for what is no conversation id",
                resume("latest"),
                &real,
                vec!["--resume", "latest", "--model", "haiku"],
            ),
            (
                "no request",
                Vec::new(),
                &real,
                vec!["--resume", CONVERSATION, "--model", "haiku"],
            ),
            (
                "the second real Claude on PATH",
                resume(CONVERSATION),
                &second,
                vec!["--resume", CONVERSATION, "--model", "haiku"],
            ),
        ],
        |(case, request, exe, args)| {
            let mut argv: Vec<OsString> = vec!["claude".into()];
            argv.extend(args.into_iter().map(Into::into));
            let h = m.recorded_with(&dirs, &request, launch(), exe, argv);
            wrongly_bound(&h, case)
        },
    );
    assert!(
        wrongly.is_empty(),
        "the deck would check, and then type into, a conversation it did not ask for:\n{}",
        wrongly.join("\n")
    );
}

/// Scenario: Launch a direct Claude while other decks' telemetry shims stand in front of it, as in a deck started from a pane of another deck: the bare name with one outer deck's shim directory first on `PATH` and with two in a row, the shim's own path as the launch word, alone and followed by a second deck's shim, and that path under the deck's `sh -c` line. The shims are the deck's own script running the real deck binary. Each time the probe's agent is the process running the real Claude behind the shims, and a control publication succeeds (issue #2915).
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_direct_claude_behind_other_decks_shims_binds() {
    let m = OuterDecks::new();
    let (first, second, bin) = (&*m.shims[0], &*m.shims[1], &*m.bin);
    let line = |word: &Path| -> Vec<OsString> {
        let line = format!(
            "'{}' -c 'read x < \"$0\"' '{}'",
            word.display(),
            m.fifo.display()
        );
        vec!["/bin/sh".into(), "-c".into(), line.into()]
    };
    // At once, since a generation nothing binds holds its publication for a
    // while before it refuses it.
    let unbound = at_once(
        [
            (
                "a bare name, one outer shim directory first on PATH",
                vec![first, bin],
                m.argv("claude"),
                m.shim(0),
            ),
            (
                "a bare name, two decks' shim directories in a row",
                vec![first, second, bin],
                m.argv("claude"),
                m.shim(0),
            ),
            (
                "the shim's own path",
                vec![first, bin],
                m.argv(m.shim(0)),
                m.shim(0),
            ),
            (
                "the shim's own path, its directory not on PATH",
                vec![bin],
                m.argv(m.shim(0)),
                m.shim(0),
            ),
            (
                "the shim's own path, another deck's shim next on PATH",
                vec![first, second, bin],
                m.argv(m.shim(0)),
                m.shim(0),
            ),
            (
                "the shim's own path under the deck's shell",
                vec![first, bin],
                line(&m.shim(0)),
                PathBuf::from("/bin/sh"),
            ),
        ],
        |(case, dirs, launch, program)| {
            let h = m.launched(&dirs, launch, &program);
            let agent = runs(h.started[0].id(), &m.real).unwrap();
            unbound_agent(&h, agent, case)
        },
    );
    assert!(
        unbound.is_empty(),
        "a direct Claude behind another deck's shim has no probe:\n{}",
        unbound.join("\n")
    );
}

/// Scenario: Give the observer launches that only look like one through another deck's shim. A script named `claude` that is not a deck's shim, however close its name, place or text; a shim with no real Claude behind it on `PATH`, alone or behind a second shim; a process running another `claude` than the first real one on that `PATH`; one whose arguments, or whose name, are not what the shim would have passed on; and, for a shim whose deck was deleted, one under any other path than the one the shim found. Nothing binds in any of them and the control publication is refused, so the deck types nothing it checked there (issue #2915).
#[spec("inbox/probe/072")]
#[test]
fn probe_072_what_only_looks_like_a_launch_through_a_shim_does_not_bind() {
    let m = OuterDecks::new();
    let root = m.root.path();
    let (first, second, bin) = (&*m.shims[0], &*m.shims[1], &*m.bin);
    let (other_bin, other_exe) = install_claude(root, "other", Path::new("/bin/sh"));
    // A shim whose deck was deleted runs the program by the path it found.
    let gone = gone_deck(root);
    let alias = root.join("alias");
    std::fs::create_dir(&alias).unwrap();
    std::os::unix::fs::symlink(&m.real, alias.join("claude")).unwrap();
    let name = || m.argv("claude");
    let real = m.real.display();
    // Named, placed or worded like a shim, with no line that runs one.
    let lookalikes = [
        (
            "wrapper",
            format!("#!/bin/sh\nexec '{real}' \"$@\"\n"),
            "a user's wrapper where a shim would be",
        ),
        (
            "lookalike/telemetry/bin",
            format!(
                "#!/bin/sh\n# Written by dot-agent-deck: applies the deck's launch additions (telemetry, a restore), then runs the agent.\n# exec '{DECK}' __telemetry-shim claude '/x' -- \"$@\"\nexec '{real}' \"$@\"\n"
            ),
            "a script that only mentions the shim, in a deck's directory",
        ),
        (
            "not-a-script",
            format!("exec '{DECK}' __telemetry-shim claude '/x' -- \"$@\"\n"),
            "the shim's line with no interpreter line above it",
        ),
    ]
    .map(|(dir, body, case)| (script_named_claude(root, dir, &body), case));

    let mut cases: Vec<Recorded> = Vec::new();
    for (dir, case) in &lookalikes {
        cases.push((
            format!("{case}, by name"),
            vec![dir, bin],
            name(),
            &m.real,
            name(),
        ));
        cases.push((
            format!("{case}, by path"),
            vec![dir, bin],
            m.argv(dir.join("claude")),
            &m.real,
            name(),
        ));
    }
    let more = |arg: &str| {
        let mut argv = name();
        argv.push(arg.into());
        argv
    };
    for (case, word) in [
        ("by name", OsString::from("claude")),
        ("by path", m.shim(0).into()),
    ] {
        let launch = || m.argv(word.clone());
        cases.extend([
            (
                format!("a shim with no real Claude behind it, {case}"),
                vec![first],
                launch(),
                &*m.real,
                name(),
            ),
            (
                format!("two shims with no real Claude behind them, {case}"),
                vec![first, second],
                launch(),
                &*m.real,
                name(),
            ),
            (
                format!("the second real Claude on PATH, {case}"),
                vec![first, bin, &*other_bin],
                launch(),
                &*other_exe,
                name(),
            ),
            (
                format!("a Claude on no directory of PATH, {case}"),
                vec![first, bin],
                launch(),
                &*other_exe,
                name(),
            ),
            (
                format!("an argument more than the launch's, {case}"),
                vec![first, bin],
                launch(),
                &*m.real,
                more("--dangerously-skip-permissions"),
            ),
            (
                format!("another name than the shim gives, {case}"),
                vec![first, bin],
                launch(),
                &*m.real,
                m.argv("claude-other"),
            ),
        ]);
        let mut longer = launch();
        longer.push("--model".into());
        cases.push((
            format!("an argument fewer than the launch's, {case}"),
            vec![first, bin],
            longer,
            &*m.real,
            name(),
        ));
    }
    // A launch that is not through a shim keeps its own rule: the process
    // carries the launch's program word itself, not the name a shim gives.
    cases.push((
        "the real Claude by path under its bare name, an outer shim on PATH".into(),
        vec![first, bin],
        m.argv(m.bin.join("claude")),
        &m.real,
        name(),
    ));
    let found = || m.argv(m.bin.join("claude"));
    let mut longer = found();
    longer.push("--dangerously-skip-permissions".into());
    for (word_case, word) in [
        ("by name", OsString::from("claude")),
        ("by path", gone.join("claude").into()),
    ] {
        for (case, exe, argv) in [
            (
                "the first real Claude under its executable's own path",
                &*m.real,
                m.argv(&*m.real),
            ),
            (
                "the first real Claude under a later directory's path",
                &*m.real,
                m.argv(alias.join("claude")),
            ),
            (
                "the first real Claude under another Claude's path",
                &*m.real,
                m.argv(other_bin.join("claude")),
            ),
            (
                "the second real Claude under the first one's path",
                &*other_exe,
                found(),
            ),
            (
                "the second real Claude under its own path",
                &*other_exe,
                m.argv(other_bin.join("claude")),
            ),
            (
                "an argument more than the launch's",
                &*m.real,
                longer.clone(),
            ),
        ] {
            cases.push((
                format!("a shim whose deck is gone, {word_case}: {case}"),
                vec![&*gone, bin, &*alias, &*other_bin],
                m.argv(word.clone()),
                exe,
                argv,
            ));
        }
    }
    cases.push((
        "the real Claude by name under its path, with no shim in between".into(),
        vec![bin],
        name(),
        &*m.real,
        found(),
    ));
    // The control: the same stand-in, launched with no shim, binds.
    let control = m.recorded(&[bin], name(), &m.real, name());
    assert_eq!(bound(&control), Ok(control.started[0].id()));
    let wrongly = at_once(cases, |(case, dirs, launch, exe, argv)| {
        let h = m.recorded(&dirs, launch, exe, argv);
        wrongly_bound(&h, &case)
    });
    assert!(
        wrongly.is_empty(),
        "the deck would check, and then type into, a process it did not launch:\n{}",
        wrongly.join("\n")
    );
}

/// Scenario: Have `A` start a helper copy that holds itself where a helper is partway through its `execve(2)`, running the helper copy with no argv published yet, wait for it to report reaching that hold, then publish a liability so the child scan runs. The scan makes no record of it in that state; once the helper publishes its Claude-shaped argv in its inherited temporary directory the scan records it `Owned`, and its `Armed` invocation on IPC consumes the liability rather than being kept `NotConsumed(Unattributed)`.
#[spec("inbox/probe/072")]
#[test]
fn probe_072_a_helper_seen_mid_exec_is_attributed_once_its_argv_is_published() {
    let bin = tempdir();
    let agent_exe = bin.path().join("claude");
    std::fs::copy("/bin/sh", &agent_exe).unwrap();
    std::fs::set_permissions(&agent_exe, Permissions::from_mode(0o700)).unwrap();
    let hold = bin.path().join("hold");
    std::fs::create_dir(&hold).unwrap();
    let release = hold.join("release");
    let c = std::ffi::CString::new(release.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: a NUL-terminated path.
    assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    // SAFETY: `getuid(2)` has no failure mode.
    let uid = unsafe { libc::getuid() };
    // Claude Code's export shape is `<TMPDIR>/claude-<uid>/`, `/tmp` when
    // `TMPDIR` is unset or empty, read from the agent's own environment, which
    // `A` inherits from this test.
    let tmp = std::env::var_os("TMPDIR")
        .filter(|v| !v.is_empty())
        .map_or_else(
            || std::path::PathBuf::from("/tmp"),
            std::path::PathBuf::from,
        );
    let export = tmp
        .join(format!("claude-{uid}"))
        .join("claude-prompt-mid-exec.md")
        .display()
        .to_string();
    let this = std::env::current_exe().unwrap();
    // `A` starts the helper at once. Nothing is published until the helper
    // reports, through `<hold>/ready`, that it holds itself with no argv: a
    // scan between its `execve(2)` and its hold would see the argv it was
    // started with, and an empty cmdline alone doesn't tell the hold from
    // the inside of that `execve(2)`.
    let h = Harness::start_with_helper(&this, |helper| {
        Some(vec![
            agent_exe.clone().into(),
            "-c".into(),
            format!("{HOLD_MID_EXEC}=\"$0\" \"$1\" \"$2\" & wait").into(),
            hold.clone().into(),
            helper.into(),
            export.clone().into(),
        ])
    });
    let a = h.started[0].id();
    let helper_id = std::fs::read_link(h.instance.helper()).unwrap_or(h.instance.helper().into());
    let mut helper = None;
    assert!(
        wait_for(Duration::from_secs(10), || {
            helper = std::fs::read_to_string(hold.join("ready"))
                .ok()
                .and_then(|p| p.trim().parse::<u32>().ok());
            helper.is_some()
        }),
        "the helper copy reports reaching its hold: {:?}",
        std::fs::read_to_string(hold.join("failed"))
    );
    let helper = helper.unwrap();
    let children =
        std::fs::read_to_string(format!("/proc/{a}/task/{a}/children")).unwrap_or_default();
    assert!(
        children
            .split_whitespace()
            .any(|p| p.parse::<u32>() == Ok(helper)),
        "the helper {helper} is A's child: {children:?}"
    );
    assert_eq!(
        std::fs::read_link(format!("/proc/{helper}/exe")).ok(),
        Some(helper_id),
        "the helper {helper} runs the helper copy"
    );
    assert_eq!(
        std::fs::read(format!("/proc/{helper}/cmdline")).ok(),
        Some(Vec::new()),
        "the helper {helper} holds with no argv"
    );
    let key = key_of(helper);
    let input = h.observer.input();
    assert!(input.record(key).is_none(), "no scan ran before the hold");
    assert_eq!(h.observer.control(G, ControlOp::Publish), Ok(1));
    assert_eq!(h.observer.permission(), Permission::Armable);
    // A liability is published, so a scan runs every `SCAN_PERIOD`.
    std::thread::sleep(SCAN_PERIOD * 20);
    assert!(
        input.record(key).is_none(),
        "a helper with no argv yet is not attributed: {:?}",
        input.record(key)
    );

    OpenOptions::new()
        .write(true)
        .open(&release)
        .unwrap()
        .write_all(b"go\n")
        .unwrap();
    assert!(
        wait_for(Duration::from_secs(5), || input.record(key).is_some()),
        "the scan records the helper once its argv is published"
    );
    assert_eq!(input.record(key).unwrap().attribution, Attribution::Owned);

    let conn = h.observer.connect(Ok(Some(pidfd(helper)))).expect("helper");
    let mut armed = request(ComposerDecision::Armed);
    armed.argv = vec![export.clone()];
    h.observer.invocation(&conn, &armed);
    assert_eq!(
        input.record(key).unwrap().settlement,
        Settlement::Consumed,
        "the Armed invocation consumes the published liability"
    );
    drop(conn);
    // SAFETY: a pid this test captured, of a process alive until now.
    let _ = unsafe { libc::kill(helper as libc::pid_t, libc::SIGKILL) };
}
