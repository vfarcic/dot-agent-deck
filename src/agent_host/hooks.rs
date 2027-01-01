//! PRD #2662 M2: the hook socket inside the host, and (M3) the agent attach
//! socket beside it.
//!
//! The agent's hooks run `dot-agent-deck` with `DOT_AGENT_DECK_SOCKET`
//! pointing here, exactly as on the daemon's machine. While a daemon is
//! attached and the agent runs, each connection is carried to it whole, both
//! ways, as a logical connection ([`super::conns`]), and the daemon's own
//! hook socket answers it. Otherwise
//! each connection is one relayed hook connection, numbered `conn`: the host reads it until its EOF (or its cap, or a deadline), appends
//! one `EVENT{hook}` with what it read to the outbound log, and — while a
//! daemon is attached — keeps the connection open up to
//! [`crate::hook::SIGNAL_ACK_TIMEOUT`] for the daemon's `HOOK_REPLY`, which
//! it writes back. With no daemon attached it closes at once: the event is
//! delivered when the link returns (the daemon relays only its status events
//! then), and the fire-and-forget senders already take a bare EOF as done.
//! A hook process waits for that close before it exits
//! ([`crate::hook::send_to_socket`]), so it is still there when [`admit`]
//! reads its ancestry on the task that serves it (`substrate/host/014`).
//!
//! Each socket's directory is `0700` and the socket `0600`, both owned by
//! the agent's uid, and every peer must run as that uid and, once a
//! generation has started, descend from that generation's leader. A relayed hook
//! connection longer than [`MAX_HOOK_BYTES`] is refused whole, and at most
//! [`super::conns::CONNECTIONS`] connections are served at once, across this
//! socket and the attach socket together.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::Host;
use crate::agent_link::frame::{ConnKind, Event, MAX_HOOK_BYTES, Sequenced};

/// A relayed connection's reply chunks: `(fin, bytes)`.
type ReplyTx = mpsc::UnboundedSender<(bool, Vec<u8>)>;

/// The relayed connections waiting for the daemon's reply.
#[derive(Default)]
pub struct Pending {
    waiting: Mutex<HashMap<u32, ReplyTx>>,
}

impl Pending {
    fn wait(&self, conn: u32) -> mpsc::UnboundedReceiver<(bool, Vec<u8>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.lock().insert(conn, tx);
        rx
    }

    fn forget(&self, conn: u32) {
        self.lock().remove(&conn);
    }

