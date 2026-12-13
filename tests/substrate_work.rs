#![cfg(unix)]

//! PRD #2662 M5b: an agent's project, over the real link to the real agent
//! host binary (`dot-agent-deck agent-host`) on this machine.

dot_agent_deck_test_harness::link!();

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use dot_agent_deck::agent_link::remote_pty::{RemoteLaunch, RemoteStart};
use dot_agent_deck::agent_link::transport::DirectTransport;
use dot_agent_deck::substrate::work::{CheckoutPlan, DEFAULT_MAX_BUNDLE, Seed, plan};
use spec::spec;

/// An agent host of the built binary, stopped with this.
struct HostProcess {
    child: std::process::Child,
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl HostProcess {
    fn start() -> Self {
        let dir = common::harness_tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let child = Self::spawn(&root);
        let host = Self { child, dir, root };
        host.listening();
        host
    }

    /// This host dies, and another starts in its place.
    fn replace(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        let _ = std::fs::remove_file(self.root.join("l.sock"));
        self.child = Self::spawn(&self.root);
        self.listening();
    }

    fn spawn(root: &Path) -> std::process::Child {
        Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
            .arg("agent-host")
            .arg("--listen")
            .arg(format!("unix:{}", root.join("l.sock").display()))
            .arg("--state")
            .arg(root.join("state"))
            .arg("--hook-socket")
            .arg(root.join("h.sock"))
            .arg("--home")
            .arg(root.join("home"))
            .arg("--work")
            .arg(root.join("work"))
            .arg("--exit-with-parent")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    fn listening(&self) {
        let by = Instant::now() + Duration::from_secs(20);
        while std::os::unix::net::UnixStream::connect(self.root.join("l.sock")).is_err() {
            assert!(Instant::now() < by, "the host never listened");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn launch(&self, plan: CheckoutPlan) -> RemoteLaunch {
        RemoteLaunch::new(
            Arc::new(DirectTransport::Unix(self.root.join("l.sock"))),
            false,
            None,
            Box::new(|| {}),
        )
        .with_checkout(plan)
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }
}

impl Drop for HostProcess {
    fn drop(&mut self) {
        // SAFETY: `kill(2)` with SIGTERM on the host this started, not yet
        // reaped: it ends its agent and its git child first.
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        let by = Instant::now() + Duration::from_secs(5);
        while self.child.try_wait().ok().flatten().is_none() {
            if Instant::now() > by {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = &self.dir;
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = common::fixture_git(dir, dir.parent().unwrap())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A repository with no remote: two commits on `feature/x`, a folder
/// `pkg`, and one uncommitted file. Larger than the link's log, so its
/// bundle arrives in many frames.
fn project(root: &Path) -> PathBuf {
    let dir = root.join("solo");
    std::fs::create_dir_all(dir.join("pkg")).unwrap();
    git(&dir, &["init", "-q", "-b", "feature/x"]);
    std::fs::write(dir.join("pkg/a.txt"), "a").unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "a"]);
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let noise: Vec<u8> = std::iter::repeat_with(|| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    })
    .take(1 << 20)
    .collect();
    std::fs::write(dir.join("noise"), noise).unwrap();
    git(&dir, &["add", "-A"]);
    git(&dir, &["commit", "-q", "-m", "b"]);
    std::fs::write(dir.join("pkg/secret.env"), "KEY=1").unwrap();
    dir
}

fn planned(dir: &Path) -> CheckoutPlan {
    match plan(dir, DEFAULT_MAX_BUNDLE, &[]).unwrap() {
        Seed::Checkout(plan) => *plan,
        Seed::Empty(why) => panic!("{why:?}"),
    }
}

fn start(command: &str) -> RemoteStart {
    RemoteStart {
        agent_type: None,
        command: Some(command.into()),
        shell: Some("/bin/sh".into()),
        cwd: None,
        env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "p-work".into())],
        rows: 24,
        cols: 200,
        role: None,
        receipt_spool: None,
    }
}

fn read_until(reader: &mut dyn Read, seen: &mut String, needle: &str) {
    let by = Instant::now() + Duration::from_secs(60);
    let mut buf = [0u8; 4096];
    while !seen.contains(needle) {
        assert!(Instant::now() < by, "no {needle:?} in {seen:?}");
        let n = reader.read(&mut buf).expect("reads");
        assert!(n > 0, "it ended before {needle:?}: {seen:?}");
        seen.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
}

/// Scenario: Start an agent on a host with a project that has no remote, choosing a folder inside it. The agent starts in that folder of a checkout on the same branch, with both commits and without the uncommitted file. It changes a file and is restarted: the next one starts in the same checkout, with the change there.
#[spec("substrate/work/001")]
#[test]
fn work_001_an_agent_starts_in_a_checkout_of_its_project() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo.join("pkg")));
    let mut pty = launch
        .start(start(
            "pwd; git branch --show-current; git rev-list --count HEAD; ls; echo mine > mine.txt; echo first-$((40+2)); sleep 60",
        ))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "first-42");
    let at = host.work().join("solo/pkg");
    let lines: Vec<&str> = seen.lines().map(str::trim).collect();
    for line in [at.to_str().unwrap(), "feature/x", "2", "a.txt"] {
        assert!(lines.contains(&line), "no {line:?} in {seen:?}");
    }
    assert!(!seen.contains("secret.env"), "{seen:?}");
    assert!(
        seen.contains("[dot-agent-deck]"),
        "the pane says what happens"
    );

