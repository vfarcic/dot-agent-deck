//! PRD #2662 M3: the agent's own connections to the deck, carried over the
//! link as logical connections.
//!
//! The agent's `dot-agent-deck` commands connect to the host's hook socket
//! (`DOT_AGENT_DECK_SOCKET`) and to its agent attach socket
//! (`DOT_AGENT_DECK_ATTACH_SOCKET`), exactly as a local agent's connect to
//! the daemon's. While a daemon on link version
//! [`COMMANDS_LINK_VERSION`] or later is attached and a generation runs, each
//! such connection becomes one logical connection: [`Sequenced::ConnOpen`],
//! then its bytes both ways ([`Sequenced::ConnData`]), each side's
//! half-close ([`Sequenced::ConnEof`]) and its end ([`Sequenced::ConnClose`]).
//! They travel in the sequenced logs, so a cut link loses and repeats none of
//! them: a reply the daemon sent while the link was down reaches the agent
//! once it is back, and the command is not sent twice.
//!
//! The host is a broker only: it reads no message and decides nothing. What
//! a connection may ask is the daemon's to decide, as for a local agent.
//!
//! Bounds:
//! - at most [`CONNECTIONS`] connections at once, across both sockets; the
//!   next waits in the socket's backlog;
//! - the bytes of logical connections waiting in the host's log, their
//!   peer evidence included, are capped at [`HOST_CONN_BYTES`]: past it the
//!   host stops reading the agent's connections until the daemon catches
//!   up, and never sheds them; a new connection is opened only with room
//!   under it for its open, its peer evidence and its end (re-audit N1), and
//!   one that finds none within [`OPEN_WAIT`] is not carried;
//! - the daemon's bytes for one connection wait in a queue of
//!   [`REPLY_QUEUE`] chunks: a connection whose agent does not read them is
//!   closed rather than allowed to hold the link back;
//! - a connection lasts at most [`CONN_LIFETIME`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use super::Host;
use crate::agent_link::frame::{CONN_CHUNK, ConnKind, Sequenced};
use crate::agent_link::log::HOST_CONN_BYTES;

/// How many of the agent's connections the host serves at once.
pub const CONNECTIONS: usize = 32;

/// How many chunks of the daemon's bytes wait for one connection's agent.
pub const REPLY_QUEUE: usize = 64;

/// The longest one connection lasts.
pub const CONN_LIFETIME: Duration = Duration::from_secs(300);

/// How long a connection waits for room in the log to be opened in
/// ([`serve`]) before it is not carried.
#[cfg(not(test))]
pub const OPEN_WAIT: Duration = Duration::from_secs(30);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
pub const OPEN_WAIT: Duration = Duration::from_millis(200);

/// What a connection's end takes in the log, reserved when it opens: its
/// half-close and its close ([`Sequenced::weight`]).
const END_WEIGHT: usize = 2 * 64;

/// What the daemon sends one connection.
#[derive(Debug)]
enum ToAgent {
    Data(Vec<u8>),
    Eof,
    Close,
}

/// The logical connections open now, by number.
#[derive(Default)]
pub struct Conns {
    open: Mutex<HashMap<u32, mpsc::Sender<ToAgent>>>,
}

impl Conns {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, mpsc::Sender<ToAgent>>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(&self, conn: u32) -> mpsc::Receiver<ToAgent> {
        let (tx, rx) = mpsc::channel(REPLY_QUEUE);
        self.lock().insert(conn, tx);
        rx
    }

    fn forget(&self, conn: u32) {
        self.lock().remove(&conn);
    }

    /// Hand the daemon's frame for a connection to it. Never waits: a
    /// connection whose queue is full is closed, and its number returned,
    /// so the caller tells the daemon.
    pub(crate) fn deliver(&self, body: Sequenced) -> Option<u32> {
        let (conn, item) = match body {
            Sequenced::ConnData { conn, bytes } => (conn, ToAgent::Data(bytes)),
            Sequenced::ConnEof { conn } => (conn, ToAgent::Eof),
            Sequenced::ConnClose { conn } => (conn, ToAgent::Close),
            _ => return None,
        };
        let closing = matches!(item, ToAgent::Close);
        let mut open = self.lock();
        let tx = open.get(&conn)?;
        match tx.try_send(item) {
            Ok(()) => {
                if closing {
                    open.remove(&conn);
                }
                None
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    conn,
                    "agent host: an agent did not read the deck's answer; closed its connection"
                );
                open.remove(&conn);
                (!closing).then_some(conn)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                open.remove(&conn);
                None
            }
        }
    }
}

