//! PRD #2662 M3: the agent's own connections to the deck, carried over the
//! link as logical connections.
//!
//! The agent's `dot-agent-deck` commands connect to the host's hook socket
//! (`DOT_AGENT_DECK_SOCKET`) and to its agent attach socket
//! (`DOT_AGENT_DECK_ATTACH_SOCKET`), exactly as a local agent's connect to
//! the daemon's. While a daemon is attached and a generation runs, each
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
//!   one that finds none within [`OPEN_WAIT`], or whose agent closes it or
//!   whose daemon detaches first, is not carried (review N-R3-1); what the
//!   connections here at once may add past the bound is in
//!   [`HOST_CONN_BYTES`];
//! - the daemon's bytes for one connection wait in a queue of
//!   [`REPLY_QUEUE`] chunks: a connection whose agent does not read them is
//!   closed rather than allowed to hold the link back, and so is one the
//!   daemon closed while its agent stopped reading, after [`CLOSE_DRAIN`]
//!   (review Q10);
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

/// How long a connection the daemon closed keeps writing what the daemon
/// sent it before the close to an agent that has stopped reading it, before
/// it lets go anyway (review Q10).
#[cfg(not(test))]
const CLOSE_DRAIN: Duration = Duration::from_secs(5);
/// Shortened for the unit tests, which wait it out.
#[cfg(test)]
const CLOSE_DRAIN: Duration = Duration::from_millis(200);

/// Why a connection was ended from outside its pump ([`Conns::deliver`]),
/// told to it out of band so a write it is blocked in does not hide it
/// (review Q10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// The daemon closed it: what it sent first is still written, for
    /// [`CLOSE_DRAIN`] at most.
    Drain,
    /// Its queue overflowed: it ends now.
    Now,
}

/// One open connection's way in from the daemon.
struct Open {
    tx: mpsc::Sender<ToAgent>,
    stop: tokio::sync::watch::Sender<Option<Stop>>,
}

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
    open: Mutex<HashMap<u32, Open>>,
}

impl Conns {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Open>> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn open(
        &self,
        conn: u32,
    ) -> (
        mpsc::Receiver<ToAgent>,
        tokio::sync::watch::Receiver<Option<Stop>>,
    ) {
        let (tx, rx) = mpsc::channel(REPLY_QUEUE);
        let (stop, stopped) = tokio::sync::watch::channel(None);
        self.lock().insert(conn, Open { tx, stop });
        (rx, stopped)
    }

    fn forget(&self, conn: u32) {
        self.lock().remove(&conn);
    }

    /// PRD #2662 M9a: end every open connection now, its agent's end closed
    /// with nothing more written: the daemon that served them is gone, and
    /// what it may have done for them is for the agent to check. How many.
    pub(crate) fn close_all(&self) -> usize {
        let open = std::mem::take(&mut *self.lock());
        for entry in open.values() {
            let _ = entry.stop.send(Some(Stop::Now));
        }
        open.len()
    }