    let _hold = launch.hold().expect("the session runs");
    pty.child.kill().unwrap();
    pty.child.wait().unwrap();
    let mut pty = launch
        .start(start("cat mine.txt; pwd; echo second-$((40+2)); sleep 60"))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "second-42");
    assert!(
        seen.contains("mine") && seen.contains(at.to_str().unwrap()),
        "{seen:?}"
    );
    pty.child.kill().unwrap();
}

/// Scenario: Start an agent on a project whose remote cannot be cloned. The agent never starts; its pane ends with git's reason.
#[spec("substrate/work/001")]
#[test]
fn work_001_a_project_that_cannot_be_cloned_ends_the_start_with_gits_reason() {
    let host = HostProcess::start();
    let mut plan = planned(&project(&host.root));
    plan.spec.url = Some(host.root.join("gone.git").to_str().unwrap().into());
    plan.spec.bundle = None;
    plan.bundle = None;
    let launch = host.launch(plan);
    let mut pty = launch.start(start("echo must-not-$((40+2))")).unwrap();
    let mut seen = String::new();
    pty.reader.read_to_string(&mut seen).unwrap();
    assert!(
        seen.contains("did not start") && seen.contains("gone.git"),
        "{seen:?}"
    );
    assert!(!seen.contains("must-not-42"), "{seen:?}");
    assert!(!pty.child.wait().unwrap().success());
}

