//! PRD #2662 M2, in an `e2e` build only: the direct provisioner. Instead of
//! creating a Substrate actor, a remote pane gets a real
//! `dot-agent-deck agent-host` started on the test machine, reached over
//! loopback TCP. Everything past provisioning — the link, the remote PTY,
//! the hook relay, both clients — is the production path, so lane 1 runs a
//! real agent host without a cluster.
//!
//! - [`DIRECT_ENV`] in the DAEMON's environment turns it on: `all` places
//!   every agent the daemon starts on a direct host; `1` places only an
//!   agent whose own environment carries [`RUNS_IN_ENV`]` = substrate`.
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
//!   one the deck's settings and the role's `network` make
//!   ([`crate::substrate::egress`]), and one over Substrate's limit is
//!   refused. While [`NET_REFUSE_FILE`] is in the host's directory every
//!   write is refused, as a cluster that does not answer refuses it, and
//!   while [`NET_HOLD_FILE`] is there a write waits. Without the variable a
//!   direct host has no policy and every change is in force at once.
//! - On Linux each direct host is a child subreaper, so a command the agent
//!   leaves with no parent is re-parented to the host, as it is in an actor,
//!   where the host is the sandbox's first process.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::remote_pty::RemoteLaunch;
use super::transport::DirectTransport;
use crate::agent_pty::AgentPtyError;

/// In the daemon's environment: `all` or `1` (see the module docs).
pub const DIRECT_ENV: &str = "DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT";

/// In an agent's environment: `substrate` places it on a direct host when
/// [`DIRECT_ENV`] is `1`.
pub const RUNS_IN_ENV: &str = "DOT_AGENT_DECK_E2E_RUNS_IN";

/// In an agent's environment, PRD #2662 M5a: the role `network` its
/// placement was given, comma-separated. A direct host's agent has no egress
/// policy, so this is how the stand-in learns the role's hosts and hands them
/// to its host as a real actor's allow list would be (the host's e2e status
/// file shows them). The last one in the environment counts, as a respawn's
/// placement appends its own after the predecessor's.
pub const ROLE_NETWORK_ENV: &str = "DOT_AGENT_DECK_E2E_ROLE_NETWORK";

/// In an agent's environment, PRD #2662 M5a: the `env_passthrough` names its
/// placement was given, comma-separated, as [`ROLE_NETWORK_ENV`] is for its
/// hosts. A test that starts a direct host's agent without a role names its
/// fixture's variables here.
pub const ENV_PASSTHROUGH_ENV: &str = "DOT_AGENT_DECK_E2E_ENV_PASSTHROUGH";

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

/// The role `network` [`ROLE_NETWORK_ENV`] names in `env`.
pub fn role_network(env: &[(String, String)]) -> Vec<String> {
    list_in(env, ROLE_NETWORK_ENV)
}

/// The variables [`ENV_PASSTHROUGH_ENV`] names in `env`.
pub fn env_passthrough(env: &[(String, String)]) -> Vec<String> {
    list_in(env, ENV_PASSTHROUGH_ENV)
}

