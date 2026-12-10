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

/// In the daemon's environment: any value holds every direct host's first
/// attach (see the module docs).
pub const HOLD_FIRST_ATTACH_ENV: &str = "DOT_AGENT_DECK_E2E_DIRECT_HOLD_FIRST_ATTACH";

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

/// Start a direct host for the pane `key`, whose agent runs in `cwd` (or
/// the host's own `work/`), relaying hooks into `hook_socket`.
pub fn provision(
    key: &str,
    cwd: Option<&str>,
    hook_socket: Option<PathBuf>,
) -> Result<RemoteLaunch, AgentPtyError> {
    let fail = |what: &str, e: &dyn std::fmt::Display| {
        AgentPtyError::Spawn(format!("the direct agent host: {what}: {e}"))
    };
    let exe = std::env::current_exe().map_err(|e| fail("no executable", &e))?;
    let root = crate::config::state_dir().join(HOSTS_DIR);
    let dir = host_dir(&root, &host_key(key)).map_err(|e| fail("no directory", &e))?;
    let log = std::fs::File::create(dir.join("host.log")).map_err(|e| fail("no log", &e))?;
    if std::env::var_os(HOLD_FIRST_ATTACH_ENV).is_some() {
        std::fs::write(dir.join(crate::agent_host::E2E_DROP_LINK_FILE), "held")
            .map_err(|e| fail("no hold", &e))?;
    }
    let work = cwd
        .filter(|c| Path::new(c).is_dir())
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("work"));
    // The host admits only this session's first attach: its claim file
    // holds the commitment to the key the session attaches with.
    let session_key = super::random_hex(32).map_err(|e| fail("no session key", &e))?;
    let claim_file = dir.join("claim");
    std::fs::write(&claim_file, super::claim_commitment(&session_key))
        .map_err(|e| fail("no claim file", &e))?;
    let mut child = std::process::Command::new(&exe)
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
    let cleanup = Box::new(move || {
        stop_host(&mut child);
    });
    Ok(RemoteLaunch::new(
        Arc::new(DirectTransport::Tcp(addr)),
        true,
        hook_socket,
        cleanup,
    )
    .with_session_key(session_key))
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