/// Scenario: The project's remote accepts the connection and never answers, so the checkout hangs. Stopping the agent ends it within seconds, and the git it ran is gone; the link still answers meanwhile, so the stop is confirmed by the host rather than given up on.
#[spec("substrate/work/001")]
#[test]
fn work_001_stopping_an_agent_ends_a_checkout_that_hangs() {
    let host = HostProcess::start();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/o/r.git", silent.local_addr().unwrap());
    let mut plan = planned(&project(&host.root));
    plan.spec.url = Some(url.clone());
    plan.spec.bundle = None;
    plan.bundle = None;
    let launch = host.launch(plan);
    let mut pty = launch.start(start("echo must-not-$((40+2))")).unwrap();
    // Git is connected: the checkout runs, and will not end by itself.
    silent.set_nonblocking(true).unwrap();
    let by = Instant::now() + Duration::from_secs(20);
    let _conn = loop {
        match silent.accept() {
            Ok((conn, _)) => break conn,
            Err(e) => assert!(Instant::now() < by, "git never connected: {e}"),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let asked = Instant::now();
    pty.child.kill().unwrap();
    let status = pty.child.wait().unwrap();
    assert!(
        asked.elapsed() < Duration::from_secs(5),
        "{:?}",
        asked.elapsed()
    );
    assert!(
        !format!("{status:?}").contains("did not confirm"),
        "{status:?}"
    );
    let mut seen = String::new();
    pty.reader.read_to_string(&mut seen).unwrap();
    assert!(!seen.contains("must-not-42"), "{seen:?}");
    let by = Instant::now() + Duration::from_secs(5);
    while running(&url) {
        assert!(Instant::now() < by, "git still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Whether a process of this machine has `text` on its command line.
fn running(text: &str) -> bool {
    let out = Command::new("ps").args(["-eo", "args"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(text)
}

/// Scenario: Type a line while the agent's project is still being checked out. The agent reads that line once it starts.
#[spec("substrate/work/001")]
#[test]
fn work_001_what_is_typed_during_the_checkout_reaches_the_agent() {
    let host = HostProcess::start();
    let launch = host.launch(planned(&project(&host.root)));
    let mut pty = launch
        .start(start("read line; echo got-$line-$((40+2)); sleep 60"))
        .unwrap();
    pty.writer.write_all(b"hello\r").unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "got-hello-42");
    pty.child.kill().unwrap();
}

/// The content of `file` at `what` in `repo`.
fn show(repo: &Path, what: &str, file: &str) -> String {
    git(repo, &["show", &format!("{what}:{file}")])
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

const COMMIT: &str = "git add -A && git commit -q -m made";

/// Scenario: An agent commits a large file and leaves another uncommitted. The deck asks for its work while the agent runs, twice at once: both are in the person's repository when the calls return, and the view says when. With the host stopped, the next ask fails within its limit, the view says why, and the time of the last success stays.
#[spec("substrate/work/002")]
#[test]
fn work_002_the_deck_brings_the_agents_work_back_over_the_link() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo));
    assert!(launch.work().unwrap().saved_at.is_none());
    let mut pty = launch
        .start(start(&format!(
            "cat noise noise | tr a-y b-z > more; {COMMIT}; echo left > left.txt; echo ready-$((40+2)); sleep 60"
        )))
        .unwrap();
    read_until(&mut *pty.reader, &mut String::new(), "ready-42");
    let rt = runtime();
    let limit = Duration::from_secs(60);
    let (one, two) =
        rt.block_on(async { tokio::join!(launch.save_work(limit), launch.save_work(limit)) });
    assert_eq!((one, two), (Ok(()), Ok(())));
    let view = launch.work().unwrap();
    let prefix = view.prefix.clone().unwrap();
    assert_eq!(prefix, "refs/dot-agent-deck/substrate/p-work/");
    assert_eq!(show(&repo, &format!("{prefix}wip"), "left.txt"), "left");
    let size = git(
        &repo,
        &["cat-file", "-s", &format!("{prefix}feature/x:more")],
    );
    assert_eq!(size, (2u64 << 20).to_string());
    assert_eq!(view.refs.len(), 2, "{view:?}");
    assert!(view.error.is_none() && view.saved_at.is_some(), "{view:?}");

    // SAFETY: `kill(2)` on the host this test started and has not reaped.
    unsafe { libc::kill(host.child.id() as libc::pid_t, libc::SIGSTOP) };
    let asked = Instant::now();
    let failed = rt.block_on(launch.save_work(Duration::from_secs(1)));
    // SAFETY: as above.
    unsafe { libc::kill(host.child.id() as libc::pid_t, libc::SIGCONT) };
    assert!(asked.elapsed() < Duration::from_secs(10));
    assert!(failed.unwrap_err().contains("within 1 seconds"));
    assert_eq!(launch.work().unwrap().saved_at, view.saved_at);
    pty.child.kill().unwrap();
}

/// Scenario: An agent commits and exits by itself, without the deck having asked for anything. Its work is in the person's repository by the time its pane ends.
#[spec("substrate/work/002")]
#[test]
fn work_002_an_agent_that_exits_leaves_its_work_behind() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo));
    let mut pty = launch
        .start(start(&format!("echo last > last.txt; {COMMIT}")))
        .unwrap();
    let mut seen = String::new();
    pty.reader.read_to_string(&mut seen).unwrap();
    assert!(pty.child.wait().unwrap().success(), "{seen}");
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "last.txt"), "last", "{seen}");
}

