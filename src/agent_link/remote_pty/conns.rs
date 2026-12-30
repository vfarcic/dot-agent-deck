//! PRD #2662 M3: the daemon's end of the logical connections an agent on an
//! agent host makes to the deck ([`crate::agent_host::conns`]).
//!
//! Each connection is handed to the same server a local agent's reaches:
//!
//! - a [`ConnKind::Hook`] connection to this daemon's own hook socket, as a
//!   local agent's hook command connects to it, so the request gate and the
//!   handlers are the ones every hook message goes through. Between the two,
//!   [`LineFilter`] reads it line by line: a status event goes as in M2
//!   ([`super::relayable_as`]), bound to the link's pane; a command on
//!   [`COMMANDS`] goes once its pane and hook capability are the link's own
//!   (filled in when absent, refused when they name another) and it names no
//!   folder on this machine; anything else is refused (one speaking for
//!   another pane with no answer at all). A refused line ends
//!   what the connection sends: what the daemon answered before it is
//!   delivered, then the refusal's answer, then the end.
//! - a [`ConnKind::Attach`] connection to the daemon's AGENT attach endpoint
//!   ([`AgentAttachService`]), on a connection bound to the link's pane
//!   ([`crate::control_plane::Connection::bound_agent`]): an agent's caller,
//!   never a person's, whose request claiming another caller is refused.
//!
//! A connection opens only for the generation the daemon started and while
//! it runs; when the generation ends, its connections end too.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, OwnedSemaphorePermit, mpsc};

use super::{Core, Identity, RELAYS, StatusOwner};
use crate::agent_link::frame::{CONN_CHUNK, ConnKind, MAX_HOOK_BYTES, Mail, Sequenced};
use crate::agent_link::mail::RemotePeer;
use crate::control_plane::BoundCaller;
use crate::event::InboxStreamControl;
use crate::substrate::sleep::DeckWaiter;

/// The daemon's AGENT attach endpoint as a service: serve the attach
/// connection at the far end of the stream, bound to the caller.
pub type AgentAttachService =
    Arc<dyn Fn(std::os::unix::net::UnixStream, BoundCaller) + Send + Sync>;

/// How many logical connections one pane holds open at once.
pub const CONNS_PER_PANE: usize = 16;

/// How many of the host's frames wait for one connection's relay; past it
/// the connection is closed rather than allowed to hold the link back.
pub const CONN_QUEUE: usize = 256;

/// The longest one connection lasts.
pub const CONN_LIFETIME: Duration = crate::agent_host::conns::CONN_LIFETIME;

/// How long ending a connection waits for room in the log to say so.
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// The hook messages an agent on an agent host may send the deck: the
/// orchestration commands, its report, its card and its Brief (PRD #3014), and
/// [`MAIL_COMMANDS`]. The rest — acknowledgements, the input mode, the
/// composer, the seed — are refused for now.
pub const COMMANDS: &[&str] = &[
    "delegate",
    "delegate_addendum",
    "work_done",
    "work_done_task",
    "hook_capabilities",
    "dispatch",
    "list_targets",
    "restart_role",
    "spawn_role",
    "instance",
    "card_publish",
    "fleet_view_send",
];

/// PRD #2662 M3: the inbox's receiver verbs, which an agent on an agent host
/// sends once its host keeps a receipt spool beside it: whether the deck serves
/// receipts, Claude's once-waiter, the stream of OpenCode's plugin and Pi's
/// extension (`inbox_wait`, which the daemon serves to those alone), a fetch, a
/// prompt's commits, the agent's own list, and the word of its hooks or plugin
/// that they are about to take its messages. After a waiter's or a fetch's
/// line, the connection carries that receiver's controls
/// ([`InboxStreamControl`]), and only those.
pub const MAIL_COMMANDS: &[&str] = &[
    "inbox_receipts",
    "inbox_receipt_wait",
    "inbox_wait",
    "inbox_receipt_fetch",
    "inbox_committed",
    "inbox_list",
    "inbox_announce",
];

/// The verbs of [`MAIL_COMMANDS`] that wait for the agent's mail.
const WAITS: [&str; 2] = ["inbox_receipt_wait", "inbox_wait"];

/// What a refusal of a request naming a folder says.
pub const LOCAL_PATH_REFUSED: &str = "refused: --dir names a folder on the deck's machine, which an agent in a Substrate actor cannot use";

/// What a refusal of a message an agent in an actor may not send says.
pub const NOT_FROM_ACTOR: &str =
    "refused: an agent in a Substrate actor cannot send this message to the deck";

/// What the host sends one connection.
#[derive(Debug)]
pub(super) enum FromHost {
    Data(Vec<u8>),
    Eof,
    /// Who opened it, as the host read it ([`Mail::Peer`]).
    Peer(RemotePeer),
}

/// One open connection, as the session's table keeps it.
pub(super) struct OpenConn {
    generation: u32,
    tx: mpsc::Sender<FromHost>,
    handle: Arc<ConnHandle>,
}

/// What ends a connection's relay from outside it.
#[derive(Default)]
pub(super) struct ConnHandle {
    cancel: Notify,
    /// The host ended it: the relay does not tell it so.
    by_host: AtomicBool,
    /// PRD #2662 M4: set while the connection carries the deck's own inbox
    /// waiter for the pane: its request was one of [`WAITS`], the host
    /// said who opened it, and (review A5-2) the daemon's inbox admitted it
    /// (its answer carried a registration). It names the opener and its
    /// ancestors below the agent, as the host attested them, and is cleared
    /// when the daemon's side of the waiter ends. A waiter is the agent
    /// waiting for its mail, not a command it runs, so neither its
    /// connection nor those processes keep the agent awake
    /// ([`Core::deck_waiters`]).
    waiter: std::sync::Mutex<Option<DeckWaiter>>,
}