/// Serve the agent attach socket `listener` ([`super::hooks::bind_attach`]):
/// each connection is a logical [`ConnKind::Attach`] connection, refused
/// (closed with nothing written) when there is no daemon on link version
/// [`COMMANDS_LINK_VERSION`] or later to carry it to, or no running agent.
pub fn listen_attach(
    host: &Arc<Host>,
    listener: std::os::unix::net::UnixListener,
) -> std::io::Result<()> {
    super::hooks::accept_loop(
        host,
        listener,
        "attach",
        |host, stream, admitted| async move {
            if serve(&host, stream, ConnKind::Attach, admitted)
                .await
                .is_err()
            {
                tracing::debug!("agent host: refused an attach connection: no daemon carries it");
            }
        },
    )
}

/// Why [`serve`] did not carry a connection; the connection is returned to
/// the caller, which decides what to do with it instead.
pub(crate) struct NotCarried(pub tokio::net::UnixStream);

/// Carry `stream` to the daemon as a logical connection of `kind`, when a
/// daemon that takes them is attached and `admitted`, the generation the
/// connection was admitted for, still runs; otherwise hand it back. The
/// connection is stamped with that generation and its peer read against
/// that generation's leader, never against a later read of the slot
/// (review SF1).
pub(crate) async fn serve(
    host: &Arc<Host>,
    stream: tokio::net::UnixStream,
    kind: ConnKind,
    admitted: Option<super::agent::RunningId>,
) -> Result<(), NotCarried> {
    let Some(id) = admitted.filter(|id| id.live) else {
        return Err(NotCarried(stream));
    };
    if !host.carries_conns() {
        return Err(NotCarried(stream));
    }
    let generation = id.generation;
    // PRD #2662 M3: who opened a hook connection, read now, for the daemon
    // to admit the agent's receivers with.
    let peer = (kind == ConnKind::Hook && host.carries_mail())
        .then(|| {
            super::mail::peer_evidence(std::os::fd::AsRawFd::as_raw_fd(&stream), Some(id.leader))
        })
        .flatten();
    // Re-audit N1: a connection's open, its peer evidence and its end wait
    // in the log like its bytes, so a new one is opened only with room for
    // them under the bound. Without it, connections opened and closed one
    // after another while the daemon acknowledged nothing would grow the
    // log for good.
    let needed = Sequenced::ConnOpen {
        conn: 0,
        kind,
        generation,
    }
    .weight()
        + peer
            .as_ref()
            .map_or(0, |peer| Sequenced::Mail(peer.clone()).weight())
        + END_WEIGHT;
    let room = host
        .link
        .wait_conn_room(
            HOST_CONN_BYTES.saturating_sub(needed),
            tokio::time::Instant::now() + OPEN_WAIT,
        )
        .await;
    if !room {
        tracing::warn!(
            "agent host: the daemon has not acknowledged the connections' frames; a connection was not carried"
        );
        return Err(NotCarried(stream));
    }
    let conn = host.next_conn();
    let to_agent = host.conns.open(conn);
    host.push(Sequenced::ConnOpen {
        conn,
        kind,
        generation,
    });
    if let Some(crate::agent_link::frame::Mail::Peer { root, chain, .. }) = peer {
        host.push(Sequenced::Mail(crate::agent_link::frame::Mail::Peer {
            conn,
            root,
            chain,
        }));
    }
    let flush = kind == ConnKind::Hook;
    let ended =
        tokio::time::timeout(CONN_LIFETIME, pump(host, conn, stream, to_agent, flush)).await;
    host.conns.forget(conn);
    match ended {
        // The daemon ended it: nothing more to tell it.
        Ok(Ended::ByDaemon) => {}
        Ok(Ended::Here) | Err(_) => host.push(Sequenced::ConnClose { conn }),
    }
    Ok(())
}

enum Ended {
    /// The daemon sent [`Sequenced::ConnClose`].
    ByDaemon,
    /// Both sides half-closed, or the agent's side failed.
    Here,
}