/// Scenario: The agent deletes its project's repository. The next return fails and says so; nothing it returned before is lost, and once the host is gone the pane's last line says up to when the work was kept and where.
#[spec("substrate/work/002")]
#[test]
fn work_002_a_failed_return_keeps_what_came_back_before() {
    let mut host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo));
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; echo ready-$((40+2)); read go; rm -rf .git; echo gone-$((40+2)); sleep 60"
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    let limit = Duration::from_secs(60);
    rt.block_on(launch.save_work(limit)).unwrap();
    let saved = launch.work().unwrap();
    pty.writer.write_all(b"go\r").unwrap();
    read_until(&mut *pty.reader, &mut seen, "gone-42");
    let why = rt.block_on(launch.save_work(limit)).unwrap_err();
    assert!(why.contains("no longer a git repository"), "{why}");
    let now = launch.work().unwrap();
    assert_eq!((now.saved_at, &now.refs), (saved.saved_at, &saved.refs));
    assert_eq!(now.error.as_deref(), Some(why.as_str()));
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "one.txt"), "one");

    host.replace();
    let mut rest = String::new();
    pty.reader.read_to_string(&mut rest).unwrap();
    assert!(
        rest.contains("its work up to ") && rest.contains("refs/dot-agent-deck/substrate/p-work/"),
        "{rest:?}"
    );
}

/// Scenario: A client saves an agent's work and then stops the agent, as every close does. The host is held still in between: the stop does not take that save for the checkout as it is now, and waits for the agent's sandbox to answer (audit A26-1). Once the host goes on and the agent commits more, the next stop saves that first.
#[spec("substrate/work/003")]
#[test]
fn work_003_a_stop_right_after_a_save_waits_for_the_sandbox_again() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo));
    let mut pty = launch
        .start(start(&format!(
            "echo ready-$((40+2)); read go; echo more > more.txt; {COMMIT}; echo made-$((40+2)); sleep 60"
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    rt.block_on(launch.save_work(Duration::from_secs(60)))
        .unwrap();
    // SAFETY: `kill(2)` on the host this test started and has not reaped.
    unsafe { libc::kill(host.child.id() as libc::pid_t, libc::SIGSTOP) };
    let lost = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), launch.unsaved_work()).await
    });
    // SAFETY: as above.
    unsafe { libc::kill(host.child.id() as libc::pid_t, libc::SIGCONT) };
    assert!(
        lost.is_err(),
        "the stop took the save before it for the checkout: {lost:?}"
    );

    pty.writer.write_all(b"go\r").unwrap();
    read_until(&mut *pty.reader, &mut seen, "made-42");
    assert_eq!(rt.block_on(launch.unsaved_work()), None);
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "more.txt"), "more");
    pty.child.kill().unwrap();
}

/// A sleeper for the host of these tests, which stays running: it records
/// its calls, and a suspend waits while it is held.
#[derive(Debug)]
struct HeldSleeper {
    calls: std::sync::Mutex<Vec<&'static str>>,
    gate: tokio::sync::Semaphore,
}

impl HeldSleeper {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: std::sync::Mutex::new(Vec::new()),
            gate: tokio::sync::Semaphore::new(1 << 20),
        })
    }

    fn calls(&self) -> Vec<&'static str> {
        self.calls.lock().unwrap().clone()
    }

    /// Hold every later suspend until [`Self::release`].
    fn hold(&self) {
        let open = self.gate.available_permits();
        self.gate.forget_permits(open);
    }

    fn release(&self) {
        self.gate.add_permits(1 << 20);
    }
}

