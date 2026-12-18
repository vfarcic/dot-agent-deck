//! A direct stand-in host restarted as a sandbox's host is when its sandbox
//! restarts, so the deck loses a link it had established: the helpers
//! `tests/e2e_control_plane.rs` (`substrate/pane/002`) and the docs
//! screenshots share. Linux only: the host's command line is read from
//! `/proc`.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long a host has to stop, and its replacement to listen.
const LIMIT: Duration = Duration::from_secs(20);

/// The current host directory of the pane `pane`.
pub fn current_host_dir(state_dir: &Path, pane: &str) -> PathBuf {
    let hosts = state_dir.join(dot_agent_deck::agent_link::direct::HOSTS_DIR);
    let current = hosts.join(format!(
        "{}.current",
        dot_agent_deck::agent_link::direct::host_key(pane)
    ));
    PathBuf::from(std::fs::read_to_string(&current).unwrap_or_else(|e| {
        panic!(
            "{pane}'s host directory ({}): {e}; {:?}",
            current.display(),
            std::fs::read_dir(&hosts)
                .map(|d| d.flatten().map(|e| e.file_name()).collect::<Vec<_>>())
        )
    }))
}

/// A host [`restart`] started, stopped when dropped.
pub struct RestartedHost(std::process::Child);

impl Drop for RestartedHost {
    fn drop(&mut self) {
        // SAFETY: `kill(2)` on this child's own pid.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let _ = self.0.wait();
    }
}

fn split(bytes: Vec<u8>) -> Vec<OsString> {
    bytes
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| OsStr::from_bytes(part).to_os_string())
        .collect()
}

/// Restart the direct host serving `dir`: stop it by its pid with `SIGTERM`,
/// which ends its agent with it, and start the same program again with the
/// same environment, on the same address and the same directory. The new
/// host has a new boot, so the deck, reconnecting, is told the host
/// restarted and its agent with it.
pub fn restart(dir: &Path) -> RestartedHost {
    let addr_file = dir.join(dot_agent_deck::agent_host::LISTEN_ADDR_FILE);
    let addr = std::fs::read_to_string(&addr_file).unwrap();
    let addr = addr.trim().to_string();
    // The host whose `--state` is this directory: the test's own sandbox
    // path, so no other process matches it.
    let (pid, args) = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .find_map(|pid| {
            let args = split(std::fs::read(format!("/proc/{pid}/cmdline")).ok()?);
            let hosts_here = args.iter().any(|a| a == "agent-host")
                && args
                    .windows(2)
                    .any(|w| w[0] == "--state" && Path::new(&w[1]) == dir);
            hosts_here.then_some((pid, args))
        })
        .unwrap_or_else(|| panic!("no agent-host serves {}", dir.display()));
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let exe = std::fs::read_link(proc.join("exe")).unwrap();
    let cwd = std::fs::read_link(proc.join("cwd")).unwrap();
    let env: Vec<(OsString, OsString)> = split(std::fs::read(proc.join("environ")).unwrap())
        .into_iter()
        .filter_map(|entry| {
            let bytes = entry.as_bytes();
            let at = bytes.iter().position(|b| *b == b'=')?;
            Some((
                OsStr::from_bytes(&bytes[..at]).to_os_string(),
                OsStr::from_bytes(&bytes[at + 1..]).to_os_string(),
            ))
        })
        .collect();
    // SAFETY: `kill(2)` on the one pid found above.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    // Gone, or a zombie its parent, the daemon, has not reaped yet: either
    // way its port is free.
    assert!(
        crate::common::wait_until(LIMIT, || {
            std::fs::read_to_string(proc.join("stat")).map_or(true, |stat| stat.contains(") Z "))
        }),
        "the host {pid} did not stop"
    );
    std::fs::remove_file(&addr_file).unwrap();
    // The same address, so the deck's next dial reaches the new host.
    let args: Vec<OsString> = args[1..]
        .iter()
        .map(|a| {
            if a.to_str().is_some_and(|a| a.starts_with("tcp:")) {
                OsString::from(&addr)
            } else {
                a.clone()
            }
        })
        .collect();
    let child = std::process::Command::new(exe)
        .args(args)
        .env_clear()
        .envs(env)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let host = RestartedHost(child);
    assert!(
        crate::common::wait_until(LIMIT, || std::fs::read_to_string(&addr_file)
            .is_ok_and(|text| text.trim() == addr)),
        "the new host did not listen at {addr}"
    );
    host
}