/// Move `conn`'s bytes both ways until both sides have half-closed, or
/// either ends it.
/// With `flush` (a hook connection), the agent's receipt records go to the
/// daemon ahead of each of the connection's bytes: a receiver publishes its
/// record before it reports on its connection, and the daemon reads that
/// report against its spool.
async fn pump(
    host: &Arc<Host>,
    conn: u32,
    stream: tokio::net::UnixStream,
    mut to_agent: mpsc::Receiver<ToAgent>,
    flush: bool,
) -> Ended {
    let (mut read, mut write) = stream.into_split();
    let mut agent_done = false;
    let mut daemon_done = false;
    let mut buf = vec![0u8; CONN_CHUNK];
    while !(agent_done && daemon_done) {
        tokio::select! {
            // The agent's bytes, while the log has room for them.
            read = async {
                let room = host
                    .link
                    .wait_conn_room(HOST_CONN_BYTES, tokio::time::Instant::now() + CONN_LIFETIME)
                    .await;
                if !room {
                    return Err(std::io::Error::other("no room in the log"));
                }
                read.read(&mut buf).await
            }, if !agent_done => match read {
                Ok(0) => {
                    agent_done = true;
                    host.push(Sequenced::ConnEof { conn });
                }
                Ok(n) => {
                    if flush && host.carries_mail() {
                        host.mail.flush().await;
                    }
                    host.push(Sequenced::ConnData {
                        conn,
                        bytes: buf[..n].to_vec(),
                    })
                }
                Err(_) => return Ended::Here,
            },
            item = to_agent.recv(), if !daemon_done => match item {
                Some(ToAgent::Data(bytes)) => {
                    if write.write_all(&bytes).await.is_err() {
                        return Ended::Here;
                    }
                }
                Some(ToAgent::Eof) => {
                    daemon_done = true;
                    let _ = write.shutdown().await;
                }
                Some(ToAgent::Close) => return Ended::ByDaemon,
                // Closed for not reading the daemon's answer: the daemon was
                // told by whoever closed it.
                None => return Ended::ByDaemon,
            },
        }
    }
    Ended::Here
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use spec::spec;

    use super::*;
    use crate::agent_link::frame::{MAIL_LINK_VERSION, Mail};

    /// Scenario: A daemon is attached but acknowledges nothing (its link is starved), the host's log already holds nearly its bound of connection bytes, and the agent opens connection after connection, each ending at once. The connections' opens, peer evidence and ends kept for the daemon never pass the bound, and the connections that find no room are not carried; once the daemon acknowledges, the next connection is carried again.
    #[spec("substrate/host/012")]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_012_connections_opened_while_nothing_is_acknowledged_stay_under_the_bound() {
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.path().join("state"),
            hook_socket: dir.path().join("run").join("h.sock"),
            home: dir.path().join("home"),
            work: dir.path().join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let (host, _inbound) = Host::new(options);
        // A daemon on the newest link is attached, as the link's serve would
        // mark it.
        host.attached.store(true, Ordering::SeqCst);
        host.link_version.store(MAIL_LINK_VERSION, Ordering::SeqCst);
        // The test process stands in for the generation's leader, so each
        // connection is admitted with its peer evidence.
        let admitted = Some(super::super::agent::RunningId {
            generation: 1,
            leader: std::process::id(),
            live: true,
        });
        let conn_bytes = |host: &Host| host.link.with_out(|out| out.conn_bytes());
        let lifetime = |host: Arc<Host>| async move {
            let (agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
            // The agent's command ends at once; the daemon never answers.
            drop(agent_side);
            tokio::time::timeout(OPEN_WAIT * 3, serve(&host, ours, ConnKind::Hook, admitted)).await
        };
        // What one connection's lifetime leaves in the log here (its peer
        // evidence depends on the test's own ancestry), then the log filled
        // to within two of them of the bound.
        let _ = lifetime(Arc::clone(&host)).await;
        let one = conn_bytes(&host);
        assert!(one > 0, "control: a connection with room is carried");
        host.push(Sequenced::ConnData {
            conn: u32::MAX,
            bytes: vec![0; HOST_CONN_BYTES - one - 2 * one - 16],
        });
        let opens = |host: &Host| {
            host.link.with_out(|out| {
                out.after(0)
                    .filter(|(_, body)| matches!(body, Sequenced::ConnOpen { .. }))
                    .count()
            })
        };
        let peers = |host: &Host| {
            host.link.with_out(|out| {
                out.after(0)
                    .filter(|(_, body)| matches!(body, Sequenced::Mail(Mail::Peer { .. })))
                    .count()
            })
        };
        let mut not_carried = 0;
        for _ in 0..8 {
            if let Ok(Err(NotCarried(_))) = lifetime(Arc::clone(&host)).await {
                not_carried += 1;
            }
            assert!(
                conn_bytes(&host) <= HOST_CONN_BYTES,
                "{} > {HOST_CONN_BYTES} after {} opens",
                conn_bytes(&host),
                opens(&host)
            );
        }
        assert!(not_carried > 0, "every connection was carried with no room");
        assert!(opens(&host) >= 2, "connections with room are carried");
        assert_eq!(peers(&host), opens(&host), "each carried hook has its peer");

        // The daemon acknowledges everything: the next connection is carried.
        host.link.ack_for_test(host.link.out_range().1);
        let _ = lifetime(Arc::clone(&host)).await;
        assert_eq!(opens(&host), 1, "carried once acknowledged");
    }
}