impl ConnHandle {
    fn waiter(&self) -> Option<DeckWaiter> {
        self.waiter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_waiter(&self, waiter: Option<DeckWaiter>) {
        *self.waiter.lock().unwrap_or_else(|e| e.into_inner()) = waiter;
    }
}

/// PRD #2662 M4: the waiter a connection opened by `peer` would be: its
/// opener and its ancestors, nearest first, up to and not including the
/// agent's own process (`root`), at most
/// [`crate::substrate::sleep::MAX_WAITER_CHAIN`] of them, each the parent of
/// the one before, each with when it started. `None` when the host named no
/// agent, the chain does not tie the opener to it, or (review A5-2) the
/// host did not say when each process started: then nothing is vouched
/// for, the connection counts as a command in flight, and the sleep check
/// counts the processes as any other.
pub(crate) fn deck_waiter(peer: &RemotePeer) -> Option<DeckWaiter> {
    DeckWaiter::from_chain(peer.root, &peer.chain)
}

/// Review A5-2: the most bytes of the daemon's answers to a waiter read for
/// its registration, and the most lines.
const ADMISSION_BYTES: usize = 64 * 1024;
const ADMISSION_LINES: usize = 8;

/// Review A5-2: reads the daemon's first answers on a waiter's connection
/// for the registration that admits it.
#[derive(Default)]
struct Admission {
    line: Vec<u8>,
    lines: usize,
}

/// What [`Admission::feed`] found.
#[derive(Debug, PartialEq, Eq)]
enum Admitted {
    Yes,
    /// Refused, superseded, or not found within the bound: never admitted.
    No,
    Undecided,
}

impl Admission {
    fn feed(&mut self, bytes: &[u8]) -> Admitted {
        for &b in bytes {
            if b != b'\n' {
                if self.line.len() >= ADMISSION_BYTES {
                    return Admitted::No;
                }
                self.line.push(b);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            self.lines += 1;
            match serde_json::from_slice::<crate::event::InboxWaitReply>(&line) {
                Ok(reply) if reply.refused.is_some() || reply.superseded => return Admitted::No,
                Ok(reply) if reply.registered.is_some() => return Admitted::Yes,
                _ if self.lines >= ADMISSION_LINES => return Admitted::No,
                _ => {}
            }
        }
        Admitted::Undecided
    }
}

impl Core {
    /// The host's [`Sequenced::ConnOpen`].
    pub(super) fn open_conn(self: &Arc<Self>, conn: u32, kind: ConnKind, generation: u32) {
        let refuse = |why: &str| {
            tracing::warn!(
                conn,
                ?kind,
                generation,
                why,
                "agent link: refused a connection from an agent in Substrate"
            );
            self.tell_closed(conn);
        };
        // Bound to the identity of the generation the host admitted it for,
        // read with the check that it is the newest running one (review
        // SF-R2-1): a replaced generation's connection is refused, never
        // given its successor's capability.
        let Some(Identity { owner, agent_type }) = self.identity_of(Some(generation)) else {
            return refuse("its generation is not the newest running one");
        };
        if self.lock_conns().len() >= CONNS_PER_PANE {
            return refuse("the pane holds as many connections as it may");
        }
        let Some(pane_id) = owner.pane_id.clone() else {
            return refuse("the link knows no pane");
        };
        let Ok(permit) = Arc::clone(&RELAYS).try_acquire_owned() else {
            return refuse("every hook relay is busy");
        };
        let local = match kind {
            ConnKind::Hook => match self.hook_socket.clone() {
                Some(socket) => Local::Hook(socket),
                None => return refuse("this daemon has no hook socket"),
            },
            ConnKind::Attach => {
                let service = self
                    .attach_service
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                let Some(service) = service else {
                    return refuse("this daemon serves no agent endpoint");
                };
                let (ours, theirs) = match std::os::unix::net::UnixStream::pair() {
                    Ok(pair) => pair,
                    Err(_) => return refuse("no socket pair"),
                };
                service(
                    theirs,
                    BoundCaller {
                        pane_id,
                        token: owner.token.clone(),
                    },
                );
                Local::Attach(ours)
            }
        };
        let (tx, rx) = mpsc::channel(CONN_QUEUE);
        let handle = Arc::new(ConnHandle::default());
        self.lock_conns().insert(
            conn,
            OpenConn {
                generation,
                tx,
                handle: Arc::clone(&handle),
            },
        );
        // The generation may have ended between the check and the insert:
        // `finish` marks it exited before it closes its connections, so
        // either it saw this one or this sees its exit.
        if self.identity_of(Some(generation)).is_none() {
            self.lock_conns().remove(&conn);
            return refuse("its generation ended while it opened");
        }
        let filter = (kind == ConnKind::Hook).then(|| LineFilter::new(owner, agent_type).mail());
        tokio::spawn(relay(
            Arc::clone(self),
            conn,
            local,
            filter,
            rx,
            handle,
            permit,
        ));
    }

    /// Take `conn` off the table, unless another has its number by now.
    fn forget_conn(&self, conn: u32, handle: &Arc<ConnHandle>) {
        let mut conns = self.lock_conns();
        if conns
            .get(&conn)
            .is_some_and(|open| Arc::ptr_eq(&open.handle, handle))
        {
            conns.remove(&conn);
        }
    }

    /// PRD #2662 M3: what the host tells the daemon about its agent's mail.
    pub(super) fn mail_from_host(&self, mail: Mail) {
        let link = |generation: u32| {
            self.mails
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&generation)
                .cloned()
        };
        match mail {
            Mail::Record {
                generation,
                msg,
                a,
                e,
                stage,
                cap,
            } => match link(generation) {
                Some(link) => link.record(generation, &msg, a, e, stage, &cap),
                None => tracing::debug!(
                    generation,
                    "agent link: dropped a receipt record of a generation that is not running"
                ),
            },
            Mail::Synced { generation, n } => {
                if let Some(link) = link(generation) {
                    link.synced(n);
                }
            }
            Mail::Peer {
                conn,
                root,
                chain,
                nested,
            } => {
                let peer = RemotePeer {
                    root,
                    chain,
                    nested,
                };
                self.to_conn(conn, FromHost::Peer(peer))
            }
            Mail::Copied {
                generation,
                msg,
                ok,
            } => {
                if let Some(link) = link(generation) {
                    link.copied(&msg, ok);
                }
            }
            Mail::Caps { .. }
            | Mail::Revoke { .. }
            | Mail::Remove { .. }
            | Mail::Sync { .. }
            | Mail::Copy { .. } => {
                tracing::warn!("agent link: the host sent mail only the daemon sends");
            }
        }
    }

