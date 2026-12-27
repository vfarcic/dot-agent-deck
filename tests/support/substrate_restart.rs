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

/// Ends the deck's agent hosts when the test ends, passed or not. A deck that
/// is stopped leaves its hosts to the next one, and a host asleep is stopped
/// with `SIGSTOP`, so it would outlive the test for good.
#[allow(dead_code)]
pub struct EndsHosts(Vec<i32>);

#[allow(dead_code)]
impl EndsHosts {
    pub fn of(deck: &common::TuiDeck) -> Self {
        Self(agent_host_pids(deck))
    }
}

impl Drop for EndsHosts {
    fn drop(&mut self) {
        for pid in &self.0 {
            // SAFETY: signals to a process this test's deck started. A host
            // ends its agent, stopped or not, when it is told to end.
            unsafe {
                libc::kill(*pid, libc::SIGCONT);
                libc::kill(*pid, libc::SIGTERM);
            }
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

/// A client viewing agent `id` at its own size, as the desktop attaches a
/// terminal: a sized, shown viewer that takes part in the size policy. What it
/// is sent is rendered on a terminal screen of its size, as the desktop's
/// terminal renders it. Holds the connection, and with it the viewer, until
/// dropped.
#[allow(dead_code)]
pub struct Viewer {
    stream: std::os::unix::net::UnixStream,
    socket: std::path::PathBuf,
    id: String,
    token: Option<String>,
    screen: vt100::Parser,
}

#[allow(dead_code)]
impl Viewer {
    /// Attach to agent `id` at `socket` as client `client`, `rows` × `cols`.
    pub fn attach(
        socket: &std::path::Path,
        id: &str,
        client: &str,
        (rows, cols): (u16, u16),
    ) -> Self {
        use dot_agent_deck::daemon_protocol::AttachRequest;
        let mut stream = std::os::unix::net::UnixStream::connect(socket).expect("connect");
        write_frame(
            &mut stream,
            &AttachRequest::AttachStream {
                id: id.to_string(),
                rows: Some(rows),
                cols: Some(cols),
                geometry_updates: true,
                client_id: Some(client.to_string()),
                shown: Some(true),
            },
        );
        let response = loop {
            match next_frame(&mut stream, std::time::Duration::from_secs(10)) {
                Ok(Some((kind, payload))) if kind == dot_agent_deck::daemon_protocol::KIND_RESP => {
                    break serde_json::from_slice::<serde_json::Value>(&payload).unwrap();
                }
                Ok(Some(_)) => {}
                Ok(None) => panic!("no attach response"),
                Err(e) => panic!("the attach ended: {e}"),
            }
        };
        assert_eq!(response["ok"], true, "attach: {response}");
        Self {
            stream,
            socket: socket.to_path_buf(),
            id: id.to_string(),
            token: response["viewer"].as_str().map(str::to_string),
            screen: dot_agent_deck::vt_grid::parser(rows, cols, 0),
        }
    }

    /// Whether this viewer's screen, what it was sent rendered at its size,
    /// shows every one of `needles` within `timeout`.
    pub fn shows(&mut self, needles: &[&str], timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let text = self.text();
            if needles.iter().all(|needle| text.contains(needle)) {
                return true;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            match next_frame(&mut self.stream, left) {
                Ok(Some((kind, payload)))
                    if kind == dot_agent_deck::daemon_protocol::KIND_STREAM_OUT =>
                {
                    self.screen.process(&payload);
                }
                Ok(_) => {}
                Err(_) => return false,
            }
        }
    }

    /// What this viewer's screen shows now.
    pub fn text(&self) -> String {
        self.screen.screen().contents()
    }

    /// Resize this viewer to `rows` × `cols`, as a client whose terminal
    /// changed size asks.
    pub fn resize(&mut self, (rows, cols): (u16, u16)) -> serde_json::Value {
        dot_agent_deck::vt_grid::set_size(self.screen.screen_mut(), rows, cols);
        use dot_agent_deck::daemon_protocol::AttachRequest;
        let mut stream = std::os::unix::net::UnixStream::connect(&self.socket).expect("connect");
        let request = serde_json::json!({
            "op": "resize", "id": self.id, "rows": rows, "cols": cols,
            "viewer": self.token,
        });
        let request: AttachRequest = serde_json::from_value(request).expect("a resize request");
        write_frame(&mut stream, &request);
        let (_, payload) = next_frame(&mut stream, std::time::Duration::from_secs(10))
            .expect("a resize response")
            .expect("a resize response in time");
        serde_json::from_slice(&payload).unwrap()
    }
}

fn write_frame(
    stream: &mut std::os::unix::net::UnixStream,
    request: &dot_agent_deck::daemon_protocol::AttachRequest,
) {
    use std::io::Write;
    let payload = serde_json::to_vec(request).unwrap();
    let mut header = [0u8; 5];
    header[0] = dot_agent_deck::daemon_protocol::KIND_REQ;
    header[1..].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    stream.write_all(&header).unwrap();
    stream.write_all(&payload).unwrap();
}

/// One frame, `Ok(None)` when none began within `wait`, or `Err` once the
/// stream ended. A frame that began is read whole, so the stream never loses
/// its place.
fn next_frame(
    stream: &mut std::os::unix::net::UnixStream,
    wait: std::time::Duration,
) -> Result<Option<(u8, Vec<u8>)>, std::io::Error> {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    let mut ready = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd, for a descriptor `stream` holds open.
    let polled = unsafe { libc::poll(&mut ready, 1, wait.as_millis() as libc::c_int) };
    if polled == 0 {
        return Ok(None);
    }
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut header = [0u8; 5];
    stream.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok(Some((header[0], payload)))
}
