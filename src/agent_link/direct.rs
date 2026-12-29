//! PRD #2662 M2, in an `e2e` build only: the direct provisioner. Instead of
//! creating a Substrate actor, a remote pane gets a real
//! `dot-agent-deck agent-host` started on the test machine, reached over
//! loopback TCP. Everything past provisioning — the link, the remote PTY,
//! the hook relay, both clients — is the production path, so lane 1 runs a
//! real agent host without a cluster.
//!
//! - [`DIRECT_ENV`]` = 1` in the DAEMON's environment turns it on: the daemon
//!   is a cluster deck ([`crate::substrate::cluster_deck::DeckKind::Direct`])
//!   that runs every agent it starts on a direct host.
//! - Each host's directory is `<state dir>/sd/<pane>` for a pane's first
//!   launch and `<state dir>/sd/<pane>-<n>` after it (`<pane>` is the
//!   pane's `DOT_AGENT_DECK_PANE_ID`, or the agent id without one, with any
//!   character outside `[A-Za-z0-9._-]` replaced by `_`), and
//!   `<state dir>/sd/<pane>.current` names the newest. In it: `listen-addr`
//!   (`tcp:127.0.0.1:<port>`), `host.log` (the host's stderr), `h.sock` (the
//!   agent's hook socket), `home/`, `work/`, and — while a test creates it —
//!   `e2e-drop-link`, which cuts the link and holds it down until removed.
//! - [`HOLD_FIRST_ATTACH_ENV`] in the DAEMON's environment writes that file
//!   into each host's directory before the host starts, so the host refuses
//!   the first attach too: the agent stays `starting` until a test removes
//!   the file, and its link is lost once the deck gives up on the first
//!   attach.
//! - PRD #2662 M4: [`SLEEP_ENV`]` = 1` in the DAEMON's environment gives each
//!   direct host a stand-in for Substrate's suspend and resume
//!   ([`DirectSleeper`]), so lane 1 can put an agent to sleep: a suspend
//!   writes `e2e-drop-link` (a dial is refused, as the router would resume a
//!   suspended actor instead) and `SIGSTOP`s the agent's process group and
//!   the host; a resume `SIGCONT`s them and removes the file. The host
//!   directory's [`SLEEP_STATE_FILE`] reads `suspended` or `running`, and a
//!   test that writes a reason into [`RESUME_FAIL_FILE`] makes every resume
//!   fail with it, as a cluster with no room does. Without the variable, a
//!   direct host never sleeps. What it does not emulate: the frozen
//!   monotonic clock, and freezing a command the agent started in a session
//!   of its own (the deck's process check keeps such an agent awake).
//! - PRD #2662 M5a: [`NETWORK_ENV`] in the DAEMON's environment gives each
//!   direct host a stand-in for its actor's egress policy ([`DirectPolicy`]),
//!   so an allow can be refused or wait without a cluster: the list is the
//!   one the deck's settings make ([`crate::substrate::egress`]), and one over Substrate's limit is
//!   refused. While [`NET_REFUSE_FILE`] is in the host's directory every
//!   write is refused, as a cluster that does not answer refuses it, and
//!   while [`NET_HOLD_FILE`] is there a write waits. Without the variable a
//!   direct host has no policy and every change is in force at once.
//! - PRD #2662 M9i: [`HOST_ENDED_FILE`] in a host's directory says how the
//!   sandbox ended, once the link is cut, and
//!   [`crate::agent_host::procs::E2E_USE_FILE`] what it uses.
//! - On Linux each direct host is a child subreaper, so a command the agent
//!   leaves with no parent is re-parented to the host, as it is in an actor,
//!   where the host is the sandbox's first process.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::remote_pty::RemoteLaunch;
use super::transport::DirectTransport;
use crate::agent_pty::AgentPtyError;
use crate::substrate::launch::READER;

/// In the daemon's environment: `1` (see the module docs).
pub const DIRECT_ENV: &str = "DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT";

