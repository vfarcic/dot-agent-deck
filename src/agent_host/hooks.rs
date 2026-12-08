//! PRD #2662 M2: the hook socket inside the host.
//!
//! The agent's hooks run `dot-agent-deck` with `DOT_AGENT_DECK_SOCKET`
//! pointing here, exactly as on the daemon's machine. Each connection is
//! one relayed hook connection, numbered `conn`: the host reads it until its
//! EOF (or its cap, or a deadline), appends one `EVENT{hook}` with what it
//! read to the outbound log, and — while a daemon is attached — keeps the
//! connection open up to [`crate::hook::SIGNAL_ACK_TIMEOUT`] for the
//! daemon's `HOOK_REPLY`, which it writes back. With no daemon attached it
//! closes at once: the event is delivered when the link returns, and the
//! fire-and-forget senders already take a bare EOF as done.
//!
//! The socket's directory is `0700` and the socket `0600`, both owned by the
//! agent's uid, and every peer must run as that uid.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::Host;
use crate::agent_link::frame::{Event, Sequenced};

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

/// Bind the hook socket and serve it.
pub fn listen(host: &Arc<Host>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let path = host.options.hook_socket.clone();
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("the hook socket has no directory"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    if let Some(uid) = host.options.agent_uid {
        super::agent::chown(dir, uid).map_err(std::io::Error::other)?;
    }
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = tokio::net::UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    if let Some(uid) = host.options.agent_uid {
        super::agent::chown(&path, uid).map_err(std::io::Error::other)?;
    }
    let allowed = host
        .options
        .agent_uid
        .unwrap_or_else(crate::platform::paths::current_uid);
    let host = Arc::clone(host);
    tokio::spawn(async move {
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(e) => {
                    tracing::warn!(error = %e, "agent host: hook accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    continue;
                }
            };
            let uid =
                crate::platform::peercred::peer_uid_raw(std::os::fd::AsRawFd::as_raw_fd(&stream));
            if uid.as_ref().ok() != Some(&allowed) {
                tracing::warn!(?uid, allowed, "agent host: refused a hook peer");
                continue;
            }
            tokio::spawn(serve_conn(Arc::clone(&host), stream));
        }
    });
    Ok(())
}

async fn serve_conn(host: Arc<Host>, mut stream: tokio::net::UnixStream) {
    let deadline = Instant::now() + crate::hook::SIGNAL_ACK_TIMEOUT;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let read = tokio::time::timeout_at(deadline.into(), stream.read(&mut buf)).await;
        match read {
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
            Ok(Ok(n)) => {
                bytes.extend_from_slice(&buf[..n]);
                if bytes.len() >= crate::bounded_read::MAX_HOOK_LINE_BYTES {
                    bytes.truncate(crate::bounded_read::MAX_HOOK_LINE_BYTES);
                    break;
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
    host.push(Sequenced::Event(Event::hook(conn, &bytes)));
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