    /// The host's bytes or half-close for `conn`. Never waits: a relay too
    /// far behind has its connection closed.
    pub(super) fn to_conn(&self, conn: u32, item: FromHost) {
        let conns = self.lock_conns();
        let Some(open) = conns.get(&conn) else {
            return;
        };
        if let Err(mpsc::error::TrySendError::Full(_)) = open.tx.try_send(item) {
            tracing::warn!(
                conn,
                "agent link: a connection from an agent in Substrate sent more than its relay holds; closed it"
            );
            open.handle.cancel.notify_one();
        }
    }

    /// The host's [`Sequenced::ConnClose`].
    pub(super) fn closed_by_host(&self, conn: u32) {
        if let Some(open) = self.lock_conns().remove(&conn) {
            open.handle.by_host.store(true, Ordering::SeqCst);
            open.handle.cancel.notify_one();
        }
    }

    /// PRD #2662 M4: whether any open connection is not the deck's own
    /// inbox waiter: a `dot-agent-deck` command from the agent in flight.
    pub(super) fn commands_open(&self) -> bool {
        self.lock_conns()
            .values()
            .any(|open| open.handle.waiter().is_none())
    }

    /// PRD #2662 M4: the deck's own admitted inbox waiters on this link's
    /// open connections ([`ConnHandle::waiter`]).
    pub(super) fn deck_waiters(&self) -> Vec<DeckWaiter> {
        self.lock_conns()
            .values()
            .filter_map(|open| open.handle.waiter())
            .collect()
    }

    /// PRD #2662 M4 (review R5-4): whether a frame for `conn` from the host
    /// is the agent doing something. Not when it is the end (`ConnEof`,
    /// `ConnClose`) of the deck's own admitted waiter, which a connection's
    /// lifetime ends every few minutes whether or not anything happened,
    /// nor when its `data` only says it holds no message, its answer to each
    /// of the deck's keepalives, and not when the connection is no longer open
    /// (the frame goes nowhere).
    pub(super) fn conn_frame_is_activity(&self, conn: u32, data: Option<&[u8]>) -> bool {
        match self.lock_conns().get(&conn) {
            None => false,
            Some(open) => open.handle.waiter().is_none() || !data.is_none_or(holds_nothing),
        }
    }

    /// End every connection of `generation`: it has exited.
    pub(super) fn close_conns_of(&self, generation: u32) {
        for open in self.lock_conns().values() {
            if open.generation == generation {
                open.handle.cancel.notify_one();
            }
        }
    }

