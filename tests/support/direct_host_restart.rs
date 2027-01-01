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

/// A host [`restart`] started, stopped when dropped: `SIGTERM`, then
/// `SIGKILL` if it has not exited within [`LIMIT`]. It is this process's own
/// child and not yet reaped, so its pid names it until the wait below.
pub struct RestartedHost(std::process::Child);

impl Drop for RestartedHost {
    fn drop(&mut self) {
        // SAFETY: `kill(2)` on this unreaped child's own pid.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        let deadline = std::time::Instant::now() + LIMIT;
        while std::time::Instant::now() < deadline {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return;
            }
            std::thread::park_timeout(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A process held by a pidfd: once opened, a signal sent through it reaches
/// that process or none, whatever later takes its pid.
struct Pinned(std::os::fd::OwnedFd);

impl Pinned {
    fn open(pid: i32) -> std::io::Result<Self> {
        use std::os::fd::FromRawFd;
        let flags: libc::c_uint = 0;
        // SAFETY: pidfd_open(2) reads its two scalar arguments and returns a
        // new fd or -1.
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, flags) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `raw` is a fresh fd that nothing else owns.
        Ok(Self(unsafe {
            std::os::fd::OwnedFd::from_raw_fd(raw as std::os::fd::RawFd)
        }))
    }

    fn signal(&self, signal: libc::c_int) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        let flags: libc::c_uint = 0;
        // SAFETY: pidfd_send_signal(2) with a null `siginfo` and no flags
        // reads only its scalar arguments; the fd is borrowed for the call.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.0.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                flags,
            )
        };
        if rc < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Whether the process exits within `within`: a pidfd polls readable
    /// once it has, reaped or not.
    fn exited_within(&self, within: Duration) -> bool {
        use std::os::fd::AsRawFd;
        let deadline = std::time::Instant::now() + within;
        loop {
            let mut entry = libc::pollfd {
                fd: self.0.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let timeout = left.as_millis().min(libc::c_int::MAX as u128) as libc::c_int;
            // SAFETY: one valid `pollfd`, alive for the duration of the call.
            let rc = unsafe { libc::poll(&mut entry, 1, timeout) };
            if rc >= 0 {
                return rc > 0;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                return false;
            }
        }
    }
}

fn split(bytes: Vec<u8>) -> Vec<OsString> {
    bytes
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| OsStr::from_bytes(part).to_os_string())
        .collect()
}

/// Whether `args` is the direct host serving `dir`: `agent-host` with
/// `--state` this directory, the test's own sandbox path.
fn hosts(args: &[OsString], dir: &Path) -> bool {
    args.iter().any(|a| a == "agent-host")
        && args
            .windows(2)
            .any(|w| w[0] == "--state" && Path::new(&w[1]) == dir)
}

/// Restart the direct host serving `dir`: stop it with `SIGTERM`, which ends
/// its agent with it, and start the same program again with the same
/// environment, on the same address and the same directory. The new host has
/// a new boot, so the deck, reconnecting, is told the host restarted and its
/// agent with it.
///
/// The candidate is found by its command line, then held by a pidfd. While
/// the pidfd holds it, its command line, executable, directory and
/// environment are read again; the restart goes on only if it is still
/// running after those reads and its command line still names this host.
/// Every signal goes through that pidfd, so a pid reused after the host exits
/// is never signalled.
pub fn restart(dir: &Path) -> RestartedHost {
    let addr_file = dir.join(dot_agent_deck::agent_host::LISTEN_ADDR_FILE);
    let addr = std::fs::read_to_string(&addr_file).unwrap();
    let addr = addr.trim().to_string();
    let read_args = |pid: i32| {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .ok()
            .map(split)
    };
    let candidate = std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .find(|pid| read_args(*pid).is_some_and(|args| hosts(&args, dir)))
        .unwrap_or_else(|| panic!("no agent-host serves {}", dir.display()));
    let old = Pinned::open(candidate).unwrap_or_else(|e| panic!("pidfd_open({candidate}): {e}"));
    // Read again, now that the pidfd holds the process: a pid is reused only
    // after its process exits, and an exit is permanent on the pidfd, so
    // still running after the reads means they were of the process it holds.
    let proc = PathBuf::from(format!("/proc/{candidate}"));
    let args = read_args(candidate).unwrap_or_default();
    let exe = std::fs::read_link(proc.join("exe"));
    let cwd = std::fs::read_link(proc.join("cwd"));
    let environ = std::fs::read(proc.join("environ"));
    assert!(
        !old.exited_within(Duration::ZERO),
        "the host {candidate} exited before it was restarted"
    );
    assert!(
        hosts(&args, dir),
        "pid {candidate} is no longer the host of {}: {args:?}",
        dir.display()
    );
    let (exe, cwd) = (exe.unwrap(), cwd.unwrap());
    let env: Vec<(OsString, OsString)> = split(environ.unwrap())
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
    old.signal(libc::SIGTERM)
        .unwrap_or_else(|e| panic!("SIGTERM the host {candidate}: {e}"));
    if !old.exited_within(LIMIT) {
        old.signal(libc::SIGKILL)
            .unwrap_or_else(|e| panic!("SIGKILL the host {candidate}: {e}"));
        assert!(
            old.exited_within(LIMIT),
            "the host {candidate} did not stop"
        );
    }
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