/// What such a deck says of its installation. Nothing is dialled: its agents
/// run on direct hosts.
pub static INSTALL: std::sync::LazyLock<crate::substrate::cluster_deck::Install> =
    std::sync::LazyLock::new(|| crate::substrate::cluster_deck::Install {
        control_api: "api.ate-system.svc:443".into(),
        router: "atenet-router.ate-system.svc:8444".into(),
        atespace: "deck-k7m2q4xa".into(),
        kubernetes_api: "https://kubernetes.default.svc".into(),
        agent_image: format!("localhost/dot-agent-deck-agent@sha256:{}", "0".repeat(64)),
        default_size: crate::substrate::cluster_deck::InstallSize {
            cpu: "2".into(),
            memory: "4Gi".into(),
        },
        credentials: std::env::var(CREDENTIALS_ENV)
            .ok()
            .map(|rows| {
                let rows: Vec<String> = rows.split(';').map(str::to_string).collect();
                crate::substrate::credential_list::CredentialList::from_flags(&rows)
                    .unwrap_or_else(|why| panic!("{CREDENTIALS_ENV}: {why}"))
            })
            .unwrap_or_default(),
    });

/// In the daemon's environment: the credentials such a deck says it was
/// installed with, each as `FOR=REF`, separated by semicolons. No Secret is read.
pub const CREDENTIALS_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_CREDENTIALS";

/// In the daemon's environment: any value gives each direct host the stand-in
/// egress policy (see the module docs).
pub const NETWORK_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_NETWORK";

/// In a host's directory, written by a test: every write of the agent's
/// egress policy is refused, its text the transport error Substrate's
/// control API would have answered with.
pub const NET_REFUSE_FILE: &str = "e2e-net-refuse";

/// In a host's directory, written by a test: a write of the agent's egress
/// policy waits while the file exists.
pub const NET_HOLD_FILE: &str = "e2e-net-hold";

/// In the daemon's environment: any value holds the first attach of every
/// direct host that runs an agent (see the module docs).
pub const HOLD_FIRST_ATTACH_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_HOLD_FIRST_ATTACH";

/// In the daemon's environment: every direct host's start fails for good
/// with this value as its reason, as an actor's start does when Substrate
/// refuses it ("the cluster has no room for the agent: …"). A host that only
/// reads a repository starts, as if the room was taken since. The host is
/// started and then stopped by the launch's cleanup, as a refused actor is
/// deleted.
pub const START_FAIL_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_START_FAIL";

/// In the daemon's environment: a file that, while it exists, has every direct
/// host that runs an agent fail its start as [`START_FAIL_ENV`] does, for want
/// of room in the cluster, with the file's text as Substrate's words: at once,
/// or a second later when they have [`LATER`] in them.
pub const NO_ROOM_FILE_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_NO_ROOM_FILE";

/// See [`NO_ROOM_FILE_ENV`].
pub const LATER: &str = "after a second";

/// In a host's directory, written by a test before it cuts the link: how the
/// host ended, as Substrate would say it of an actor: `out of memory`,
/// `deleted`, or the words of another failure. The process runs on until the
/// agent is closed.
pub const HOST_ENDED_FILE: &str = "e2e-host-ended";

/// The direct transport to the host in `dir`. Its preparation fails with
/// `refused` ([`START_FAIL_ENV`]).
#[derive(Debug)]
struct DirectHost {
    inner: DirectTransport,
    dir: PathBuf,
    refused: Option<String>,
    /// It was refused for want of room ([`NO_ROOM_FILE_ENV`]).
    no_room: bool,
}

impl super::transport::LinkTransport for DirectHost {
    fn prepare(&self) -> super::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            // As long as a cluster takes to say so.
            if self.no_room() && self.refused.as_ref().is_some_and(|w| w.contains(LATER)) {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            self.refused.clone().map_or(Ok(()), Err)
        })
    }

    fn no_room(&self) -> bool {
        self.no_room && self.refused.is_some()
    }

    fn ended(&self) -> super::transport::BoxFuture<'_, Option<super::transport::HostEnd>> {
        use super::transport::HostEnd;
        let how = std::fs::read_to_string(self.dir.join(HOST_ENDED_FILE)).ok();
        let how = how.map(|how| match how.trim() {
            "out of memory" => HostEnd::OutOfMemory,
            "deleted" => HostEnd::Deleted,
            words => HostEnd::Crashed(crate::untrusted_text::mark_substrate_text(words)),
        });
        Box::pin(std::future::ready(how))
    }

    fn dial(
        &self,
    ) -> super::transport::BoxFuture<'_, std::io::Result<Box<dyn super::transport::LinkIo>>> {
        self.inner.dial()
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
}