impl dot_agent_deck::agent_link::transport::Sleeper for HeldSleeper {
    fn suspend(
        &self,
        _hint: dot_agent_deck::agent_link::transport::SuspendHint,
    ) -> dot_agent_deck::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("suspend");
            let _permit = self.gate.acquire().await.expect("the gate stays open");
            Ok(())
        })
    }

    fn resume(&self) -> dot_agent_deck::agent_link::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push("resume");
            Ok(())
        })
    }
}

/// Whether `repo` has the ref `name`.
fn has_ref(repo: &Path, name: &str) -> bool {
    common::fixture_git(repo, repo.parent().unwrap())
        .args(["rev-parse", "--verify", "--quiet", name])
        .output()
        .unwrap()
        .status
        .success()
}

/// Wait until `path` exists.
fn wait_for(path: &Path) {
    let by = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(Instant::now() < by, "no {}", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Ask `launch` to sleep until it takes the ask.
fn put_to_sleep(launch: &RemoteLaunch) {
    let by = Instant::now() + Duration::from_secs(20);
    while !launch.try_sleep() {
        assert!(Instant::now() < by, "it never went to sleep");
        std::thread::sleep(Duration::from_millis(50));
    }
}

const WIP: &str = "refs/dot-agent-deck/substrate/p-work/wip";

/// Scenario: An agent's work is saved, and then a program it runs writes a file without printing anything, so the link sees nothing happen. The deck's last save before it stops asks the agent's sandbox anyway, and the file is in the person's repository afterwards.
#[spec("substrate/work/005")]
#[test]
fn work_005_the_last_save_brings_back_what_the_agent_wrote_quietly_after_its_save() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let launch = host.launch(planned(&repo));
    let go = host.root.join("go");
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; (while [ ! -e {go} ]; do sleep 0.1; done; echo quiet > quiet.txt; touch {go}-done) </dev/null >/dev/null 2>&1 & echo ready-$((40+2)); exec sleep 600",
            go = go.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    rt.block_on(launch.save_work(Duration::from_secs(60)))
        .unwrap();
    assert!(!has_ref(&repo, WIP), "nothing uncommitted yet");

    std::fs::write(&go, "").unwrap();
    wait_for(&host.root.join("go-done"));
    let lost = rt.block_on(launch.lost_with_the_deck(Duration::from_secs(8)));
    assert_eq!(lost, None);
    assert!(has_ref(&repo, WIP), "the quiet file was not saved");
    assert_eq!(show(&repo, WIP, "quiet.txt"), "quiet");
    pty.child.kill().unwrap();
}

/// Scenario: An agent's work is saved, something is counted for its pane afterwards (as the end of a status hook is), and sleep is requested until pending link traffic settles and the host is asleep. The deck's last save before it stops wakes it and asks its sandbox again, since what it wrote before the suspend is not known otherwise, and says nothing is lost.
#[spec("substrate/work/005")]
#[test]
fn work_005_an_agent_saved_before_it_slept_is_woken_for_the_last_save() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let sleeper = HeldSleeper::new();
    let launch = host
        .launch(planned(&repo))
        .with_sleeper(Arc::clone(&sleeper) as _);
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; echo ready-$((40+2)); exec sleep 600"
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    rt.block_on(launch.save_work(Duration::from_secs(60)))
        .unwrap();
    launch.note_activity();
    let by = Instant::now() + Duration::from_secs(20);
    while launch.link_state() != dot_agent_deck::agent_link::remote_pty::LinkState::Asleep {
        assert!(Instant::now() < by, "{:?}", launch.link_state());
        // An accepted ask can still be cancelled by queued link frames
        // before suspension. Ask again as the sleep monitor would, until
        // the host actually sleeps; the last-save assertions start there.
        launch.try_sleep();
        std::thread::sleep(Duration::from_millis(20));
    }

    let lost = rt.block_on(launch.lost_with_the_deck(Duration::from_secs(8)));
    assert_eq!(lost, None);
    assert!(
        sleeper.calls().contains(&"resume"),
        "it was not woken: {:?}",
        sleeper.calls()
    );
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "one.txt"), "one");
    pty.child.kill().unwrap();
}