    /// Hand the daemon's frame for a connection to it. Never waits: a
    /// connection whose queue is full is closed, and its number returned,
    /// so the caller tells the daemon. A close, and an overflow, also reach
    /// the connection's pump out of band ([`Stop`]), so one blocked writing
    /// to an agent that stopped reading still lets go (review Q10).
    pub(crate) fn deliver(&self, body: Sequenced) -> Option<u32> {
        let (conn, item) = match body {
            Sequenced::ConnData { conn, bytes } => (conn, ToAgent::Data(bytes)),
            Sequenced::ConnEof { conn } => (conn, ToAgent::Eof),
            Sequenced::ConnClose { conn } => (conn, ToAgent::Close),
            _ => return None,
        };
        let closing = matches!(item, ToAgent::Close);
        let mut open = self.lock();
        let entry = open.get(&conn)?;
        match entry.tx.try_send(item) {
            Ok(()) => {
                if closing {
                    let _ = entry.stop.send(Some(Stop::Drain));
                    open.remove(&conn);
                }
                None
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                tracing::warn!(
                    conn,
                    "agent host: an agent did not read the deck's answer; closed its connection"
                );
                let _ = entry.stop.send(Some(Stop::Now));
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
/// (closed with nothing written) when there is no daemon to carry it to, or
/// no running agent.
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
    if !host.attached() {
        return Err(NotCarried(stream));
    }
    let generation = id.generation;
    // PRD #2662 M3: who opened a hook connection, read now, for the daemon
    // to admit the agent's receivers with.
    let peer = (kind == ConnKind::Hook)
        .then(|| {
            super::mail::peer_evidence(
                std::os::fd::AsRawFd::as_raw_fd(&stream),
                Some(id.leader),
                host.options.agent_uid,
            )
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
    // Review N-R3-1: the wait holds one of the host's connection slots, so
    // it ends as soon as nothing could be carried anyway — the agent closed
    // the connection, or no daemon that takes connections is attached —
    // rather than holding the slot for the rest of `OPEN_WAIT`.
    let room = tokio::select! {
        // Room first: a connection its agent already closed (a hook that
        // wrote its event and exited) is still carried when it fits.
        biased;
        room = host.link.wait_conn_room(
            HOST_CONN_BYTES.saturating_sub(needed),
            tokio::time::Instant::now() + OPEN_WAIT,
            || !host.attached(),
        ) => room.then_some(()).ok_or(if host.attached() {
            "the daemon has not acknowledged the connections' frames"
        } else {
            "no daemon carries it any more"
        }),
        () = peer_gone(&stream) => Err("the agent closed it while it waited"),
    };
    // Review Q44: the wait may have crossed a restart of the role or a
    // detach, so who the connection is for and who carries it are read
    // again before it is opened.
    let room = room.and_then(|()| {
        if !host.attached() {
            Err("no daemon carries it any more")
        } else if retired(host.agent.admission(), id) {
            Err("its generation is no longer the running one")
        } else {
            Ok(())
        }
    });
    if let Err(why) = room {
        tracing::warn!(why, "agent host: a connection was not carried");
        return Err(NotCarried(stream));
    }
    let conn = host.next_conn();
    let (to_agent, stopped) = host.conns.open(conn);
    host.push(Sequenced::ConnOpen {
        conn,
        kind,
        generation,
    });
    if let Some(crate::agent_link::frame::Mail::Peer {
        root,
        chain,
        nested,
        ..
    }) = peer
    {
        host.push(Sequenced::Mail(crate::agent_link::frame::Mail::Peer {
            conn,
            root,
            chain,
            nested,
        }));
    }
    let flush = kind == ConnKind::Hook;
    // Review Q10: the pump may be blocked writing to an agent that stopped
    // reading, where it sees neither the close queued behind that write nor
    // its queue overflowing, so both are raced against the whole pump.
    let ended = tokio::time::timeout(CONN_LIFETIME, async {
        tokio::select! {
            biased;
            ended = pump(host, conn, stream, to_agent, flush) => ended,
            () = stopped_by_daemon(stopped) => Ended::ByDaemon,
        }
    })
    .await;
    host.conns.forget(conn);
    match ended {
        // The daemon ended it: nothing more to tell it.
        Ok(Ended::ByDaemon) => {}
        Ok(Ended::Here) | Err(_) => host.push(Sequenced::ConnClose { conn }),
    }
    Ok(())
}

/// Whether the generation `admitted` was admitted for is no longer the one
/// running, as `now` reads the slot: a later one started, or it exited.
/// Before any generation has started there is nothing to compare.
fn retired(now: super::agent::Admission, admitted: super::agent::RunningId) -> bool {
    now.started_any
        && !now
            .running
            .is_some_and(|r| r.generation == admitted.generation && r.live)
}

/// Resolve when [`Conns::deliver`] ended the connection: at once for an
/// overflow, after [`CLOSE_DRAIN`] for the daemon's close. Never resolves
/// otherwise.
async fn stopped_by_daemon(mut stopped: tokio::sync::watch::Receiver<Option<Stop>>) {
    let stop = stopped.wait_for(Option::is_some).await.map(|stop| *stop);
    let Ok(stop) = stop else {
        return std::future::pending().await;
    };
    if stop == Some(Stop::Drain) {
        tokio::time::sleep(CLOSE_DRAIN).await;
    }
}

/// Resolve once the agent has closed its end of `stream` entirely, not
/// merely half-closed it (a command that sent its request and waits for the
/// answer). It watches a duplicate of the descriptor for the hang-up, so the
/// stream's own readiness, which the pump reads later, is left as it was.
/// Never resolves when the duplicate cannot be watched.
async fn peer_gone(stream: &tokio::net::UnixStream) {
    use std::os::fd::AsFd;
    use tokio::io::Interest;
    let Ok(watched) = stream
        .as_fd()
        .try_clone_to_owned()
        .and_then(|fd| tokio::net::UnixStream::from_std(std::os::unix::net::UnixStream::from(fd)))
    else {
        return std::future::pending().await;
    };
    loop {
        let Ok(ready) = watched.ready(Interest::WRITABLE).await else {
            return std::future::pending().await;
        };
        if ready.is_write_closed() {
            return;
        }
        // Writable and still open: forget this readiness, on the duplicate's
        // own registration, and wait for the next change to the socket.
        let _ = watched.try_io(Interest::WRITABLE, || {
            Err::<(), _>(std::io::ErrorKind::WouldBlock.into())
        });
    }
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
                    .wait_conn_room(
                        HOST_CONN_BYTES,
                        tokio::time::Instant::now() + CONN_LIFETIME,
                        || false,
                    )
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
                    if flush {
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
    use crate::agent_link::frame::Mail;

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
        // A daemon is attached, as the link's serve would
        // mark it.
        host.attached.store(true, Ordering::SeqCst);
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
        // Each connection's agent side is closed before the host reads its
        // peer. Linux still names the peer of a closed socketpair
        // (`SO_PEERCRED` is fixed when the pair is made); macOS answers
        // `LOCAL_PEERPID` with `ENOTCONN` once the other end is closed, so
        // there no evidence is read and the bound above is met without it.
        // The agent host runs in Linux containers.
        #[cfg(target_os = "linux")]
        assert_eq!(peers(&host), opens(&host), "each carried hook has its peer");
        #[cfg(not(target_os = "linux"))]
        let _ = peers;

        // The daemon acknowledges everything: the next connection is carried.
        host.link.ack_for_test(host.link.out_range().1);
        let _ = lifetime(Arc::clone(&host)).await;
        assert_eq!(opens(&host), 1, "carried once acknowledged");
    }

    /// Scenario: A daemon is attached but acknowledges nothing and the host's log is full of connection bytes, so a new agent connection waits for room. When the agent closes that connection, or the daemon's link drops, the wait ends at once and the connection is handed back without being carried, freeing its slot well before the open wait runs out; an agent that only half-closes still waits for room.
    #[spec("substrate/host/013")]
    #[tokio::test(start_paused = true)]
    async fn host_013_a_connection_waiting_for_room_lets_go_when_its_agent_closes_or_the_link_detaches()
     {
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
        let attach = |host: &Host| {
            host.attached.store(true, Ordering::SeqCst);
        };
        attach(&host);
        let admitted = Some(super::super::agent::RunningId {
            generation: 1,
            leader: std::process::id(),
            live: true,
        });
        // The log is at the bound and the daemon acknowledges nothing: a new
        // connection has to wait for room.
        host.push(Sequenced::ConnData {
            conn: u32::MAX,
            bytes: vec![0; HOST_CONN_BYTES],
        });
        let not_carried = |served: Result<(), NotCarried>| matches!(served, Err(NotCarried(_)));

        // Control: an agent that only half-closes (its command sent, its
        // answer awaited) still waits the whole open wait for room.
        let (agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let std_side = agent_side.into_std().unwrap();
        std_side.shutdown(std::net::Shutdown::Write).unwrap();
        let started = tokio::time::Instant::now();
        let served = serve(&host, ours, ConnKind::Hook, admitted).await;
        assert!(not_carried(served), "no room: not carried");
        assert!(
            started.elapsed() >= OPEN_WAIT,
            "a half-closed connection waits for room ({:?})",
            started.elapsed()
        );
        drop(std_side);

        // The agent gives up and closes the connection while it waits.
        let (agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let started = tokio::time::Instant::now();
        let (served, ()) = tokio::join!(serve(&host, ours, ConnKind::Hook, admitted), async {
            tokio::task::yield_now().await;
            drop(agent_side);
        });
        assert!(not_carried(served), "a closed connection is not carried");
        assert!(
            started.elapsed() < OPEN_WAIT,
            "a closed connection let go at once, not after {:?}",
            started.elapsed()
        );

        // The daemon's link drops while a connection waits.
        let (_agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let started = tokio::time::Instant::now();
        let (served, ()) = tokio::join!(serve(&host, ours, ConnKind::Hook, admitted), async {
            tokio::task::yield_now().await;
            host.drop_link();
        });
        assert!(not_carried(served), "no daemon: not carried");
        assert!(
            started.elapsed() < OPEN_WAIT,
            "a detached link let go at once, not after {:?}",
            started.elapsed()
        );
    }

    /// A host with a daemon on the newest link attached.
    fn attached_host(dir: &std::path::Path) -> Arc<Host> {
        let options = super::super::HostOptions {
            listen: super::super::Listen::Tcp("127.0.0.1:0".parse().unwrap()),
            state: dir.join("state"),
            hook_socket: dir.join("run").join("h.sock"),
            home: dir.join("home"),
            work: dir.join("work"),
            agent_uid: None,
            exe: std::env::current_exe().unwrap(),
            exit_with_parent: false,
            claim_file: None,
        };
        let (host, _inbound) = Host::new(options);
        host.attached.store(true, Ordering::SeqCst);
        host
    }

    fn opens(host: &Host) -> usize {
        host.link.with_out(|out| {
            out.after(0)
                .filter(|(_, body)| matches!(body, Sequenced::ConnOpen { .. }))
                .count()
        })
    }

    /// Scenario: A connection admitted for the running generation waits for room in the host's log. While it waits, the role restarts (a newer generation starts), or the daemon's link drops just as room appears; the connection is then handed back without being opened, so nothing stale reaches the daemon and its slot is freed, while one that finds room with nothing changed is carried.
    #[spec("substrate/host/015")]
    #[tokio::test(start_paused = true)]
    async fn host_015_a_connection_that_waited_for_room_is_not_opened_for_a_retired_generation_or_a_detached_daemon()
     {
        let admitted = Some(super::super::agent::RunningId {
            generation: 1,
            leader: std::process::id(),
            live: true,
        });
        let fill = |host: &Host| {
            host.push(Sequenced::ConnData {
                conn: u32::MAX,
                bytes: vec![0; HOST_CONN_BYTES],
            })
        };
        let ack_all = |host: &Host| host.link.ack_for_test(host.link.out_range().1);

        // Control: room appears with nothing else changed: carried.
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let host = attached_host(dir.path());
        fill(&host);
        let (agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let (served, ()) = tokio::join!(
            tokio::time::timeout(OPEN_WAIT, serve(&host, ours, ConnKind::Attach, admitted)),
            async {
                tokio::task::yield_now().await;
                ack_all(&host);
                tokio::task::yield_now().await;
                drop(agent_side);
            }
        );
        // Carried: it is still pumping when the bound runs out, or done.
        assert!(
            !matches!(served, Ok(Err(NotCarried(_)))),
            "control: carried once room appears"
        );
        assert_eq!(opens(&host), 1, "control: opened");

        // The role restarts while the connection waits for room.
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let host = attached_host(dir.path());
        fill(&host);
        let (_agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let (served, ()) = tokio::join!(
            tokio::time::timeout(OPEN_WAIT, serve(&host, ours, ConnKind::Attach, admitted)),
            async {
                tokio::task::yield_now().await;
                host.agent.starting_for_test(2);
                ack_all(&host);
            }
        );
        assert!(
            matches!(served, Ok(Err(NotCarried(_)))),
            "a connection of a retired generation is not opened"
        );
        assert_eq!(opens(&host), 0, "nothing opened for a retired generation");

        // The daemon detaches just as room appears.
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let host = attached_host(dir.path());
        fill(&host);
        let (_agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
        let (served, ()) = tokio::join!(
            tokio::time::timeout(OPEN_WAIT, serve(&host, ours, ConnKind::Attach, admitted)),
            async {
                tokio::task::yield_now().await;
                ack_all(&host);
                host.drop_link();
            }
        );
        assert!(
            matches!(served, Ok(Err(NotCarried(_)))),
            "a connection is not opened once no daemon carries it"
        );
        assert_eq!(opens(&host), 0, "nothing opened for a detached daemon");
    }

    /// Scenario: An agent opens a connection, then stops reading while the deck sends it more than its socket holds. When the deck closes the connection, or the connection's queue overflows, the host lets go of it within moments instead of holding its slot until the connection's lifetime runs out.
    #[spec("substrate/host/016")]
    #[tokio::test(flavor = "multi_thread")]
    async fn host_016_a_connection_whose_agent_stops_reading_lets_go_when_closed() {
        let admitted = Some(super::super::agent::RunningId {
            generation: 1,
            leader: std::process::id(),
            live: true,
        });
        // Bounded well under the connection's lifetime.
        let prompt = Duration::from_secs(20);
        let open_one = |host: &Arc<Host>| {
            let host = Arc::clone(host);
            async move {
                let (agent_side, ours) = tokio::net::UnixStream::pair().unwrap();
                let before = host.next_conn.load(Ordering::SeqCst);
                let served = tokio::spawn({
                    let host = Arc::clone(&host);
                    async move { serve(&host, ours, ConnKind::Attach, admitted).await.is_ok() }
                });
                // Wait until the connection is open on the host.
                tokio::time::timeout(prompt, async {
                    while !host.conns.lock().contains_key(&before) {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .expect("the connection opens");
                (agent_side, before, served)
            }
        };
        let chunk = || vec![7u8; CONN_CHUNK];

        // The deck closes a connection whose agent stopped reading with more
        // than its socket holds still queued.
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let host = attached_host(dir.path());
        let (_agent_side, conn, served) = open_one(&host).await;
        for _ in 0..(REPLY_QUEUE / 2) {
            assert_eq!(
                host.conns.deliver(Sequenced::ConnData {
                    conn,
                    bytes: chunk()
                }),
                None,
                "queued"
            );
        }
        assert_eq!(host.conns.deliver(Sequenced::ConnClose { conn }), None);
        let carried = tokio::time::timeout(prompt, served)
            .await
            .expect("a closed connection lets go of its slot well before its lifetime")
            .unwrap();
        assert!(carried, "it was carried");

        // The connection's queue overflows while its agent does not read.
        let dir = crate::test_temp::tempdir().expect("a scratch dir");
        let host = attached_host(dir.path());
        let (_agent_side, conn, served) = open_one(&host).await;
        let mut overflowed = false;
        for _ in 0..(REPLY_QUEUE * 64) {
            if host.conns.deliver(Sequenced::ConnData {
                conn,
                bytes: chunk(),
            }) == Some(conn)
            {
                overflowed = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(
            overflowed,
            "an agent that does not read overflows its queue"
        );
        tokio::time::timeout(prompt, served)
            .await
            .expect("an overflowed connection lets go of its slot well before its lifetime")
            .unwrap();
    }
}
