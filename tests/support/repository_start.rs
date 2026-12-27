//! Binary-driven repository-start fixtures. The git shim replaces transport
//! only for one fixture URL; checkout, branch selection and agent launch run
//! through the real git, daemon, link and agent-host binaries.

use crate::common;
use dot_agent_deck::daemon_protocol::{KIND_REQ, KIND_RESP};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

pub const LIMIT: Duration = Duration::from_secs(30);
pub const URL: &str = "https://example.test/team/widgets.git";
/// How the line both clients show for an agent taken back after the deck
/// restarted begins ([`dot_agent_deck::agent_pty::RESTARTED_LINE`]).
pub const RESTART_NOTICE: &str = "DOT Deck restarted:";

/// The restart the deck at `socket` reports for agent `id`, as its listing
/// carries it to the clients, once it does within [`LIMIT`].
pub fn reported_restart(
    socket: &Path,
    id: &str,
) -> Option<dot_agent_deck::agent_pty::RestartedView> {
    let deadline = std::time::Instant::now() + LIMIT;
    loop {
        let restarted = crate::common::agent_records_on(socket)
            .into_iter()
            .find(|record| record.id == id)
            .and_then(|record| record.placement)
            .and_then(|placement| placement.restarted);
        if restarted.is_some() || std::time::Instant::now() >= deadline {
            return restarted;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn wait(mut predicate: impl FnMut() -> bool) -> bool {
    wait_for(LIMIT, &mut predicate)
}

pub fn wait_for(limit: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + limit;
    loop {
        if predicate() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

pub fn request(socket: &Path, body: Value) -> Value {
    request_within(socket, body, LIMIT)
}

fn request_within(socket: &Path, body: Value, limit: Duration) -> Value {
    let mut stream = UnixStream::connect(socket).expect("connect to the test's daemon");
    stream.set_read_timeout(Some(limit)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    let payload = serde_json::to_vec(&body).unwrap();
    let mut header = [KIND_REQ, 0, 0, 0, 0];
    header[1..].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    stream.write_all(&header).unwrap();
    stream.write_all(&payload).unwrap();
    stream
        .read_exact(&mut header)
        .expect("the request is answered");
    assert_eq!(header[0], KIND_RESP);
    let mut payload = vec![0; u32::from_be_bytes(header[1..].try_into().unwrap()) as usize];
    stream.read_exact(&mut payload).unwrap();
    serde_json::from_slice(&payload).unwrap()
}

pub fn start_request(command: &str, pane: &str, url: &str) -> Value {
    json!({"op":"start-agent", "command":command, "agent_type":"pi",
        "rows":40, "cols":160, "display_name":pane,
        "env":[["DOT_AGENT_DECK_PANE_ID",pane]],
        "repository":{"url":url,"branch":"feature","subdirectory":"packages/app"},
        "size":{"cpu":"1","memory":"2Gi"}})
}

/// How long reading a repository may take: a sandbox of its own is made for
/// it, on a cluster that may have to fetch the image first.
const READING: Duration = Duration::from_secs(300);

/// [`request`], for one the deck reads a repository to answer.
pub fn reading(socket: &Path, body: Value) -> Value {
    request_within(socket, body, READING)
}

/// Start the one agent `body` ([`start_request`]) describes as a client does
/// when a person presses Start: [`approved`], then start it. The first answer
/// that is a refusal, or the start's.
pub fn approve_and_start(socket: &Path, body: Value) -> Value {
    match approved(socket, body) {
        Ok(body) => request(socket, body),
        Err(refused) => refused,
    }
}

/// `body` once a person approved what it would start, with its size, which the
/// preparation takes and the start does not; the refusal otherwise.
pub fn approved(socket: &Path, mut body: Value) -> Result<Value, Value> {
    let resolved = reading(
        socket,
        json!({"op":"resolve-repository","repository":body["repository"], "command":body["command"],
            "agent_type":body["agent_type"]}),
    );
    if resolved["ok"] != true {
        return Err(resolved);
    }
    let found = &resolved["resolved_repository"];
    let size = body.as_object_mut().unwrap().remove("size");
    let prepared = reading(
        socket,
        json!({"op":"prepare-repository-orchestration", "repository":body["repository"],
            "command":body["command"], "agent_type":body["agent_type"], "size":size,
            "commit":found["commit"], "digest":found["starts"][0]["digest"],
            "approve":found["starts"][0]["revision"]}),
    );
    if !prepared["prepared_repository"].is_object() {
        return Err(prepared);
    }
    body["repository"]["prepared"] = prepared["prepared_repository"]["prepared"].clone();
    Ok(body)
}

pub fn started(socket: &Path, command: &str, pane: &str, url: &str) -> String {
    let reply = approve_and_start(socket, start_request(command, pane, url));
    assert_eq!(reply["ok"], true, "repository start must succeed: {reply}");
    reply["id"].as_str().expect("the started agent id").into()
}

fn git(dir: &Path, args: &[&str]) {
    let out = common::fixture_git(dir, dir.parent().unwrap())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

pub fn executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Replace the transport for this one synthetic HTTPS URL with a local git
/// repository. Provider traffic and other git URLs are not redirected.
pub fn transport_shim(bin: &Path, remote: &Path, url: &str) {
    std::fs::create_dir_all(bin).unwrap();
    let git_path = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let real_git = String::from_utf8(git_path.stdout).unwrap();
    executable(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nGIT_ALLOW_PROTOCOL=file:https exec {} -c protocol.file.allow=always -c {} \"$@\"\n",
            shlex::try_quote(real_git.trim()).unwrap(),
            shlex::try_quote(&format!("url.file://{}.insteadOf={url}", remote.display())).unwrap()
        ),
    );
}

pub struct DeckProcess {
    _scratch: tempfile::TempDir,
    pub root: PathBuf,
    pub socket: PathBuf,
    env: Vec<(String, String)>,
    children: Vec<Child>,
}

impl DeckProcess {
    pub fn new() -> Self {
        common::dummy_credentials_only();
        let scratch = common::harness_tempdir().unwrap();
        let root = scratch.path().to_path_buf();
        for dir in ["home", "state", "bin", "fixture"] {
            std::fs::create_dir(root.join(dir)).unwrap();
        }
        let socket = root.join("a.sock");
        let mut env = vec![
            ("HOME".into(), root.join("home").to_string_lossy().into()),
            (
                "PATH".into(),
                format!(
                    "{}:{}",
                    root.join("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            ),
            ("TERM".into(), "xterm-256color".into()),
            ("OTEL_SDK_DISABLED".into(), "true".into()),
            (
                "DOT_AGENT_DECK_SOCKET".into(),
                root.join("h.sock").to_string_lossy().into(),
            ),
            (
                "DOT_AGENT_DECK_ATTACH_SOCKET".into(),
                socket.to_string_lossy().into(),
            ),
            (
                "DOT_AGENT_DECK_STATE_DIR".into(),
                root.join("state").to_string_lossy().into(),
            ),
            ("DOT_AGENT_DECK_IDLE_SHUTDOWN_SECS".into(), "0".into()),
            ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS".into(), "540".into()),
            ("DOT_AGENT_DECK_EXIT_WHEN_ORPHANED".into(), "1".into()),
            (
                "DOT_AGENT_DECK_CLAUDE_OAUTH_TOKEN_FILE".into(),
                "/dev/null".into(),
            ),
        ];
        env.extend(
            common::config_containment_env()
                .into_iter()
                .map(|(k, v)| (k.into(), v)),
        );
        Self {
            _scratch: scratch,
            root,
            socket,
            env,
            children: vec![],
        }
    }

    /// Run the deck's CLI with `args` against this deck.
    pub fn cli(&self, args: &[&str]) -> std::process::Output {
        Command::new(common::contained_deck_binary())
            .args(args)
            .env_clear()
            .envs(self.env.iter().cloned())
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    pub fn with_env(&mut self, key: &str, value: &str) {
        self.env.push((key.into(), value.into()));
    }

    pub fn fixture_repository(&self) {
        let repo = self.root.join("fixture");
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("readme.txt"), "default branch\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "main"]);
        git(&repo, &["checkout", "-q", "-b", "feature"]);
        std::fs::create_dir_all(repo.join("packages/app")).unwrap();
        std::fs::write(
            repo.join("packages/app/repository-sentinel-2662.txt"),
            "REPOSITORY_SENTINEL_2662_F7A9\n",
        )
        .unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "feature sentinel"]);
        git(&repo, &["checkout", "-q", "main"]);
        // Rewrite exactly the fixture remote, at the transport boundary. No
        // global git configuration or developer credential helper is read.
        let quote = |s: &str| shlex::try_quote(s).unwrap().into_owned();
        transport_shim(&self.root.join("bin"), &repo, URL);
        executable(
            &self.root.join("bin/pi"),
            &format!(
                "#!/bin/sh\nexec sh {}\n",
                quote(self.root.join("agent.sh").to_str().unwrap())
            ),
        );
    }

    pub fn spawn(&mut self, cluster: bool) {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("daemon.log"))
            .unwrap();
        let mut command = Command::new(common::contained_deck_binary());
        command.args(["daemon", "serve"]);
        if cluster {
            command.arg("--cluster");
        }
        let child = command
            .env_clear()
            .envs(self.env.iter().cloned())
            .current_dir(&self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .process_group(0)
            .spawn()
            .unwrap();
        self.children.push(child);
    }

    pub fn wait_ready(&mut self) {
        assert!(
            wait(|| {
                if self
                    .children
                    .last_mut()
                    .unwrap()
                    .try_wait()
                    .unwrap()
                    .is_some()
                {
                    panic!(
                        "test daemon exited before accepting a client: {}",
                        self.log()
                    );
                }
                UnixStream::connect(&self.socket).is_ok()
            }),
            "test daemon did not accept a client: {}",
            self.log()
        );
    }

    /// Send `signal` to the daemon started last, which has not been reaped.
    pub fn signal(&mut self, signal: i32) {
        let child = self.children.last_mut().unwrap();
        assert!(
            child.try_wait().unwrap().is_none(),
            "signal only our live child"
        );
        assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
    }

    pub fn terminate(&mut self, signal: i32) {
        self.signal(signal);
        let child = self.children.last_mut().unwrap();
        assert!(
            wait(|| child.try_wait().unwrap().is_some()),
            "the old daemon must exit"
        );
    }

    pub fn replace(&mut self, signal: i32, cluster: bool) {
        self.terminate(signal);
        self.spawn(cluster);
        self.wait_ready();
    }

    pub fn exited(&mut self) -> Option<std::process::ExitStatus> {
        self.children.last_mut().unwrap().try_wait().unwrap()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("daemon.log")).unwrap_or_default()
    }
}

impl Drop for DeckProcess {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("test daemon log:\n{}", self.log());
        }
        for child in &mut self.children {
            // These groups were created by this fixture, including its
            // direct hosts. Never signal the daemon running this session.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGTERM);
            }
            // Let our direct hosts kill their agents' separate PTY groups
            // before the fallback that reaps this fixture's process group.
            wait_for(Duration::from_secs(3), || {
                let _ = child.try_wait();
                unsafe { libc::kill(-(child.id() as i32), 0) == -1 }
            });
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
        }
    }
}