/// Wait until `launch`'s agent is asleep.
fn asleep(launch: &RemoteLaunch) {
    let by = Instant::now() + Duration::from_secs(20);
    while launch.link_state() != dot_agent_deck::agent_link::remote_pty::LinkState::Asleep {
        assert!(Instant::now() < by, "{:?}", launch.link_state());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An agent's work is saved; then a program it runs writes `quiet.txt`
/// without printing anything, so the link sees nothing happen, and the agent
/// is put to sleep. `check` stops or saves it the way a client does; the
/// quiet file is in the person's repository afterwards.
fn quiet_write_then_sleep(check: impl FnOnce(&RemoteLaunch, &tokio::runtime::Runtime)) {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let sleeper = HeldSleeper::new();
    let launch = host
        .launch(planned(&repo))
        .with_sleeper(Arc::clone(&sleeper) as _);
    let go = host.root.join("go");
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; (while [ ! -e {go} ]; do sleep 0.1; done; echo quiet > quiet.txt; touch {go}-done) </dev/null >/dev/null 2>&1 & echo ready-$((40+2)); exec sleep 600",
            go = go.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    rt.block_on(launch.save_work(Duration::from_secs(60)))
        .unwrap();
    assert!(!has_ref(&repo, WIP), "nothing uncommitted yet");
    std::fs::write(&go, "").unwrap();
    wait_for(&host.root.join("go-done"));

    put_to_sleep(&launch);
    asleep(&launch);
    check(&launch, &rt);
    assert!(has_ref(&repo, WIP), "the quiet file was not saved");
    assert_eq!(show(&repo, WIP, "quiet.txt"), "quiet");
    pty.child.kill().unwrap();
}

/// Scenario: An agent's work is saved, a program it runs then writes a file without printing anything, and the agent is put to sleep with nothing else happening. The deck's last save before it stops says nothing is lost, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_before_the_agent_slept_is_kept_by_the_last_save() {
    quiet_write_then_sleep(|launch, rt| {
        let lost = rt.block_on(launch.lost_with_the_deck(Duration::from_secs(8)));
        assert_eq!(lost, None);
    });
}

/// Scenario: An agent's work is saved, a program it runs then writes a file without printing anything, and the agent is put to sleep with nothing else happening. Stopping the agent finds nothing unsaved, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_before_the_agent_slept_is_kept_when_it_is_stopped() {
    quiet_write_then_sleep(|launch, rt| {
        assert_eq!(rt.block_on(launch.unsaved_work()), None);
    });
}

/// Scenario: An agent's work is saved, a program it runs then writes a file without printing anything, and the agent is put to sleep with nothing else happening. Fetching the agent's work, as `pane work --fetch` does, succeeds, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_before_the_agent_slept_comes_back_with_a_fetch() {
    quiet_write_then_sleep(|launch, rt| {
        assert_eq!(
            rt.block_on(launch.save_work(Duration::from_secs(30))),
            Ok(())
        );
    });
}