    /// The daemon's reply bytes for `conn`; `fin` once it closed.
    pub fn reply(&self, conn: u32, fin: bool, bytes: Vec<u8>) {
        let mut waiting = self.lock();
        if let Some(tx) = waiting.get(&conn) {
            let _ = tx.send((fin, bytes));
        }
        if fin {
            waiting.remove(&conn);
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, ReplyTx>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Bind the hook socket at `options.hook_socket`, before the host's runtime
/// starts.
///
/// The directory is `0700` and the socket `0600`, both the agent's. When the
/// host runs as root with an agent uid, the socket is bound and listened on
/// while the process's effective uid and gid are the agent's (and set back
/// to root right after): the kernel records the listener's credentials when
/// it listens, so the agent's hook client, which accepts only a listener of
/// its own uid ([`crate::platform::ipc`]), sees its own uid and needs no
/// exception for root. Called while the process has one thread, so nothing
/// else runs as the agent meanwhile.
pub fn bind(options: &super::HostOptions) -> std::io::Result<std::os::unix::net::UnixListener> {
    bind_socket(options, &options.hook_socket)
}

/// Bind the agent attach socket ([`super::HostOptions::attach_socket`]) as
/// [`bind`] binds the hook socket.
pub fn bind_attach(
    options: &super::HostOptions,
) -> std::io::Result<std::os::unix::net::UnixListener> {
    bind_socket(options, &options.attach_socket())
}

fn bind_socket(
    options: &super::HostOptions,
    path: &std::path::Path,
) -> std::io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the socket has no directory"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if let Some(uid) = options.agent_uid {
        super::agent::chown(dir, uid).map_err(std::io::Error::other)?;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let bind_here = || {
        let listener = std::os::unix::net::UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    };
    match options.agent_uid {
        // SAFETY: `geteuid(2)` has no preconditions.
        Some(uid) if unsafe { libc::geteuid() } == 0 => as_uid(uid, bind_here),
        Some(uid) => {
            let listener = bind_here()?;
            super::agent::chown(path, uid).map_err(std::io::Error::other)?;
            Ok(listener)
        }
        None => bind_here(),
    }
}

/// Run `f` with the effective uid and gid `uid`, then set them back. An
/// error setting them back is returned whatever `f` did: the host must not
/// go on as the agent.
fn as_uid<T>(uid: u32, f: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    // SAFETY: `getegid(2)`/`geteuid(2)` have no preconditions.
    let (euid, egid) = unsafe { (libc::geteuid(), libc::getegid()) };
    // SAFETY: `setegid(2)`/`seteuid(2)` change only this process's
    // credentials; the gid first, while the uid still allows it.
    if unsafe { libc::setegid(uid) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: as above.
    if unsafe { libc::seteuid(uid) } != 0 {
        let e = std::io::Error::last_os_error();
        // SAFETY: as above.
        unsafe { libc::setegid(egid) };
        return Err(e);
    }
    let out = f();
    // SAFETY: as above; the uid back first, so the gid can be set back.
    let restored = unsafe { libc::seteuid(euid) } == 0 && unsafe { libc::setegid(egid) } == 0;
    if !restored {
        return Err(std::io::Error::other(format!(
            "cannot set the effective uid back after binding the hook socket: {}",
            std::io::Error::last_os_error()
        )));
    }
    out
}

/// Serve the hook socket `listener` ([`bind`]).
pub fn listen(host: &Arc<Host>, listener: std::os::unix::net::UnixListener) -> std::io::Result<()> {
    accept_loop(
        host,
        listener,
        "hook",
        |host, stream, admitted| async move {
            // PRD #2662 M9a: a request made while no daemon is attached (a
            // deck restarting) waits a little for the next one, to be
            // carried to it whole; a status report is kept for it at once.
            if !host.attached() && asks_for_an_answer(&stream).await {
                wait_for_a_daemon(&host, REQUEST_GAP_WAIT).await;
            }
            if let Err(super::conns::NotCarried(stream)) =
                super::conns::serve(&host, stream, ConnKind::Hook, admitted).await
            {
                serve_conn(host, stream, admitted.map(|id| id.generation)).await;
            }
        },
    )
}

/// PRD #2662 M9a: how long a request on the hook socket waits for a daemon
/// to attach while none is (a deck restarting) before it is handled as if
/// the deck were gone. Below the commands' own wait for an answer
/// ([`crate::inbox_oneshot::RECEIPTS_ANSWER_WAIT`]).
pub const REQUEST_GAP_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How long the host looks at a new hook connection's first line.
const FIRST_LINE_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// PRD #2662 M9a: whether the first line on `stream`, looked at without
/// taking it, is a request that waits for the deck's answer: a JSON object
/// with a `message_type` other than `question`, which the daemon serves
/// itself rather than as a status event (the line the remote relay refuses,
/// [`crate::agent_link::remote_pty::relayable_as`]). Anything else, or no
/// whole line within [`FIRST_LINE_WAIT`], is not.
async fn asks_for_an_answer(stream: &tokio::net::UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;
    let deadline = Instant::now() + FIRST_LINE_WAIT;
    let mut buf = vec![0u8; 8192];
    loop {
        if tokio::time::timeout_at(deadline.into(), stream.readable())
            .await
            .is_err()
        {
            return false;
        }
        // SAFETY: `recv(2)` with `MSG_PEEK` into a buffer of its length, on
        // the connection's own descriptor: nothing is taken from it.
        let n = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                buf.as_mut_ptr().cast(),
                buf.len(),
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if n <= 0 {
            if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                continue;
            }
            return false;
        }
        let seen = &buf[..n as usize];
        let Some(end) = seen.iter().position(|b| *b == b'\n') else {
            if seen.len() == buf.len() || Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            continue;
        };
        return serde_json::from_slice::<serde_json::Value>(&seen[..end])
            .ok()
            .as_ref()
            .and_then(|line| line.get("message_type"))
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kind != "question");
    }
}

/// Wait until a daemon is attached, or `limit` passed.
async fn wait_for_a_daemon(host: &Host, limit: std::time::Duration) {
    let deadline = Instant::now() + limit;
    while !host.attached() && Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// How long a connection waits to be checked while a generation's start is
/// spawning its process (review SF1): until the process exists there is no
/// leader to check the peer against.
const ADMIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Which generation the peer of `fd` belongs to, read once from the slot
/// and checked against that same read (audit M1, review SF1): `Some(None)`
/// before any generation has started (nothing to check it against),
/// `Some(Some(id))` when the peer is `id`'s leader, descends from it or was
/// left behind by a process that did ([`left_by`]), and
/// `None` — refused — otherwise, including once a generation has started
/// and none has a process to check against within [`ADMIT_WAIT`].
async fn admit(host: &Host, fd: std::os::fd::RawFd) -> Option<Option<super::agent::RunningId>> {
    let deadline = Instant::now() + ADMIT_WAIT;
    loop {
        let admission = host.agent.admission();
        match admission.running {
            _ if !admission.started_any => return Some(None),
            Some(id) => {
                let member = descends_from(fd, id.leader) || left_by(host, fd, id.generation);
                return member.then_some(Some(id));
            }
            None if Instant::now() >= deadline => return None,
            None => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
}

/// Accept on `listener`, admitting only the agent's uid, and run `serve` on
/// each connection, each holding one of the host's
/// [`super::conns::CONNECTIONS`] slots, which the hook and attach sockets
/// share. `serve` gets the generation the connection was admitted for
/// ([`admit`]); it stamps the connection with that one, never a later
/// read.
pub(crate) fn accept_loop<F, Fut>(
    host: &Arc<Host>,
    listener: std::os::unix::net::UnixListener,
    what: &'static str,
    serve: F,
) -> std::io::Result<()>
where
    F: Fn(Arc<Host>, tokio::net::UnixStream, Option<super::agent::RunningId>) -> Fut
        + Send
        + Sync
        + 'static,
    F: Clone,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    let allowed = host
        .options
        .agent_uid
        .unwrap_or_else(crate::platform::paths::current_uid);
    let host = Arc::clone(host);
    let slots = Arc::clone(&host.conn_slots);
    tokio::spawn(async move {
        loop {
            // A slot before the next accept: past the cap, connections wait
            // in the socket's backlog instead of in the host's memory.
            let Ok(slot) = Arc::clone(&slots).acquire_owned().await else {
                return;
            };
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(e) => {
                    tracing::warn!(error = %e, what, "agent host: accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            };
            let uid =
                crate::platform::peercred::peer_uid_raw(std::os::fd::AsRawFd::as_raw_fd(&stream));
            if uid.as_ref().ok() != Some(&allowed) {
                tracing::warn!(?uid, allowed, what, "agent host: refused a peer");
                continue;
            }
            // Audit M1: the uid is shared with every generation the actor
            // has run, so a process an earlier one left behind would be
            // taken for the one running now. Once a generation has started,
            // only a process descended from the leader of the generation in
            // the slot is served, and it is served as that generation.
            let host = Arc::clone(&host);
            let serve = serve.clone();
            tokio::spawn(async move {
                let fd = std::os::fd::AsRawFd::as_raw_fd(&stream);
                match admit(&host, fd).await {
                    Some(admitted) => serve(host, stream, admitted).await,
                    None => tracing::warn!(
                        what,
                        "agent host: refused a peer that is not in the running generation"
                    ),
                }
                drop(slot);
            });
        }
    });
    Ok(())
}

/// The longest ancestry [`descends_from`] walks.
const MAX_ANCESTRY: usize = 64;

/// Whether the process at the other end of `fd` is `leader` or descends from
/// it. A process whose parent exited was re-parented away from it, so one
/// left behind by an ended generation does not descend from a later
/// generation's leader.
pub(crate) fn descends_from(fd: std::os::fd::RawFd, leader: u32) -> bool {
    let Ok(mut pid) = crate::platform::peercred::peer_pid_raw(fd) else {
        return false;
    };
    for _ in 0..MAX_ANCESTRY {
        if pid == leader {
            return true;
        }
        match crate::platform::proc::parent_pid_of(pid) {
            Some(ppid) if ppid > 1 && ppid != pid => pid = ppid,
            _ => return false,
        }
    }
    false
}

/// Whether the process at the other end of `fd` was started by `generation`,
/// though its own parent has exited: the one a prompt hook leaves to confirm
/// that its message was taken ([`crate::inbox_witness`]), in a session of its
/// own as a hook is. It has the generation's hook capability in its
/// environment, which an earlier generation's processes do not.
fn left_by(host: &Host, fd: std::os::fd::RawFd, generation: u32) -> bool {
    let (Ok(pid), Some(capability)) = (
        crate::platform::peercred::peer_pid_raw(fd),
        host.agent.capability(generation),
    ) else {
        return false;
    };
    let own = format!(
        "{}={capability}",
        crate::hook_provenance::DOT_AGENT_DECK_PANE_CAPABILITY
    );
    super::procs::as_agent(host.options.agent_uid, move || {
        std::fs::read(format!("/proc/{pid}/environ"))
            .is_ok_and(|env| env.split(|b| *b == 0).any(|var| var == own.as_bytes()))
    })
    .unwrap_or(false)
}

/// Relay a hook connection no daemon carries as a whole connection: its
/// bytes as one `EVENT {hook}`, tagged with `generation`, the one it was
/// admitted for (review SF1), so the daemon can drop it once that
/// generation is not the one it runs.
async fn serve_conn(host: Arc<Host>, mut stream: tokio::net::UnixStream, generation: Option<u32>) {
    let deadline = Instant::now() + crate::hook::SIGNAL_ACK_TIMEOUT;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let read = tokio::time::timeout_at(deadline.into(), stream.read(&mut buf)).await;
        match read {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(n)) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() > MAX_HOOK_BYTES {
                    // Refused whole: a cut-off message is not a message, and
                    // one too big for a frame would never reach the daemon.
                    tracing::warn!(
                        limit = MAX_HOOK_BYTES,
                        "agent host: refused a hook connection longer than the link carries"
                    );
                    let _ = stream.shutdown().await;
                    return;
                }
            }
        }
    }
    if bytes.is_empty() {
        return;
    }
    let conn = host.next_conn();
    let attached = host.attached();
    let mut replies = attached.then(|| host.hooks.wait(conn));
    host.push(Sequenced::Event(Event::hook_of(conn, &bytes, generation)));
    let Some(replies) = replies.as_mut() else {
        return;
    };
    while let Ok(Some((fin, reply))) =
        tokio::time::timeout_at(deadline.into(), replies.recv()).await
    {
        if (!reply.is_empty() && stream.write_all(&reply).await.is_err()) || fin {
            break;
        }
    }
    host.hooks.forget(conn);
    let _ = stream.shutdown().await;
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsRawFd as _;
    use std::time::Duration;

    use spec::spec;

    use crate::agent_host::test_support::{bounded, read_to_eof};

    /// Set in the child half of [`host_014_a_hook_sender_is_still_there_when_the_host_checks_it`]:
    /// the hook socket it sends to.
    const SENDER_SOCKET: &str = "DOT_AGENT_DECK_TEST_HOST_014_SOCKET";
    const SENDER_TEST: &str =
        "agent_host::hooks::tests::host_014_a_hook_sender_is_still_there_when_the_host_checks_it";
    const SENDER_LINE: &str = r#"{"probe":"HOOK-2662-014"}"#;

    /// How long the host side waits for the sender to exit before it checks
    /// the peer. A sender that does not wait for the host is gone, and
    /// reaped, within it; one that does is still there when it runs out.
    const EXIT_WAIT: Duration = Duration::from_secs(1);

    /// Scenario: A hook process inside an agent host sends one line to the host's hook socket the way `dot-agent-deck hook` does, and the host checks who sent it only once the process has had every chance to exit and be reaped by its parent (the test). The process is still there when the host checks it, so it is admitted as a member of the running generation and its ancestry is read; it exits once the host closes the connection.
    #[spec("substrate/host/014")]
    #[test]
    fn host_014_a_hook_sender_is_still_there_when_the_host_checks_it() {
        if let Some(socket) = std::env::var_os(SENDER_SOCKET) {
            // The child half: the hook process, sending as the hook does.
            let _ = crate::hook::send_to_socket_at(std::path::Path::new(&socket), SENDER_LINE);
            return;
        }
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let socket = dir.path().join("h.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).expect("binds");
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", SENDER_TEST, "--nocapture", "--test-threads=1"])
            .env(SENDER_SOCKET, &socket)
            // What the host sets for every process of its agent.
            .env(crate::agent_link::IN_AGENT_HOST_ENV, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("starts the hook process");
        let sender = child.id();
        let (mut stream, _) = listener.accept().expect("the hook process connects");
        // Given back still open: the sender has to be there for the check.
        let (stream, line) = bounded("the hook process finishing its line", move || {
            let mut line = String::new();
            read_to_eof(&mut stream, &mut line).expect("the hook process finishes writing");
            (stream, line)
        });
        assert!(line.contains("HOOK-2662-014"), "read {line:?}");

        // The hook's own parent reaps it as soon as it exits: here that is
        // this test, on another thread, while the host has not checked the
        // peer yet (the host checks on a task of its own, after `accept`).
        let (exited_tx, exited_rx) = std::sync::mpsc::channel();
        let reaper = std::thread::spawn(move || {
            let status = child.wait();
            let _ = exited_tx.send(());
            status
        });
        let exited_before_the_check = exited_rx.recv_timeout(EXIT_WAIT).is_ok();
        let fd = stream.as_raw_fd();
        let admitted = super::descends_from(fd, std::process::id());
        let evidence = super::super::mail::peer_evidence(fd, Some(std::process::id()), None);
        drop(stream);
        let status = reaper.join().expect("the reaper thread");
        assert!(
            status.is_ok_and(|status| status.success()),
            "the hook process failed"
        );
        assert!(
            admitted,
            "the hook process {sender} was refused as not a member of the running generation \
             (it had exited and been reaped before the check: {exited_before_the_check})"
        );
        assert!(
            !exited_before_the_check,
            "the hook process {sender} exited before the host had checked who it is"
        );
        let Some(crate::agent_link::frame::Mail::Peer { chain, .. }) = evidence else {
            panic!("no peer evidence was read for the hook process {sender}: {evidence:?}");
        };
        assert!(
            chain
                .iter()
                .any(|proc| proc.pid == sender && proc.ppid == std::process::id()),
            "the peer evidence does not name the hook process {sender}: {chain:?}"
        );
    }
}