    fn lock_conns(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<u32, OpenConn>> {
        self.conns.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tell the host `conn` is over, in the background, waiting a moment for
    /// room in the log.
    pub(super) fn tell_closed(self: &Arc<Self>, conn: u32) {
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + CLOSE_WAIT;
            if core
                .end
                .push_waiting(Sequenced::ConnClose { conn }, deadline)
                .await
                .is_none()
            {
                tracing::debug!(conn, "agent link: no room to close a connection");
            }
        });
    }
}

/// Where a connection goes in the daemon.
enum Local {
    Hook(std::path::PathBuf),
    Attach(std::os::unix::net::UnixStream),
}

impl Local {
    async fn connect(self) -> std::io::Result<tokio::net::UnixStream> {
        match self {
            Local::Hook(socket) => tokio::net::UnixStream::connect(socket).await,
            Local::Attach(stream) => {
                stream.set_nonblocking(true)?;
                tokio::net::UnixStream::from_std(stream)
            }
        }
    }
}

/// Carry one connection between the host and `local` until both sides
/// have half-closed, either ends it, or [`CONN_LIFETIME`] passes. A hook
/// connection reaches the daemon's socket only once a line goes to it, so
/// one whose first line is refused never does, and is answered at once.
async fn relay(
    core: Arc<Core>,
    conn: u32,
    local: Local,
    mut filter: Option<LineFilter>,
    mut rx: mpsc::Receiver<FromHost>,
    handle: Arc<ConnHandle>,
    _permit: OwnedSemaphorePermit,
) {
    let deadline = tokio::time::Instant::now() + CONN_LIFETIME;
    // Review Q10: the cancel is raced against the whole relay, so a write
    // or a wait for room it is blocked in does not hide it.
    let cancelled = async {
        handle.cancel.notified().await;
        Err::<(), String>("ended".to_string())
    };
    let ran = tokio::time::timeout_at(deadline, async {
        tokio::select! {
            biased;
            ended = cancelled => ended,
            ran = relay_until_done(&core, conn, local, &mut filter, &mut rx, &handle, deadline) => ran,
        }
    })
    .await;
    match ran {
        Ok(Ok(())) => tracing::debug!(conn, "agent link: a connection ended"),
        Ok(Err(why)) => tracing::debug!(conn, why, "agent link: a connection ended early"),
        Err(_) => tracing::warn!(conn, "agent link: a connection outlived its limit"),
    }
    core.forget_conn(conn, &handle);
    if !handle.by_host.load(Ordering::SeqCst) {
        core.tell_closed(conn);
    }
}

/// [`relay`]'s work, until both sides have half-closed or either fails.
async fn relay_until_done(
    core: &Core,
    conn: u32,
    local: Local,
    filter: &mut Option<LineFilter>,
    rx: &mut mpsc::Receiver<FromHost>,
    handle: &ConnHandle,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    let mut local = Some(local);
    let mut halves = None;
    if filter.is_none() {
        let stream = local.take().expect("not taken yet").connect().await;
        halves = Some(stream.map_err(|e| e.to_string())?.into_split());
    }
    let mut host_done = false;
    let mut local_done = false;
    // Once a line is refused, the rest of what the host sends is read
    // and dropped, and this is delivered after the daemon's answers.
    let mut refusal: Option<Vec<u8>> = None;
    let mut refused = false;
    // Who opened the connection, when the host said: the first line the
    // daemon's hook socket reads.
    let mut peer: Option<Vec<u8>> = None;
    // The same, kept for the sleep check once the connection turns out to
    // be the deck's own waiter.
    let mut opener: Option<RemotePeer> = None;
    // Review A5-2: the waiter this connection would be, until the daemon's
    // answer admits it (or does not).
    let mut pending: Option<DeckWaiter> = None;
    let mut admission = Admission::default();
    let mut buf = vec![0u8; CONN_CHUNK];
    while !(host_done && local_done) {
        let reading = async {
            match halves.as_mut() {
                Some((read, _)) => read.read(&mut buf).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            item = rx.recv(), if !host_done => {
                let (bytes, last) = match item {
                    Some(FromHost::Data(bytes)) => (bytes, false),
                    Some(FromHost::Eof) => (Vec::new(), true),
                    Some(FromHost::Peer(remote)) => {
                        // Only before anything went to the daemon, and
                        // only on a hook connection.
                        if halves.is_none() && filter.is_some() {
                            peer = remote.line();
                            opener = Some(remote);
                        }
                        continue;
                    }
                    None => return Err("the connection was closed".to_string()),
                };
                if !refused {
                    let out = match filter.as_mut() {
                        Some(filter) => filter.feed(&bytes, last),
                        None => Filtered { forward: bytes, ..Filtered::default() },
                    };
                    if !out.forward.is_empty() {
                        if halves.is_none() {
                            let local = local.take().expect("connected once");
                            let stream = local.connect().await.map_err(|e| e.to_string())?;
                            let mut split = stream.into_split();
                            // Only for a connection that opens with a
                            // mail verb, the one use the daemon has for
                            // it: a status connection goes as before.
                            if let Some(line) = peer.take()
                                && opens_with_mail(&out.forward)
                            {
                                split.1.write_all(&line).await.map_err(|e| e.to_string())?;
                            }
                            halves = Some(split);
                        }
                        let (_, write) = halves.as_mut().expect("connected");
                        write.write_all(&out.forward).await.map_err(|e| e.to_string())?;
                        // A waiter the host's word does not tie to the
                        // agent stays a command: when unsure, stay awake.
                        // One it does is the deck's only once the daemon's
                        // inbox admits it (below).
                        if let Some(remote) = opener.take_if(|_| {
                            filter.as_ref().is_some_and(LineFilter::is_waiter)
                        }) {
                            pending = deck_waiter(&remote);
                        }
                    }
                    if let Some(reply) = out.refusal {
                        refused = true;
                        refusal = Some(reply);
                    }
                }
                if last {
                    host_done = true;
                }
                if refused || last {
                    match halves.as_mut() {
                        Some((_, write)) => {
                            let _ = write.shutdown().await;
                        }
                        // Nothing went to the daemon: nothing to wait for.
                        None if !local_done => {
                            local_done = true;
                            finish(core, conn, refusal.take(), deadline).await?;
                        }
                        None => {}
                    }
                }
            }
            read = reading, if !local_done => match read {
                Ok(0) => {
                    local_done = true;
                    // The daemon's side of a waiter ended: it waits no more.
                    pending = None;
                    handle.set_waiter(None);
                    finish(core, conn, refusal.take(), deadline).await?;
                }
                Ok(n) => {
                    if pending.is_some() {
                        match admission.feed(&buf[..n]) {
                            Admitted::Yes => handle.set_waiter(pending.take()),
                            Admitted::No => pending = None,
                            Admitted::Undecided => {}
                        }
                    }
                    push(core, Sequenced::ConnData { conn, bytes: buf[..n].to_vec() }, deadline).await?;
                }
                Err(e) => return Err(e.to_string()),
            },
        }
    }
    Ok(())
}

/// Whether the first line of `forward` is one of [`MAIL_COMMANDS`].
fn opens_with_mail(forward: &[u8]) -> bool {
    let first = forward.split(|b| *b == b'\n').next().unwrap_or_default();
    serde_json::from_slice::<serde_json::Value>(first)
        .ok()
        .and_then(|value| {
            value
                .get("message_type")
                .and_then(|t| t.as_str())
                .map(|t| MAIL_COMMANDS.contains(&t))
        })
        .unwrap_or(false)
}

/// The daemon's side is done: the refusal's answer, if any, then the
/// half-close.
async fn finish(
    core: &Core,
    conn: u32,
    refusal: Option<Vec<u8>>,
    deadline: tokio::time::Instant,
) -> Result<(), String> {
    if let Some(reply) = refusal.filter(|r| !r.is_empty()) {
        push(core, Sequenced::ConnData { conn, bytes: reply }, deadline).await?;
    }
    push(core, Sequenced::ConnEof { conn }, deadline).await
}

async fn push(core: &Core, body: Sequenced, deadline: tokio::time::Instant) -> Result<(), String> {
    core.end
        .push_waiting(body, deadline)
        .await
        .map(|_| ())
        .ok_or_else(|| "no room in the log".to_string())
}

/// What [`LineFilter::feed`] lets through, and the answer that ends the
/// connection when a line was refused.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Filtered {
    pub forward: Vec<u8>,
    /// Some once a line was refused: the answer for it (empty when there is
    /// none to give).
    pub refusal: Option<Vec<u8>>,
}

/// Reads a hook connection line by line ([`classify_line`]).
pub(crate) struct LineFilter {
    owner: StatusOwner,
    agent_type: Option<String>,
    partial: Vec<u8>,
    /// Whether [`MAIL_COMMANDS`] go too.
    mail: bool,
    /// A receiver's request went: every later line is one of its controls.
    controls: bool,
    /// Whether the first line that went to the daemon was one of
    /// [`MAIL_COMMANDS`]; `None` before any went. Review S4: the relay sends
    /// the host's word on who opened the connection only ahead of a first
    /// line that is a mail verb ([`opens_with_mail`]), and the daemon keeps
    /// it for the whole connection. So a mail verb goes as the first line,
    /// or after one (a one-shot fetch asks `inbox_receipts`, then sends
    /// `inbox_receipt_fetch`), never on a connection opened by another line,
    /// where the daemon would read it without that word.
    opened_with_mail: Option<bool>,
    /// PRD #2662 M4: the receiver's request that went was a waiter's
    /// ([`WAITS`]), not a fetch's.
    waiter: bool,
}

impl LineFilter {
    pub(crate) fn new(owner: StatusOwner, agent_type: Option<String>) -> Self {
        Self {
            owner,
            agent_type,
            partial: Vec::new(),
            mail: false,
            controls: false,
            opened_with_mail: None,
            waiter: false,
        }
    }