/// In the daemon's environment: `1` gives each direct host the stand-in
/// sleeper (see the module docs).
pub const SLEEP_ENV: &str = "DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP";

/// In a host's directory: `suspended` or `running`, written by the stand-in
/// sleeper.
pub const SLEEP_STATE_FILE: &str = "e2e-sleep-state";

/// In a host's directory, written by a test: every resume fails with its
/// text.
pub const RESUME_FAIL_FILE: &str = "e2e-resume-fail";

/// The directory under the state dir that holds the hosts.
pub const HOSTS_DIR: &str = "sd";

/// How long the host has to start listening.
const LISTEN_LIMIT: Duration = Duration::from_secs(15);

/// Whether the daemon's environment turns the direct provisioner on.
pub fn enabled() -> bool {
    std::env::var(DIRECT_ENV).as_deref() == Ok("1")
}

/// `pane` as a file name.
pub fn host_key(pane: &str) -> String {
    pane.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// How much of a key names its host's directory.
const HOST_DIR_NAME: usize = 24;

/// A fresh directory for `key`'s next host, recorded as its current one.
fn host_dir(root: &Path, key: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    // The host's sockets are in it, and a unix socket's path is short.
    let short: String = key.chars().take(HOST_DIR_NAME).collect();
    let mut n = 1u32;
    let dir = loop {
        let name = if n == 1 {
            short.clone()
        } else {
            format!("{short}-{n}")
        };
        let dir = root.join(&name);
        match std::fs::create_dir(&dir) {
            Ok(()) => break dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    };
    let current = root.join(format!("{key}.current"));
    let tmp = root.join(format!("{key}.current.tmp"));
    std::fs::write(&tmp, dir.to_string_lossy().as_bytes())?;
    std::fs::rename(tmp, current)?;
    Ok(dir)
}

/// Start a direct host for the pane `key`, relaying hooks into
/// `hook_socket`. As in an actor, the agent works on a clone of the repository
/// `opts` names, in the host's own `work/`.
pub fn provision(
    key: &str,
    opts: &crate::agent_pty::SpawnOptions<'_>,
    hook_socket: Option<PathBuf>,
) -> Result<RemoteLaunch, AgentPtyError> {
    let fail = |what: &str, e: &dyn std::fmt::Display| {
        AgentPtyError::Spawn(format!("the direct agent host: {what}: {e}"))
    };
    // First, so a refusal starts no host.
    let checkout = crate::substrate::repository::prepare(opts).map_err(AgentPtyError::Spawn)?;
    let exe = std::env::current_exe().map_err(|e| fail("no executable", &e))?;
    let root = crate::config::state_dir().join(HOSTS_DIR);
    let dir = host_dir(&root, &host_key(key)).map_err(|e| fail("no directory", &e))?;
    let log = std::fs::File::create(dir.join("host.log")).map_err(|e| fail("no log", &e))?;
    if std::env::var_os(HOLD_FIRST_ATTACH_ENV).is_some() && opts.command != Some(READER) {
        std::fs::write(dir.join(crate::agent_host::E2E_DROP_LINK_FILE), "held")
            .map_err(|e| fail("no hold", &e))?;
    }
    let work = dir.join("work");
    // The host admits only this session's first attach: its claim file
    // holds the commitment to the key the session attaches with.
    let session_key = super::random_hex(32).map_err(|e| fail("no session key", &e))?;
    let claim_file = dir.join("claim");
    std::fs::write(&claim_file, super::claim_commitment(&session_key))
        .map_err(|e| fail("no claim file", &e))?;
    let mut command = std::process::Command::new(&exe);
    // Qodo finding 45: in an actor the host is the sandbox's first process
    // (measured on KinD: `/proc/1/cmdline` is `dot-agent-deck agent-host`),
    // so a command the agent leaves with no parent is re-parented to the host
    // and the process check counts it. The stand-in host is made a child
    // subreaper for the same effect; without it such a command would be
    // re-parented away from the host, and the agent would sleep while it ran.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `prctl(2)` is async-signal-safe and touches only the
        // child between `fork` and `exec`; the attribute survives `exec`.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
    }
    let mut child = command
        .arg("agent-host")
        .arg("--claim-file")
        .arg(&claim_file)
        .arg("--listen")
        .arg("tcp:127.0.0.1:0")
        .arg("--state")
        .arg(&dir)
        .arg("--hook-socket")
        .arg(dir.join("h.sock"))
        .arg("--home")
        .arg(dir.join("home"))
        .arg("--work")
        .arg(&work)
        .arg("--exe")
        .arg(&exe)
        .arg("--exit-with-parent")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| fail("cannot start", &e))?;
    let addr_file = dir.join(crate::agent_host::LISTEN_ADDR_FILE);
    let deadline = Instant::now() + LISTEN_LIMIT;
    let addr: std::net::SocketAddr = loop {
        if let Ok(text) = std::fs::read_to_string(&addr_file)
            && let Some(addr) = text.strip_prefix("tcp:").and_then(|a| a.parse().ok())
        {
            break addr;
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(fail(
                "exited before listening",
                &format!("{status} (see {})", dir.join("host.log").display()),
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(fail("did not listen in time", &dir.display()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    tracing::info!(dir = %dir.display(), %addr, "direct agent host started");
    let saved = crate::substrate::cluster_state::SavedHost::Direct {
        dir: dir.clone(),
        addr: addr.to_string(),
        pid: child.id(),
    };
    let sleeper = Arc::new(DirectSleeper::new(child.id(), dir.clone()));
    let thaw = Arc::clone(&sleeper);
    let cleanup = Box::new(move || {
        // A host stopped by a suspend would sit out the `SIGTERM`, and its
        // frozen agent would outlive the `SIGKILL` that follows.
        thaw.thaw();
        stop_host(&mut child);
        // The checkout goes with its sandbox, as an actor's disk does.
        let _ = std::fs::remove_dir_all(work);
    });
    let words = std::env::var_os(NO_ROOM_FILE_ENV).and_then(|at| std::fs::read_to_string(at).ok());
    let no_room = words.map(|words| {
        let words = crate::untrusted_text::mark_substrate_text(words.trim());
        format!("the cluster has no room for the agent: {words}")
    });
    let full = no_room.is_some();
    let refused = no_room.or_else(|| std::env::var(START_FAIL_ENV).ok());
    let transport = DirectHost {
        inner: DirectTransport::Tcp(addr),
        dir,
        no_room: full,
        refused: refused.filter(|why| !why.is_empty() && opts.command != Some(READER)),
    };
    let launch = RemoteLaunch::new(Arc::new(transport), true, hook_socket, cleanup)
        .with_session_key(session_key)
        .with_saved_host(saved)
        .with_checkout(checkout);
    Ok(if std::env::var(SLEEP_ENV).as_deref() == Ok("1") {
        launch.with_sleeper(sleeper)
    } else {
        launch
    })
}

/// PRD #2662 M9a: the launch over the direct host in `dir`, listening on
/// `addr`, which a daemon process before this one started as process `pid`
/// and left running. Closing the agent stops that process, while it is
/// still the host of `dir`.
pub fn adopt(
    dir: &Path,
    addr: &str,
    pid: u32,
    session_key: String,
    hook_socket: Option<PathBuf>,
) -> Result<RemoteLaunch, String> {
    let socket: std::net::SocketAddr = addr
        .parse()
        .map_err(|e| format!("the direct agent host's address {addr}: {e}"))?;
    let sleeper = Arc::new(DirectSleeper::new(pid, dir.to_path_buf()));
    let thaw = Arc::clone(&sleeper);
    let host_dir = dir.to_path_buf();
    let cleanup = Box::new(move || {
        thaw.thaw();
        stop_adopted_host(pid, &host_dir);
        let _ = std::fs::remove_dir_all(host_dir.join("work"));
    });
    let launch = RemoteLaunch::new(
        Arc::new(DirectHost {
            inner: DirectTransport::Tcp(socket),
            dir: dir.to_path_buf(),
            refused: None,
            no_room: false,
        }),
        true,
        hook_socket,
        cleanup,
    )
    .with_session_key(session_key)
    .with_saved_host(crate::substrate::cluster_state::SavedHost::Direct {
        dir: dir.to_path_buf(),
        addr: addr.to_string(),
        pid,
    });
    Ok(if std::env::var(SLEEP_ENV).as_deref() == Ok("1") {
        launch.with_sleeper(sleeper)
    } else {
        launch
    })
}

/// Whether process `pid` is the agent host of `dir`, by its command line, so
/// a pid the system has since given to another process is never signalled.
fn is_host_of(pid: u32, dir: &Path) -> bool {
    let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let dir = dir.as_os_str().as_encoded_bytes();
    let mut args = cmdline.split(|b| *b == 0);
    args.any(|arg| arg == b"agent-host") && cmdline.split(|b| *b == 0).any(|arg| arg == dir)
}

/// Stop the adopted host `pid` of `dir`: `SIGTERM`, then `SIGKILL` after
/// three seconds, each only while the process is still that host.
fn stop_adopted_host(pid: u32, dir: &Path) {
    let signal = |signo| {
        if is_host_of(pid, dir) {
            // SAFETY: `kill(2)` on a pid just read back as the host of `dir`.
            unsafe {
                libc::kill(pid as libc::pid_t, signo);
            }
        }
    };
    signal(libc::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && is_host_of(pid, dir) {
        std::thread::sleep(Duration::from_millis(20));
    }
    signal(libc::SIGKILL);
}

/// `launch`, the direct host started for the pane `key`, with, under
/// [`NETWORK_ENV`], the stand-in egress policy.
pub fn with_network(launch: RemoteLaunch, key: &str) -> RemoteLaunch {
    let pointer = crate::config::state_dir()
        .join(HOSTS_DIR)
        .join(format!("{}.current", host_key(key)));
    let dir = std::env::var_os(NETWORK_ENV)
        .and_then(|_| std::fs::read_to_string(pointer).ok())
        .map(|dir| PathBuf::from(dir.trim()));
    let Some(dir) = dir else {
        return launch.with_network(Vec::new(), None);
    };
    let settings =
        crate::substrate::settings::load_from(&crate::substrate::settings::settings_path())
            .unwrap_or_default();
    let policy = DirectPolicy {
        dir,
        network: std::sync::Mutex::new(settings.network.clone()),
        settings,
    };
    let allow = crate::substrate::egress::allow_list(crate::substrate::egress::Inputs {
        settings: &policy.settings,
        credentials: &[],
        agent: &[],
    });
    launch.with_network(allow, Some(Arc::new(policy)))
}

/// PRD #2662 M5a: the direct host's stand-in for its actor's egress policy
/// (see the module docs). Nothing enforces it: a direct host's agent runs on
/// this machine's own network.
#[derive(Debug)]
pub struct DirectPolicy {
    dir: PathBuf,
    /// The deck's settings as they were when the host started.
    settings: crate::substrate::settings::SubstrateSettings,
    /// The deck's network in force.
    network: std::sync::Mutex<crate::substrate::settings::NetworkSettings>,
}

impl DirectPolicy {
    /// The deck's network `change` makes from what is in force.
    fn candidate(
        &self,
        change: &super::remote_pty::PolicyChange,
    ) -> crate::substrate::settings::NetworkSettings {
        let in_force = self.network.lock().unwrap_or_else(|e| e.into_inner());
        change.deck.clone().unwrap_or_else(|| in_force.clone())
    }

    /// The list `change` makes, refused when Substrate would not take it.
    fn list(&self, change: &super::remote_pty::PolicyChange) -> Result<Vec<String>, String> {
        let settings = crate::substrate::settings::SubstrateSettings {
            network: self.candidate(change),
            ..self.settings.clone()
        };
        let inputs = crate::substrate::egress::Inputs {
            settings: &settings,
            credentials: &[],
            agent: &change.agent,
        };
        crate::substrate::egress::policy("e2e", inputs)?;
        Ok(crate::substrate::egress::allow_list(inputs))
    }
}

impl super::remote_pty::NetworkPolicy for DirectPolicy {
    fn check(&self, change: &super::remote_pty::PolicyChange) -> Result<(), String> {
        self.list(change).map(|_| ())
    }

    fn apply(
        &self,
        change: super::remote_pty::PolicyChange,
    ) -> super::transport::BoxFuture<'_, Result<Vec<String>, super::remote_pty::WriteError>> {
        Box::pin(async move {
            let list = self.list(&change)?;
            while self.dir.join(NET_HOLD_FILE).exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            if let Ok(why) = std::fs::read_to_string(self.dir.join(NET_REFUSE_FILE)) {
                // The words the actor's own policy writer answers with.
                return Err(format!(
                    "the agent's network was not updated: {}",
                    crate::substrate::control::classify_status(
                        tonic::Code::Unavailable,
                        why.trim()
                    )
                )
                .into());
            }
            let next = self.candidate(&change);
            *self.network.lock().unwrap_or_else(|e| e.into_inner()) = next;
            Ok(list)
        })
    }

    fn deck_in_force(&self) -> Option<crate::substrate::settings::NetworkSettings> {
        Some(
            self.network
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        )
    }
}

/// PRD #2662 M4: the direct host's stand-in for Substrate's suspend and
/// resume (see the module docs).
#[derive(Debug)]
pub struct DirectSleeper {
    host_pid: u32,
    dir: PathBuf,
    /// The agent's process group while it is stopped.
    frozen: std::sync::Mutex<Option<i32>>,
}

impl DirectSleeper {
    pub fn new(host_pid: u32, dir: PathBuf) -> Self {
        Self {
            host_pid,
            dir,
            frozen: std::sync::Mutex::new(None),
        }
    }

    fn write_state(&self, state: &str) -> Result<(), String> {
        std::fs::write(self.dir.join(SLEEP_STATE_FILE), state)
            .map_err(|e| format!("the sleep state could not be written: {e}"))
    }

    /// `SIGCONT` the host and the agent's group, when a suspend stopped
    /// them. Review A5-5: the group is continued only while this machine's
    /// own process table still shows it as the host's agent.
    pub fn thaw(&self) {
        let Some(pgid) = self.frozen.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        // SAFETY: `kill(2)` with a signal that only resumes, on the host,
        // our own child, not yet reaped.
        unsafe {
            libc::kill(self.host_pid as libc::pid_t, libc::SIGCONT);
        }
        if self.agent_group(pgid).is_ok() {
            // SAFETY: as above, on a group this machine's process table
            // shows is led by a descendant of the host.
            unsafe {
                libc::kill(-pgid, libc::SIGCONT);
            }
        }
    }

    /// Review A5-5: `pgid` checked on this machine's own process table, not
    /// on the host's word: a group whose leader (pid `pgid`) leads it and
    /// descends from this sleeper's host, our own child.
    fn agent_group(&self, pgid: i32) -> Result<(), String> {
        if pgid <= 1 {
            return Err("the agent's process group is not known".into());
        }
        // SAFETY: `getpgid(2)` only reads.
        if unsafe { libc::getpgid(pgid as libc::pid_t) } != pgid as libc::pid_t {
            return Err("the agent's process group has no leader here".into());
        }
        let mut at = pgid as u32;
        for _ in 0..MAX_AGENT_DEPTH {
            match crate::platform::proc::parent_pid_of(at) {
                Some(up) if up == self.host_pid => return Ok(()),
                Some(up) if up > 1 && up != at => at = up,
                _ => break,
            }
        }
        Err("the agent's process group is not the host's agent".into())
    }
}

/// Review A5-5: how far below its host the stand-in looks for an agent's
/// group leader (the host starts it directly, under at most a shell).
const MAX_AGENT_DEPTH: usize = 8;

impl super::transport::Sleeper for DirectSleeper {
    fn suspend(
        &self,
        hint: super::transport::SuspendHint,
    ) -> super::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let pgid = hint
                .agent_pgid
                .filter(|pgid| *pgid > 1)
                .ok_or("the agent's process group is not known")?;
            // Review A5-5: the hint must name this host, and the group must
            // be its agent's on this machine's own process table.
            if hint.host_pid != Some(self.host_pid) {
                return Err("the process table is not this host's".to_string());
            }
            self.agent_group(pgid)?;
            let drop_link = self.dir.join(crate::agent_host::E2E_DROP_LINK_FILE);
            std::fs::write(&drop_link, "asleep")
                .map_err(|e| format!("the host could not be held: {e}"))?;
            // SAFETY: `kill(2)` on the agent's group, checked just above to
            // be led by a descendant of the host, and on the host, our own
            // child, not yet reaped.
            let group = unsafe { libc::kill(-pgid, libc::SIGSTOP) };
            if group != 0 {
                let _ = std::fs::remove_file(&drop_link);
                return Err(format!(
                    "the agent could not be stopped: {}",
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: as above.
            let host = unsafe { libc::kill(self.host_pid as libc::pid_t, libc::SIGSTOP) };
            if host != 0 {
                let why = std::io::Error::last_os_error();
                // SAFETY: continues the group stopped just above.
                unsafe {
                    libc::kill(-pgid, libc::SIGCONT);
                }
                let _ = std::fs::remove_file(&drop_link);
                return Err(format!("the agent host could not be stopped: {why}"));
            }
            *self.frozen.lock().unwrap_or_else(|e| e.into_inner()) = Some(pgid);
            self.write_state("suspended")
        })
    }

    fn resume(&self) -> super::transport::BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if let Ok(why) = std::fs::read_to_string(self.dir.join(RESUME_FAIL_FILE)) {
                return Err(why.trim().to_string());
            }
            // Removed before the host runs again, so it does not cut the
            // next attach.
            let _ = std::fs::remove_file(self.dir.join(crate::agent_host::E2E_DROP_LINK_FILE));
            self.thaw();
            self.write_state("running")
        })
    }
}

/// `SIGTERM` the host (which ends its agent's group), then `SIGKILL` it
/// if it lingers.
fn stop_host(child: &mut std::process::Child) {
    // SAFETY: `kill(2)` on our own child's pid, which `child` still owns
    // (not yet reaped), so the pid cannot have been reused.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

// This module exists only in the `e2e` build, so its tests sit in a module
// named `e2e_only…`, which the lane-1 shard filter selects.
#[cfg(test)]
mod e2e_only_tests {
    use super::*;

    /// A process's state letter in `/proc/<pid>/stat` (`T` when stopped).
    #[cfg(target_os = "linux")]
    fn proc_state(pid: u32) -> char {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let after = &stat[stat.rfind(')').unwrap() + 2..];
        after.chars().next().unwrap()
    }

    #[cfg(target_os = "linux")]
    fn wait_state(pid: u32, want: char) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while proc_state(pid) != want {
            assert!(Instant::now() < deadline, "{pid} never reached {want}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// PRD #2662 M4: the stand-in sleeper stops the agent's group and the
    /// host, holds the link, and says so in its state file; a resume with a
    /// failure written fails with it and leaves them stopped; a resume
    /// without one continues them and lets the link go; the cleanup's thaw
    /// continues a host left asleep. Review A5-5: a hint that does not name
    /// this host, or names a group that is not the host's agent on this
    /// machine, stops nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_stand_in_sleeper_stops_and_continues_the_agent_and_its_host() {
        use crate::agent_link::transport::{Sleeper, SuspendHint};
        use std::io::BufRead;
        use std::os::unix::process::CommandExt;
        let dir = crate::test_temp::tempdir().unwrap();
        // The host starts its agent in a group of its own, as the agent host
        // does, and the agent says its pid once it leads that group. The
        // group comes from `setsid`, not from `set -m`: the dash on CI's
        // runners turns job control off without a tty, which left the agent
        // in the host's group. `setsid` runs in place (a background job is
        // not a group leader, so it does not fork), keeping the agent the
        // host's child.
        let mut host = std::process::Command::new("sh")
            .args([
                "-c",
                "setsid sh -c 'echo $$; exec sleep 60' & exec sleep 60",
            ])
            .stdout(std::process::Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(host.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let agent: u32 = line.trim().parse().unwrap();
        // A group on this machine that is not the host's agent.
        let mut stranger = std::process::Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let sleeper = DirectSleeper::new(host.id(), dir.path().to_path_buf());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let hint = SuspendHint {
            host_pid: Some(host.id()),
            agent_pgid: Some(agent as i32),
        };
        let state = || std::fs::read_to_string(dir.path().join(SLEEP_STATE_FILE)).unwrap();
        let held = || {
            dir.path()
                .join(crate::agent_host::E2E_DROP_LINK_FILE)
                .exists()
        };

        assert!(
            runtime
                .block_on(sleeper.suspend(SuspendHint::default()))
                .is_err(),
            "no group known: it stays awake"
        );
        for wrong in [
            SuspendHint {
                host_pid: None,
                agent_pgid: Some(agent as i32),
            },
            SuspendHint {
                host_pid: Some(host.id()),
                agent_pgid: Some(stranger.id() as i32),
            },
        ] {
            assert!(
                runtime.block_on(sleeper.suspend(wrong)).is_err(),
                "{wrong:?} stops nothing"
            );
        }
        assert_ne!(proc_state(stranger.id()), 'T', "the stranger runs on");
        assert!(!held());

        runtime.block_on(sleeper.suspend(hint)).unwrap();
        wait_state(host.id(), 'T');
        wait_state(agent, 'T');
        assert_eq!(state(), "suspended");
        assert!(held(), "the link is held while asleep");

        std::fs::write(
            dir.path().join(RESUME_FAIL_FILE),
            "the cluster has no room for the agent\n",
        )
        .unwrap();
        assert_eq!(
            runtime.block_on(sleeper.resume()),
            Err("the cluster has no room for the agent".to_string())
        );
        assert_eq!(proc_state(agent), 'T', "a failed resume leaves it asleep");
        std::fs::remove_file(dir.path().join(RESUME_FAIL_FILE)).unwrap();
        runtime.block_on(sleeper.resume()).unwrap();
        wait_state(host.id(), 'S');
        wait_state(agent, 'S');
        assert_eq!(state(), "running");
        assert!(!held(), "the link is let go");

        runtime.block_on(sleeper.suspend(hint)).unwrap();
        wait_state(agent, 'T');
        sleeper.thaw();
        wait_state(host.id(), 'S');
        wait_state(agent, 'S');
        // SAFETY: the agent is the host's child, which the test ends.
        unsafe {
            libc::kill(agent as libc::pid_t, libc::SIGKILL);
        }
        for child in [&mut host, &mut stranger] {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    #[test]
    fn a_host_key_is_a_file_name() {
        assert_eq!(host_key("pane-1"), "pane-1");
        assert_eq!(host_key("a/b c"), "a_b_c");
    }

    #[test]
    fn each_launch_gets_a_fresh_directory_and_the_newest_is_current() {
        let root = crate::test_temp::tempdir().unwrap();
        let first = host_dir(root.path(), "p").unwrap();
        let second = host_dir(root.path(), "p").unwrap();
        assert_eq!(first, root.path().join("p"));
        assert_eq!(second, root.path().join("p-2"));
        assert_eq!(
            std::fs::read_to_string(root.path().join("p.current")).unwrap(),
            second.to_string_lossy()
        );
    }
}