/// The comma-separated list `name` last holds in `env`.
fn list_in(env: &[(String, String)], name: &str) -> Vec<String> {
    env.iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| {
            v.split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// In the daemon's environment: any value holds every direct host's first
/// attach (see the module docs).
pub const HOLD_FIRST_ATTACH_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_HOLD_FIRST_ATTACH";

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

/// Whether the daemon's environment turns the direct provisioner on at all,
/// so the deck offers "Run in: Substrate" without a cluster.
pub fn enabled() -> bool {
    matches!(std::env::var(DIRECT_ENV).as_deref(), Ok("all") | Ok("1"))
}

/// Whether this spawn runs on a direct host.
pub fn wants_direct(env: &[(String, String)]) -> bool {
    match std::env::var(DIRECT_ENV).as_deref() {
        Ok("all") => true,
        Ok("1") => env
            .iter()
            .rev()
            .find(|(k, _)| k == RUNS_IN_ENV)
            .is_some_and(|(_, v)| v == "substrate"),
        _ => false,
    }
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

/// A fresh directory for `key`'s next host, recorded as its current one.
fn host_dir(root: &Path, key: &str) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(root)?;
    let mut n = 1u32;
    let dir = loop {
        let name = if n == 1 {
            key.to_string()
        } else {
            format!("{key}-{n}")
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
/// `hook_socket`. As in an actor (PRD #2662 M5b), a `cwd` in a git repository
/// gives the agent a checkout of it in the host's own `work/`; any other
/// `cwd` the agent runs in itself, which an actor could not.
pub fn provision(
    key: &str,
    cwd: Option<&str>,
    hook_socket: Option<PathBuf>,
) -> Result<RemoteLaunch, AgentPtyError> {
    let fail = |what: &str, e: &dyn std::fmt::Display| {
        AgentPtyError::Spawn(format!("the direct agent host: {what}: {e}"))
    };
    // First, so a refusal starts no host.
    let settings =
        crate::substrate::settings::load_from(&crate::substrate::settings::settings_path())
            .unwrap_or_default();
    let checkout =
        crate::substrate::work::for_start(cwd, &settings, &[]).map_err(AgentPtyError::Spawn)?;
    let exe = std::env::current_exe().map_err(|e| fail("no executable", &e))?;
    let root = crate::config::state_dir().join(HOSTS_DIR);
    let dir = host_dir(&root, &host_key(key)).map_err(|e| fail("no directory", &e))?;
    let log = std::fs::File::create(dir.join("host.log")).map_err(|e| fail("no log", &e))?;
    if std::env::var_os(HOLD_FIRST_ATTACH_ENV).is_some() {
        std::fs::write(dir.join(crate::agent_host::E2E_DROP_LINK_FILE), "held")
            .map_err(|e| fail("no hold", &e))?;
    }
    let work = cwd
        .filter(|c| checkout.is_none() && Path::new(c).is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("work"));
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
    let addr = loop {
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
    let sleeper = Arc::new(DirectSleeper::new(child.id(), dir));
    let thaw = Arc::clone(&sleeper);
    let cleanup = Box::new(move || {
        // A host stopped by a suspend would sit out the `SIGTERM`, and its
        // frozen agent would outlive the `SIGKILL` that follows.
        thaw.thaw();
        stop_host(&mut child);
    });
    let launch = RemoteLaunch::new(
        Arc::new(DirectTransport::Tcp(addr)),
        true,
        hook_socket,
        cleanup,
    )
    .with_session_key(session_key);
    let launch = match checkout {
        Some(checkout) => launch.with_checkout(checkout),
        None => launch,
    };
    Ok(if std::env::var(SLEEP_ENV).as_deref() == Ok("1") {
        launch.with_sleeper(sleeper)
    } else {
        launch
    })
}

/// `launch`, the direct host started for the pane `key`, with its role's
/// `network` and, under [`NETWORK_ENV`], the stand-in egress policy.
pub fn with_network(launch: RemoteLaunch, key: &str, role: Vec<String>) -> RemoteLaunch {
    let pointer = crate::config::state_dir()
        .join(HOSTS_DIR)
        .join(format!("{}.current", host_key(key)));
    let dir = std::env::var_os(NETWORK_ENV)
        .and_then(|_| std::fs::read_to_string(pointer).ok())
        .map(|dir| PathBuf::from(dir.trim()));
    let Some(dir) = dir else {
        return launch.with_network(Vec::new(), role, None);
    };
    let settings =
        crate::substrate::settings::load_from(&crate::substrate::settings::settings_path())
            .unwrap_or_default();
    let policy = DirectPolicy {
        dir,
        network: std::sync::Mutex::new((settings.network.clone(), role.clone())),
        settings,
    };
    let allow = crate::substrate::egress::allow_list(crate::substrate::egress::Inputs {
        settings: &policy.settings,
        credentials: &[],
        role: &role,
        agent: &[],
    });
    launch.with_network(allow, role, Some(Arc::new(policy)))
}

/// PRD #2662 M5a: the direct host's stand-in for its actor's egress policy
/// (see the module docs). Nothing enforces it: a direct host's agent runs on
/// this machine's own network.
#[derive(Debug)]
pub struct DirectPolicy {
    dir: PathBuf,
    /// The deck's settings as they were when the host started.
    settings: crate::substrate::settings::SubstrateSettings,
    /// The deck and role networks in force.
    network: std::sync::Mutex<(crate::substrate::settings::NetworkSettings, Vec<String>)>,
}

impl DirectPolicy {
    /// The deck and role networks `change` makes from what is in force.
    fn candidate(
        &self,
        change: &super::remote_pty::PolicyChange,
    ) -> (crate::substrate::settings::NetworkSettings, Vec<String>) {
        let (deck, role) = self
            .network
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        (
            change.deck.clone().unwrap_or(deck),
            change.role.clone().unwrap_or(role),
        )
    }

    /// The list `change` makes, refused when Substrate would not take it.
    fn list(&self, change: &super::remote_pty::PolicyChange) -> Result<Vec<String>, String> {
        let (network, role) = self.candidate(change);
        let settings = crate::substrate::settings::SubstrateSettings {
            network,
            ..self.settings.clone()
        };
        let inputs = crate::substrate::egress::Inputs {
            settings: &settings,
            credentials: &[],
            role: &role,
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
                .0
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