    /// PRD #2662 M4: whether the connection carries an inbox waiter: its
    /// receiver's request that went was one of [`WAITS`].
    pub(crate) fn is_waiter(&self) -> bool {
        self.waiter
    }

    /// Let [`MAIL_COMMANDS`] through too.
    pub(crate) fn mail(mut self) -> Self {
        self.mail = true;
        self
    }

    /// Take `bytes`; `last` when the host half-closed, so an unterminated
    /// last line counts too. Stops at the first refused line.
    pub(crate) fn feed(&mut self, bytes: &[u8], last: bool) -> Filtered {
        self.partial.extend_from_slice(bytes);
        let mut out = Filtered::default();
        loop {
            let line = match self.partial.iter().position(|b| *b == b'\n') {
                Some(at) => {
                    let rest = self.partial.split_off(at + 1);
                    std::mem::replace(&mut self.partial, rest)
                }
                None if last && !self.partial.is_empty() => std::mem::take(&mut self.partial),
                None => {
                    if self.partial.len() > MAX_HOOK_BYTES {
                        tracing::warn!(
                            limit = MAX_HOOK_BYTES,
                            "agent link: refused a hook line longer than the deck reads"
                        );
                        out.refusal = Some(Vec::new());
                    }
                    return out;
                }
            };
            // Review N3: the bound holds for a line whose newline came in the
            // same chunk as its excess, not only for one still waiting for it.
            if line.strip_suffix(b"\n").unwrap_or(&line).len() > MAX_HOOK_BYTES {
                tracing::warn!(
                    limit = MAX_HOOK_BYTES,
                    "agent link: refused a hook line longer than the deck reads"
                );
                out.refusal = Some(Vec::new());
                return out;
            }
            let sorted = if self.controls {
                control_line(&line)
            } else {
                classify_with(
                    &line,
                    &self.owner,
                    self.agent_type.as_deref(),
                    self.mail && self.opened_with_mail.unwrap_or(true),
                )
            };
            match sorted {
                Line::Skip => {}
                Line::Forward(bytes) => {
                    if !self.controls && opens_receiver(&bytes) {
                        self.controls = true;
                        self.waiter = WAITS.iter().any(|wait| message_type_is(&bytes, wait));
                    }
                    if self.opened_with_mail.is_none() {
                        self.opened_with_mail = Some(opens_with_mail(&bytes));
                    }
                    out.forward.extend_from_slice(&bytes)
                }
                Line::Drop(why) => tracing::warn!(
                    refused = %why,
                    "agent link: dropped a status event from an agent in Substrate"
                ),
                Line::Refuse { reply, why } => {
                    tracing::warn!(
                        refused = %why,
                        "agent link: refused a hook message from an agent in Substrate"
                    );
                    out.refusal = Some(reply.unwrap_or_default());
                    return out;
                }
            }
        }
    }
}

/// What becomes of one line of a hook connection.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Line {
    /// Blank.
    Skip,
    /// Goes to the daemon as these bytes, newline-terminated.
    Forward(Vec<u8>),
    /// A status event that does not go; the connection goes on.
    Drop(String),
    /// A message that does not go, and ends the connection; `reply` is the
    /// typed answer the sender reads, when the message parses as one.
    Refuse { reply: Option<Vec<u8>>, why: String },
}

/// Whether the forwarded line `bytes` is a receiver's request, after which
/// its connection carries that receiver's controls.
fn opens_receiver(bytes: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(bytes).is_ok_and(|value| {
        matches!(
            value.get("message_type").and_then(|t| t.as_str()),
            Some("inbox_receipt_wait" | "inbox_wait" | "inbox_receipt_fetch")
        )
    })
}

/// Whether `bytes` are whole lines of a waiter's controls that each only say
/// it holds no message.
fn holds_nothing(bytes: &[u8]) -> bool {
    bytes.ends_with(b"\n")
        && bytes.split(|b| *b == b'\n').all(|line| {
            line.is_empty()
                || serde_json::from_slice::<InboxStreamControl>(line).is_ok_and(|mut control| {
                    control.possess.take().is_some_and(|p| p.held.is_empty())
                        && control == InboxStreamControl::default()
                })
        })
}

/// Whether the line `bytes` is a message of type `kind`.
fn message_type_is(bytes: &[u8], kind: &str) -> bool {
    serde_json::from_slice::<serde_json::Value>(bytes)
        .is_ok_and(|value| value.get("message_type").and_then(|t| t.as_str()) == Some(kind))
}

/// One line of a receiver's controls: forwarded as the control it parses
/// as, and nothing else.
fn control_line(line: &[u8]) -> Line {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Line::Skip;
    }
    let parsed = serde_json::from_slice::<serde_json::Value>(line)
        .ok()
        .filter(|value| value.is_object() && value.get("message_type").is_none())
        .and_then(|value| serde_json::from_value::<InboxStreamControl>(value).ok());
    match parsed.and_then(|control| serde_json::to_vec(&control).ok()) {
        Some(mut bytes) => {
            bytes.push(b'\n');
            Line::Forward(bytes)
        }
        None => Line::Refuse {
            reply: None,
            why: "a receiver's connection carrying something other than its controls".into(),
        },
    }
}

