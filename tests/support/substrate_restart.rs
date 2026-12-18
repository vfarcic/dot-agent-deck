//! A deck whose agents run on the direct stand-in for Substrate, replaced
//! and put in the states its restart tests stage: the helpers
//! `tests/e2e_substrate_adoption_clients.rs` and the docs screenshots share.

use crate::common;

/// The pid of the process listening at `socket`.
pub fn listener_pid(socket: &std::path::Path) -> u32 {
    use std::os::fd::AsRawFd;
    let stream = std::os::unix::net::UnixStream::connect(socket).unwrap();
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    cred.pid as u32
}

/// Replace the daemon the TUI of `deck` started, as a cluster deck's pod is
/// replaced: stop it with SIGTERM, which leaves its agents running, and
/// start the same program with the same environment on the same socket.
/// Answers the new daemon's pid, which the fixture's teardown stops as it
/// stops the first.
pub fn replace_tui_daemon(deck: &common::TuiDeck) -> u32 {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt;
    let socket = deck.attach_socket_path();
    let pid = listener_pid(socket);
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    let exe = std::fs::read_link(proc.join("exe")).unwrap();
    let cwd = std::fs::read_link(proc.join("cwd")).unwrap();
    let split = |bytes: Vec<u8>| -> Vec<std::ffi::OsString> {
        bytes
            .split(|b| *b == 0)
            .filter(|part| !part.is_empty())
            .map(|part| std::ffi::OsStr::from_bytes(part).to_os_string())
            .collect()
    };
    let args = split(std::fs::read(proc.join("cmdline")).unwrap());
    let env: Vec<(std::ffi::OsString, std::ffi::OsString)> =
        split(std::fs::read(proc.join("environ")).unwrap())
            .into_iter()
            .filter_map(|entry| {
                let bytes = entry.as_bytes();
                let at = bytes.iter().position(|b| *b == b'=')?;
                Some((
                    std::ffi::OsStr::from_bytes(&bytes[..at]).to_os_string(),
                    std::ffi::OsStr::from_bytes(&bytes[at + 1..]).to_os_string(),
                ))
            })
            .collect();
    assert_eq!(
        common::stop_fixture_daemon(deck.workdir(), socket),
        common::FixtureDaemonStop::Stopped { pid },
        "the TUI's own daemon is stopped by its pid"
    );
    let child = std::process::Command::new(exe)
        .args(&args[1..])
        .env_clear()
        .envs(env)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    let new = child.id();
    std::thread::spawn(move || {
        let mut child = child;
        let _ = child.wait();
    });
    assert!(
        super::repository::wait(|| std::os::unix::net::UnixStream::connect(socket).is_ok()),
        "the new daemon must accept a client"
    );
    new
}
/// The deck's agent hosts: its `agent-host` processes, whose state is under
/// the deck's own work directory.
pub fn agent_host_pids(deck: &common::TuiDeck) -> Vec<i32> {
    let root = deck.workdir().to_string_lossy().into_owned();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<i32>().ok())
        .filter(|pid| {
            let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
                return false;
            };
            let args: Vec<String> = cmdline
                .split(|b| *b == 0)
                .map(|a| String::from_utf8_lossy(a).into_owned())
                .collect();
            args.iter().any(|a| a == "agent-host") && args.iter().any(|a| a.starts_with(&root))
        })
        .collect()
}

/// Hosts stopped with `SIGSTOP`, let go with `SIGCONT` when dropped,
/// however the test ends.
pub struct Frozen(Vec<i32>);

impl Frozen {
    pub fn new(pids: Vec<i32>) -> Self {
        for pid in &pids {
            // SAFETY: a signal to a process this test's deck started.
            assert_eq!(unsafe { libc::kill(*pid, libc::SIGSTOP) }, 0);
        }
        Self(pids)
    }
}

impl Drop for Frozen {
    fn drop(&mut self) {
        for pid in &self.0 {
            // SAFETY: as in `Frozen::new`.
            unsafe { libc::kill(*pid, libc::SIGCONT) };
        }
    }
}

/// Puts the deck's state directory back to writable when the test ends,
/// passed or not, so the fixture's teardown can remove it.
pub struct Writable(pub std::path::PathBuf);

impl Drop for Writable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o700));
    }
}

/// The direct hosts' own directories under the deck's state directory: where
/// each keeps its claim, and reads its test switches.
pub fn host_dirs(state_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(state_dir.join("sd"))
        .map(|dir| {
            dir.filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.join("claim").is_file())
                .collect()
        })
        .unwrap_or_default()
}