/// Audit A25-1: an agent is asked to sleep, and the save that sleep asks
/// for brings its work back; then, before the sleep is taken, a program it
/// runs writes `quiet.txt` without printing anything, so the link sees
/// nothing happen, and the agent is put to sleep. `check` stops or saves it
/// the way a client does: the agent is woken for it, and the quiet file is
/// in the person's repository afterwards.
fn quiet_write_after_the_save_for_the_sleep(
    check: impl FnOnce(&RemoteLaunch, &tokio::runtime::Runtime),
) {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let sleeper = HeldSleeper::new();
    let launch = host
        .launch(planned(&repo))
        .with_sleeper(Arc::clone(&sleeper) as _);
    let go = host.root.join("go");
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; (while [ ! -e {go} ]; do sleep 0.1; done; echo quiet > quiet.txt; touch {go}-done) </dev/null >/dev/null 2>&1 & echo ready-$((40+2)); exec sleep 600",
            go = go.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    assert!(!launch.try_sleep(), "the sleep asks for the work first");
    let by = Instant::now() + Duration::from_secs(20);
    while launch.work_in_flight() {
        assert!(Instant::now() < by, "the save for the sleep never ended");
        std::thread::sleep(Duration::from_millis(20));
    }
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "one.txt"), "one");
    assert!(!has_ref(&repo, WIP), "nothing uncommitted yet");

    std::fs::write(&go, "").unwrap();
    wait_for(&host.root.join("go-done"));
    put_to_sleep(&launch);
    asleep(&launch);
    check(&launch, &rt);
    assert!(has_ref(&repo, WIP), "the quiet file was not saved");
    assert_eq!(show(&repo, WIP, "quiet.txt"), "quiet");
    assert!(
        sleeper.calls().contains(&"resume"),
        "it was not woken: {:?}",
        sleeper.calls()
    );
    pty.child.kill().unwrap();
}

/// Scenario: An agent is asked to sleep and its work is saved for that sleep; before the sleep is taken, a program it runs writes a file without printing anything, and the agent goes to sleep. The deck's last save before it stops wakes the agent, says nothing is lost, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_after_the_save_for_a_sleep_is_kept_by_the_last_save() {
    quiet_write_after_the_save_for_the_sleep(|launch, rt| {
        let lost = rt.block_on(launch.lost_with_the_deck(Duration::from_secs(8)));
        assert_eq!(lost, None);
    });
}

/// Scenario: An agent is asked to sleep and its work is saved for that sleep; before the sleep is taken, a program it runs writes a file without printing anything, and the agent goes to sleep. Stopping the agent wakes it and finds nothing unsaved, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_after_the_save_for_a_sleep_is_kept_when_it_is_stopped() {
    quiet_write_after_the_save_for_the_sleep(|launch, rt| {
        assert_eq!(rt.block_on(launch.unsaved_work()), None);
    });
}

/// Scenario: An agent is asked to sleep and its work is saved for that sleep; before the sleep is taken, a program it runs writes a file without printing anything, and the agent goes to sleep. Fetching the agent's work, as `pane work --fetch` does, wakes it and succeeds, and the quiet file is in the person's repository.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_file_written_quietly_after_the_save_for_a_sleep_comes_back_with_a_fetch() {
    quiet_write_after_the_save_for_the_sleep(|launch, rt| {
        assert_eq!(
            rt.block_on(launch.save_work(Duration::from_secs(30))),
            Ok(())
        );
    });
}

/// Audit A26-1: an agent's work comes back by `saved`, which a sleep or a
/// client asks for; then a program the agent runs writes `quiet.txt`
/// without printing anything, so the link sees nothing happen, and the
/// agent is stopped at once, while it is still awake. The stop asks the
/// agent's sandbox again rather than take that save for the checkout, so it
/// finds nothing unsaved and the quiet file is in the person's repository.
fn quiet_write_then_a_stop_while_awake(
    saved: impl FnOnce(&RemoteLaunch, &tokio::runtime::Runtime),
) {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let sleeper = HeldSleeper::new();
    let launch = host
        .launch(planned(&repo))
        .with_sleeper(Arc::clone(&sleeper) as _);
    let go = host.root.join("go");
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; (while [ ! -e {go} ]; do sleep 0.1; done; echo quiet > quiet.txt; touch {go}-done) </dev/null >/dev/null 2>&1 & echo ready-$((40+2)); exec sleep 600",
            go = go.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    saved(&launch, &rt);
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "one.txt"), "one");
    assert!(!has_ref(&repo, WIP), "nothing uncommitted yet");

    std::fs::write(&go, "").unwrap();
    wait_for(&host.root.join("go-done"));
    assert_eq!(
        launch.link_state(),
        dot_agent_deck::agent_link::remote_pty::LinkState::Connected,
        "the agent is still awake"
    );
    assert_eq!(rt.block_on(launch.unsaved_work()), None);
    assert!(has_ref(&repo, WIP), "the quiet file was not saved");
    assert_eq!(show(&repo, WIP, "quiet.txt"), "quiet");
    assert!(
        !sleeper.calls().contains(&"suspend"),
        "it was put to sleep: {:?}",
        sleeper.calls()
    );
    pty.child.kill().unwrap();
}