/// Sort one line of a hook connection from an agent on an agent host.
#[cfg(test)]
pub(crate) fn classify_line(line: &[u8], owner: &StatusOwner, agent_type: Option<&str>) -> Line {
    classify_with(line, owner, agent_type, false)
}

/// [`classify_line`], letting [`MAIL_COMMANDS`] through when `mail`.
pub(crate) fn classify_with(
    line: &[u8],
    owner: &StatusOwner,
    agent_type: Option<&str>,
    mail: bool,
) -> Line {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Line::Skip;
    }
    let mut value = match serde_json::from_slice::<serde_json::Value>(line) {
        Ok(serde_json::Value::Object(map)) => map,
        _ => {
            return Line::Refuse {
                reply: None,
                why: "not a JSON object".into(),
            };
        }
    };
    let kind = match value.get("message_type") {
        None => None,
        Some(serde_json::Value::String(kind)) if kind == "question" => None,
        Some(serde_json::Value::String(kind)) => Some(kind.clone()),
        Some(_) => {
            return Line::Refuse {
                reply: None,
                why: "a malformed message_type".into(),
            };
        }
    };
    let Some(kind) = kind else {
        // A status event, or the status a question carries: as in M2.
        let out = super::relayable_as(line, owner, agent_type);
        return match out.refused.into_iter().next() {
            Some(why) if out.lines.is_empty() => Line::Drop(why),
            _ => Line::Forward(out.lines),
        };
    };
    let refuse = |value: &serde_json::Map<String, serde_json::Value>, why: String, text: &str| {
        let reply = serde_json::from_value::<crate::event::DaemonMessage>(
            serde_json::Value::Object(value.clone()),
        )
        .ok()
        .and_then(|message| message.provenance_refusal_reply("refused-from-substrate", text))
        .map(|mut reply| {
            reply.push('\n');
            reply.into_bytes()
        });
        Line::Refuse { reply, why }
    };
    if !COMMANDS.contains(&kind.as_str()) && !(mail && MAIL_COMMANDS.contains(&kind.as_str())) {
        return refuse(
            &value,
            format!("message_type {}", super::short_name(&kind)),
            NOT_FROM_ACTOR,
        );
    }
    // A message speaking for another pane is closed with no answer, as M2
    // closed every message: the sender learns nothing about that pane.
    if let Err(why) = bind_command(&mut value, owner) {
        return Line::Refuse {
            reply: None,
            why: why.to_string(),
        };
    }
    let message = match serde_json::from_value::<crate::event::DaemonMessage>(
        serde_json::Value::Object(value.clone()),
    ) {
        Ok(message) => message,
        Err(_) => {
            return Line::Refuse {
                reply: None,
                why: format!("a malformed {}", super::short_name(&kind)),
            };
        }
    };
    let names_local_path = match &message {
        crate::event::DaemonMessage::Dispatch(signal) => signal.dir.is_some(),
        crate::event::DaemonMessage::ListTargets(request) => request.dir.is_some(),
        _ => false,
    };
    if names_local_path {
        let reply = match &message {
            crate::event::DaemonMessage::ListTargets(_) => {
                serde_json::to_string(&crate::event::ListTargetsResponse {
                    rendered: format!("{LOCAL_PATH_REFUSED}\n"),
                    orchestrations: Vec::new(),
                    error: Some(LOCAL_PATH_REFUSED.to_string()),
                })
                .ok()
            }
            _ => message.provenance_refusal_reply("local-path-from-substrate", LOCAL_PATH_REFUSED),
        };
        return Line::Refuse {
            reply: reply.map(|mut r| {
                r.push('\n');
                r.into_bytes()
            }),
            why: format!("{} naming a folder on the deck's machine", message.verb()),
        };
    }
    match serde_json::to_vec(&serde_json::Value::Object(value)) {
        Ok(mut bytes) => {
            bytes.push(b'\n');
            Line::Forward(bytes)
        }
        Err(_) => Line::Refuse {
            reply: None,
            why: "not serializable".into(),
        },
    }
}

