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