/// Scenario: An agent is asked to sleep and its work is saved for that sleep; then a program it runs writes a file without printing anything, and the agent is stopped before the sleep is taken. The stop asks the agent's sandbox again rather than take the save for the sleep, finds nothing unsaved, and the quiet file is in the person's repository (audit A26-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_file_written_quietly_after_the_save_for_a_sleep_is_kept_by_a_stop_before_the_sleep() {
    quiet_write_then_a_stop_while_awake(|launch, _| {
        assert!(!launch.try_sleep(), "the sleep asks for the work first");
        let by = Instant::now() + Duration::from_secs(20);
        while launch.work_in_flight() {
            assert!(Instant::now() < by, "the save for the sleep never ended");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

/// Scenario: A client saves an agent's work; then a program the agent runs writes a file without printing anything, and the agent is stopped at once, as a close does right after its save. The stop asks the agent's sandbox again rather than take that save, finds nothing unsaved, and the quiet file is in the person's repository (audit A26-1).
#[spec("substrate/work/003")]
#[test]
fn work_003_a_file_written_quietly_after_a_save_is_kept_by_a_stop_right_after_it() {
    quiet_write_then_a_stop_while_awake(|launch, rt| {
        rt.block_on(launch.save_work(Duration::from_secs(60)))
            .unwrap();
    });
}

/// Scenario: An agent whose last save failed is being put to sleep, and a save is asked while the suspend is still running. The save wakes the agent once the suspend is done and brings its work back, instead of waiting on a sandbox nobody will wake.
#[spec("substrate/work/005")]
#[test]
fn work_005_a_save_asked_while_the_agent_falls_asleep_wakes_it_and_brings_the_work_back() {
    let host = HostProcess::start();
    let repo = project(&host.root);
    let sleeper = HeldSleeper::new();
    let launch = Arc::new(
        host.launch(planned(&repo))
            .with_sleeper(Arc::clone(&sleeper) as _),
    );
    let go = host.root.join("go");
    let mut pty = launch
        .start(start(&format!(
            "echo one > one.txt; {COMMIT}; mv .git ../hidden-git; echo ready-$((40+2)); while [ ! -e {go} ]; do sleep 0.1; done; mv ../hidden-git .git; touch {go}-done; exec sleep 600",
            go = go.display()
        )))
        .unwrap();
    let mut seen = String::new();
    read_until(&mut *pty.reader, &mut seen, "ready-42");
    let rt = runtime();
    sleeper.hold();
    put_to_sleep(&launch);
    let by = Instant::now() + Duration::from_secs(20);
    while !sleeper.calls().contains(&"suspend") {
        assert!(Instant::now() < by, "no suspend: {:?}", sleeper.calls());
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(&go, "").unwrap();
    wait_for(&host.root.join("go-done"));

    let saving = rt.spawn({
        let launch = Arc::clone(&launch);
        async move { launch.save_work(Duration::from_secs(20)).await }
    });
    std::thread::sleep(Duration::from_millis(500));
    sleeper.release();
    assert_eq!(rt.block_on(saving).unwrap(), Ok(()));
    assert!(
        sleeper.calls().contains(&"resume"),
        "it was not woken: {:?}",
        sleeper.calls()
    );
    let at = "refs/dot-agent-deck/substrate/p-work/feature/x";
    assert_eq!(show(&repo, at, "one.txt"), "one");
    pty.child.kill().unwrap();
}