/// Bind a command to `owner`: its pane and hook capability must be the
/// owner's or absent (an absent one becomes the owner's), and an agent it
/// names must be the owner's.
fn bind_command(
    value: &mut serde_json::Map<String, serde_json::Value>,
    owner: &StatusOwner,
) -> Result<(), &'static str> {
    let Some(pane) = owner.pane_id.as_ref() else {
        return Err("no pane to bind it to");
    };
    for (field, want, refusal) in [
        ("pane_id", Some(pane), "a message for another pane"),
        (
            "token",
            owner.token.as_ref(),
            "a message with another capability",
        ),
    ] {
        match (value.get(field), want) {
            (None | Some(serde_json::Value::Null), Some(want)) => {
                value.insert(field.to_string(), serde_json::Value::String(want.clone()));
            }
            (None | Some(serde_json::Value::Null), None) => {}
            (Some(serde_json::Value::String(have)), Some(want))
                if crate::agent_link::keys_match(have, want) => {}
            _ => return Err(refusal),
        }
    }
    match value.get("agent_id") {
        None | Some(serde_json::Value::Null) => Ok(()),
        Some(serde_json::Value::String(have)) if owner.agent_id.as_deref() == Some(have) => Ok(()),
        Some(_) => Err("a message for another agent"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn owner() -> StatusOwner {
        StatusOwner {
            pane_id: Some("p".into()),
            agent_id: Some("a".into()),
            token: Some("t".into()),
        }
    }

    fn forwarded(line: &Line) -> serde_json::Value {
        let Line::Forward(bytes) = line else {
            panic!("not forwarded: {line:?}");
        };
        serde_json::from_slice(bytes).unwrap()
    }

    fn list_targets(extra: serde_json::Value) -> Vec<u8> {
        let mut line = serde_json::json!({"message_type": "list_targets"});
        for (k, v) in extra.as_object().unwrap() {
            line[k] = v.clone();
        }
        serde_json::to_vec(&line).unwrap()
    }

    /// Scenario: Classify hook lines an agent in an actor sends. A command
    /// with no pane or capability gets the link's; one naming another pane,
    /// another capability or another agent is refused with no answer; a
    /// `--dir` request is refused with a typed answer; a message off the
    /// command list is refused; and a status line is relayed as in M2.
    #[test]
    fn a_command_line_is_bound_to_the_links_own_pane() {
        let owner = owner();
        let bare = classify_line(&list_targets(serde_json::json!({})), &owner, None);
        let bound = forwarded(&bare);
        assert_eq!(bound["pane_id"], "p");
        assert_eq!(bound["token"], "t");
        let own = classify_line(
            &list_targets(serde_json::json!({"pane_id": "p", "token": "t"})),
            &owner,
            None,
        );
        forwarded(&own);
        for foreign in [
            serde_json::json!({"pane_id": "q"}),
            serde_json::json!({"token": "other"}),
            serde_json::json!({"agent_id": "b"}),
            serde_json::json!({"pane_id": 7}),
        ] {
            assert!(
                matches!(
                    classify_line(&list_targets(foreign.clone()), &owner, None),
                    Line::Refuse { reply: None, .. }
                ),
                "{foreign}"
            );
        }
        let Line::Refuse {
            reply: Some(reply), ..
        } = classify_line(
            &list_targets(serde_json::json!({"dir": "/home/someone/repo"})),
            &owner,
            None,
        )
        else {
            panic!("a --dir request is refused with an answer");
        };
        let reply: crate::event::ListTargetsResponse = serde_json::from_slice(&reply).unwrap();
        assert_eq!(reply.error.as_deref(), Some(LOCAL_PATH_REFUSED));
        assert!(reply.rendered.contains("Substrate"));
        assert!(matches!(
            classify_line(
                br#"{"message_type":"inbox_announce","pane_id":"p"}"#,
                &owner,
                None
            ),
            Line::Refuse { .. }
        ));
        assert!(matches!(
            classify_line(b"not json", &owner, None),
            Line::Refuse { reply: None, .. }
        ));
        assert_eq!(classify_line(b"  ", &owner, None), Line::Skip);
        let status = br#"{"session_id":"s","agent_type":"claude_code","event_type":"thinking","timestamp":"2026-12-08T00:00:00Z"}"#;
        assert_eq!(
            forwarded(&classify_line(status, &owner, None))["pane_id"],
            "p"
        );
    }

    /// Scenario: An orchestrator in Substrate gives a worker an addendum,
    /// lists and closes its on-demand instances, and sends its Brief. Each
    /// message goes to the deck bound to the orchestrator's own pane.
    #[test]
    fn an_orchestrators_addendum_and_instance_commands_go_to_the_deck() {
        for message in [
            serde_json::json!({"message_type": "delegate_addendum", "task": "more", "to": ["worker"]}),
            serde_json::json!({"message_type": "instance", "action": "list"}),
            serde_json::json!({"message_type": "instance", "action": "close", "name": "worker-1", "agent_id": "a"}),
            serde_json::json!({"message_type": "fleet_view_send", "fleet_view": "[]"}),
        ] {
            let mut message = message;
            message["timestamp"] = serde_json::json!("2026-12-08T00:00:00Z");
            let line = serde_json::to_vec(&message).unwrap();
            let sent = forwarded(&classify_line(&line, &owner(), None));
            assert_eq!(
                (&sent["pane_id"], &sent["token"]),
                (&"p".into(), &"t".into())
            );
        }
    }

    /// Scenario: Feed a hook connection's bytes in pieces: lines split across
    /// chunks go whole, an unterminated last line counts at the half-close,
    /// and after a refused line nothing more goes.
    #[test]
    fn the_filter_reads_lines_across_chunks_and_stops_at_a_refusal() {
        let mut filter = LineFilter::new(owner(), None);
        let line = list_targets(serde_json::json!({}));
        let (a, b) = line.split_at(10);
        assert_eq!(filter.feed(a, false), Filtered::default());
        let out = filter.feed(b, true);
        assert!(out.refusal.is_none());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out.forward).unwrap()["pane_id"],
            "p"
        );
        let mut filter = LineFilter::new(owner(), None);
        let mut input = b"not json\n".to_vec();
        input.extend_from_slice(&line);
        input.push(b'\n');
        let out = filter.feed(&input, false);
        assert!(out.forward.is_empty());
        assert_eq!(out.refusal, Some(Vec::new()));
    }

    /// `substrate/mail/005`: a mail verb goes only as the first line of its
    /// hook connection, the one the relay sends the host's word on who opened
    /// it before (review S4).
    ///
    /// Scenario: Feed a mail-capable hook connection two mail verbs, the second after the first as a one-shot fetch sends them, and another connection a status line followed by a mail verb. Both mail verbs on the first go to the daemon; on the second the status line goes, and the mail verb is refused and ends the connection, so it never reaches the daemon without the host's word on who sent it.
    #[spec("substrate/mail/005")]
    #[test]
    fn mail_005_a_mail_verb_goes_only_on_a_connection_a_mail_verb_opened() {
        let mail = br#"{"message_type":"inbox_list"}"#;
        let mut filter = LineFilter::new(owner(), None).mail();
        let mut input = mail.to_vec();
        input.push(b'\n');
        input.extend_from_slice(mail);
        input.push(b'\n');
        let out = filter.feed(&input, false);
        assert!(out.refusal.is_none(), "{out:?}");
        assert!(
            opens_with_mail(&out.forward),
            "the first-line mail verb goes"
        );
        assert_eq!(
            String::from_utf8_lossy(&out.forward).lines().count(),
            2,
            "a mail verb after the first goes too: {out:?}"
        );

        let status = br#"{"session_id":"s","agent_type":"claude_code","event_type":"thinking","timestamp":"2026-12-08T00:00:00Z"}"#;
        let mut filter = LineFilter::new(owner(), None).mail();
        let mut input = status.to_vec();
        input.push(b'\n');
        input.extend_from_slice(mail);
        input.push(b'\n');
        let out = filter.feed(&input, false);
        assert!(
            out.refusal.is_some(),
            "a later mail verb is refused: {out:?}"
        );
        let forwarded = String::from_utf8(out.forward).unwrap();
        assert_eq!(forwarded.lines().count(), 1, "{forwarded}");
        assert!(!forwarded.contains("inbox_list"), "{forwarded}");
    }

    /// Scenario: From an agent in Substrate, open the connection OpenCode's plugin and Pi's extension keep to the deck for the agent's mail. The deck lets it through as the agent's own waiter, and then the plugin's controls on it, but no other message.
    #[spec("substrate/mail/022")]
    #[test]
    fn mail_022_a_plugins_mail_stream_goes_and_then_only_its_controls() {
        let wait = br#"{"message_type":"inbox_wait","mode":"stream","component":"pi_extension"}"#;
        let mut filter = LineFilter::new(owner(), None).mail();
        let mut input = wait.to_vec();
        input.extend_from_slice(b"\n{\"possess\":{\"seq\":1,\"seen\":1,\"held\":[]}}\n");
        let out = filter.feed(&input, false);
        assert!(out.refusal.is_none(), "{out:?}");
        assert!(opens_with_mail(&out.forward), "with who opened it");
        assert_eq!(String::from_utf8_lossy(&out.forward).lines().count(), 2);
        assert!(filter.is_waiter());
        let out = filter.feed(b"{\"message_type\":\"inbox_list\"}\n", false);
        assert!(out.refusal.is_some(), "{out:?}");
    }

    /// Scenario: From an agent in Substrate, say that its own plugin or hook is about to take its messages, as each does when it starts. The deck hears it, with who said it.
    #[spec("substrate/mail/023")]
    #[test]
    fn mail_023_an_agents_announcement_of_its_receiver_goes() {
        let announce = br#"{"message_type":"inbox_announce","component":"opencode_plugin","wake":"native","pid":12}"#;
        let mut filter = LineFilter::new(owner(), None).mail();
        let out = filter.feed(announce, true);
        assert!(out.refusal.is_none(), "{out:?}");
        assert!(opens_with_mail(&out.forward), "with who said it");
    }

    /// `substrate/commands/003`: a hook line longer than the deck reads is
    /// refused whether or not its newline came in the same chunk (review N3).
    ///
    /// Scenario: Feed a hook connection a line just under the deck's hook limit without its newline, then a chunk that ends the line with a newline and takes it past the limit. The line is refused and nothing is forwarded; a line of exactly the limit still goes.
    #[spec("substrate/commands/003")]
    #[test]
    fn commands_003_an_over_long_line_is_refused_when_its_newline_arrives() {
        let mut filter = LineFilter::new(owner(), None);
        let head = vec![b' '; MAX_HOOK_BYTES - 10];
        assert_eq!(filter.feed(&head, false), Filtered::default());
        let mut tail = vec![b' '; 100];
        tail.push(b'\n');
        let out = filter.feed(&tail, false);
        assert!(out.forward.is_empty());
        assert_eq!(out.refusal, Some(Vec::new()), "the long line is refused");

        let mut filter = LineFilter::new(owner(), None);
        let mut exact = vec![b' '; MAX_HOOK_BYTES];
        exact.push(b'\n');
        let out = filter.feed(&exact, false);
        assert!(out.refusal.is_none(), "a line at the limit is read");
    }

    /// Scenario: Work out which processes a waiter's connection vouches for from the host's word on who opened it. They are the opener and its ancestors below the agent; an opener that does not descend from the agent, or a host that names no agent, vouches for nothing.
    #[test]
    fn a_waiter_vouches_for_itself_and_its_ancestors_below_the_agent() {
        use crate::agent_link::frame::PeerProc;
        let chain = |pids: &[(u32, u32)]| {
            pids.iter()
                .map(|&(pid, ppid)| PeerProc {
                    pid,
                    ppid,
                    exe: None,
                    start_ticks: Some(u64::from(pid) * 10),
                    opencode_server: false,
                })
                .collect::<Vec<_>>()
        };
        let peer = RemotePeer {
            root: Some(10),
            chain: chain(&[(61, 60), (60, 10), (10, 1)]),
            nested: None,
        };
        let waiter = deck_waiter(&peer).expect("a waiter under the agent");
        assert_eq!(waiter.pids().collect::<Vec<_>>(), vec![61, 60]);
        let foreign = RemotePeer {
            root: Some(10),
            chain: chain(&[(61, 60), (60, 1)]),
            nested: None,
        };
        assert!(deck_waiter(&foreign).is_none());
        let unnamed = RemotePeer {
            root: None,
            chain: chain(&[(61, 60), (60, 10)]),
            nested: None,
        };
        assert!(deck_waiter(&unnamed).is_none());
    }

    /// Scenario: Read the daemon's answers on a waiter's connection, in pieces, for the registration that admits it. A registration admits it, after an earlier answer or a keepalive too; a refusal, a supersession, an answer too long or too many lines without one never do.
    #[test]
    fn a_waiter_is_admitted_only_by_its_registration() {
        let registered =
            b"{\"registered\":{\"rx\":1,\"slot\":\"claude_waiter\",\"keepalive_ms\":30000}}\n";
        let mut scan = Admission::default();
        assert_eq!(scan.feed(&registered[..10]), Admitted::Undecided);
        assert_eq!(scan.feed(&registered[10..]), Admitted::Yes);
        let mut scan = Admission::default();
        assert_eq!(scan.feed(b"{\"keepalive\":true}\n"), Admitted::Undecided);
        assert_eq!(scan.feed(registered), Admitted::Yes);
        let mut scan = Admission::default();
        assert_eq!(
            scan.feed(b"{\"refused\":\"unattested\",\"error\":\"no\"}\n"),
            Admitted::No
        );
        let mut scan = Admission::default();
        assert_eq!(scan.feed(b"{\"superseded\":true}\n"), Admitted::No);
        let mut scan = Admission::default();
        assert_eq!(scan.feed(&vec![b'x'; ADMISSION_BYTES + 1]), Admitted::No);
        let mut scan = Admission::default();
        assert_eq!(scan.feed(&b"{}\n".repeat(ADMISSION_LINES)), Admitted::No);
    }
}
