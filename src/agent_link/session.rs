//! PRD #2662 M2: the part of a link connection both ends run once the
//! greeting is done — replay, then pump.
//!
//! Each end owns a [`LinkEnd`] that outlives any one connection: its
//! outbound [`OutLog`] and the newest inbound `seq` it applied. [`pump`]
//! drives one connection over it:
//!
//! - it first sends every kept entry numbered after the peer's `applied`
//!   (the replay), then every entry pushed while the connection lives;
//! - it applies each inbound sequenced frame at most once ([`Applied`]),
//!   handing it to the end's consumer, and acknowledges cumulatively at most
//!   every [`ACK_EVERY`] or [`ACK_BYTES`];
//! - an inbound [`Frame::Ack`] trims the outbound log;
//! - unsequenced frames (resize, hook replies, process lists) go out from a
//!   control queue the end keeps across connections, and come in to the
//!   consumer as they are;
//! - the host's count of keystrokes it is done with ([`Frame::InputDone`])
//!   goes out whenever it grows and at the start of every connection, and
//!   comes in to [`LinkEnd::peer_input_done`], where the daemon's writer
//!   waits for room ([`LinkEnd::wait_peer_input_done`]); how many of them
//!   were discarded with a generation that ended rather than written
//!   ([`Frame::InputDiscarded`]) goes out ahead of it;
//! - the end that pings ([`PumpOptions::ping_every`]) gives up on a peer
//!   that misses [`MISSED_PONGS`] pongs in a row;
//! - every write — a frame, an ack, a ping, a greeting — must make progress
//!   at least every [`WRITE_LIMIT`] (bytes reaching the stream, counted by
//!   [`super::transport::Metered`]), so a peer that keeps the connection open but stops
//!   draining it ends the connection (and the next one replays) instead of
//!   holding the writer, and the heartbeat with it, forever, while a large
//!   frame on a slow link that is still moving is not cut off.
//!
//! A connection ending loses nothing: the next one replays. Applying an
//! inbound frame and recording it as applied happen with no `.await`
//! between them, so even a pump future dropped mid-flight never applies a
//! frame without recording it, or records one it did not hand over.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, mpsc};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::frame::{Frame, Sequenced};
use super::log::{Applied, Bound, LogFull, OutLog};
use super::transport::LinkSocket;

/// The longest an applied frame goes unacknowledged.
pub const ACK_EVERY: Duration = Duration::from_millis(50);

/// Acknowledge at once after this many applied bytes.
pub const ACK_BYTES: usize = 64 << 10;

/// The pinging end gives up after this many missed pongs in a row.
pub const MISSED_PONGS: u32 = 3;

/// What the daemon pings the host at.
pub const PING_EVERY: Duration = Duration::from_secs(10);

/// How long a write may go without any of its bytes reaching the stream
/// before the connection is given up: as long as the pinging end waits for
/// its missed pongs. Progress renews it, so a frame of any legal size
/// finishes on a link that keeps moving.
pub const WRITE_LIMIT: Duration = Duration::from_secs(30);

/// How often a write in progress looks at whether it moved.
const WRITE_CHECK: Duration = Duration::from_secs(1);

/// How many applied frames wait for an end's consumer at most. Past it the
/// pump stops reading the connection until the consumer catches up, so a
/// peer that sends faster than the consumer applies is held back by the
/// transport instead of growing this end's memory: one link frame is at most
/// [`super::frame::MAX_FRAME_BYTES`], so the queue holds at most this many.
pub const DELIVER_QUEUE: usize = 16;

/// How many unsequenced frames (resizes, hook replies, process lists) wait
/// for a connection at most. [`LinkEnd::control`] drops one past it, and
/// says so; [`LinkEnd::control_wait`] waits for room.
pub const CONTROL_QUEUE: usize = 256;

/// The queue an end's consumer reads what the pump applied from.
pub fn deliver_queue() -> (mpsc::Sender<Inbound>, mpsc::Receiver<Inbound>) {
    mpsc::channel(DELIVER_QUEUE)
}

/// One end of a link, kept across connections.
/// [`LinkEnd::peer_input_through`]: what became of keystrokes up to a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerInput {
    /// The peer wrote them all to the agent's terminal.
    Written,
    /// Not all reported done yet.
    Pending,
    /// The peer discarded keystrokes since the mark, with a generation that
    /// ended: these may be among them.
    Discarded,
}

#[derive(Debug)]
pub struct LinkEnd {
    out: std::sync::Mutex<OutLog>,
    pushed: Notify,
    /// Notified each time the peer acknowledges entries, which frees room
    /// in the outbound log ([`Self::push_waiting`]).
    acked: Notify,
    applied: AtomicU64,
    control_tx: mpsc::Sender<Frame>,
    control_rx: tokio::sync::Mutex<mpsc::Receiver<Frame>>,
    /// The peer's keystroke bytes this end admitted (the host's count),
    /// since it started (PRD #2662 M9a).
    input_admitted: AtomicU64,
    /// The peer's keystrokes this end is done with (the host's count).
    input_done: AtomicU64,
    /// How many of [`Self::input_done`] were discarded, not written.
    input_discarded: AtomicU64,
    input_done_grew: Notify,
    /// The discard count the peer reported ([`Frame::InputDiscarded`]).
    peer_input_discarded: AtomicU64,
    /// The count the peer reported of this end's keystrokes (the daemon's
    /// view of the host's), and how many times its waiters were woken to
    /// look again ([`Self::wake_input_waiters`]); and the waiters.
    peer_input_done: std::sync::Mutex<(u64, u64)>,
    peer_input_done_grew: std::sync::Condvar,
}

impl LinkEnd {
    pub fn new(bound: Bound) -> Self {
        let (control_tx, control_rx) = mpsc::channel(CONTROL_QUEUE);
        Self {
            out: std::sync::Mutex::new(OutLog::new(bound)),
            pushed: Notify::new(),
            acked: Notify::new(),
            applied: AtomicU64::new(0),
            control_tx,
            control_rx: tokio::sync::Mutex::new(control_rx),
            input_admitted: AtomicU64::new(0),
            input_done: AtomicU64::new(0),
            input_discarded: AtomicU64::new(0),
            input_done_grew: Notify::new(),
            peer_input_discarded: AtomicU64::new(0),
            peer_input_done: std::sync::Mutex::new((0, 0)),
            peer_input_done_grew: std::sync::Condvar::new(),
        }
    }

    /// Count `bytes` more of the peer's keystrokes as done with (written to
    /// the agent's terminal, or discarded with its generation): the pump
    /// tells the peer.
    pub fn add_input_done(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.input_done.fetch_add(bytes, Ordering::SeqCst);
        self.input_done_grew.notify_one();
    }

    /// Count `bytes` more of the peer's keystrokes as discarded with a
    /// generation that ended, unwritten: done with, like
    /// [`Self::add_input_done`], and told apart from written ones (review
    /// Q8).
    pub fn discard_input(&self, bytes: u64) {
        if bytes == 0 {
            return;
        }
        // Before the done count, so a done count that covers them is never
        // read without them ([`pump`] reads the two the other way round).
        self.input_discarded.fetch_add(bytes, Ordering::SeqCst);
        self.add_input_done(bytes);
    }

    /// How many of [`Self::input_done`] were discarded, not written.
    pub fn input_discarded(&self) -> u64 {
        self.input_discarded.load(Ordering::SeqCst)
    }

    /// What became of this end's keystrokes up to `sent`, read against
    /// `discarded_at_mark`, the peer's discard count when they were sent
    /// ([`Self::peer_input_discarded`]): written once the peer's done count
    /// covers them and nothing was discarded since (review Q8).
    pub fn peer_input_through(&self, sent: u64, discarded_at_mark: u64) -> PeerInput {
        // The done count first: the peer sends a discard ahead of the done
        // count that covers it, so one read after it holds that discard.
        let done = self.peer_input_done();
        if self.peer_input_discarded() > discarded_at_mark {
            PeerInput::Discarded
        } else if done >= sent {
            PeerInput::Written
        } else {
            PeerInput::Pending
        }
    }

    /// How many of this end's keystroke bytes the peer reported discarded.
    pub fn peer_input_discarded(&self) -> u64 {
        self.peer_input_discarded.load(Ordering::SeqCst)
    }

    /// PRD #2662 M9a: this end's counts of the peer's keystrokes, for a
    /// new daemon process adopting the host ([`super::frame::Hello::input`]).
    pub fn input_counts(&self) -> super::frame::HostInput {
        // Discards before done, and done before admitted: each read covers
        // the one after it.
        let discarded = self.input_discarded();
        let done = self.input_done();
        let admitted = self.input_admitted.load(Ordering::SeqCst).max(done);
        super::frame::HostInput {
            admitted,
            done,
            discarded,
        }
    }

    /// PRD #2662 M9a: a new daemon process adopting the host continues from
    /// where the one before it left the link: this end's log is numbered on
    /// from `in_applied`, and the host's keystroke counts are taken as the
    /// peer's. What it admitted is this end's to count as sent.
    pub fn adopt_peer(&self, in_applied: u64, input: super::frame::HostInput) {
        self.lock_out().continue_after(in_applied);
        self.peer_input_discarded
            .fetch_max(input.discarded, Ordering::SeqCst);
        self.note_peer_input_done(input.done);
    }

    /// PRD #2662 M9a: drop the logical connections' frames waiting for a
    /// daemon that is gone ([`super::log::OutLog::drop_conn_entries`]).
    pub fn drop_conn_frames(&self) -> usize {
        let dropped = self.lock_out().drop_conn_entries();
        self.acked.notify_waiters();
        dropped
    }

    /// How many of the peer's keystroke bytes this end is done with.
    pub fn input_done(&self) -> u64 {
        self.input_done.load(Ordering::SeqCst)
    }

    /// How many of this end's keystroke bytes the peer reported done.
    pub fn peer_input_done(&self) -> u64 {
        self.peer_input_done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
    }

    fn note_peer_input_done(&self, done: u64) {
        let mut seen = self
            .peer_input_done
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if done > seen.0 {
            seen.0 = done;
            self.peer_input_done_grew.notify_all();
        }
    }

    /// Block until the peer reports more than `past` done, or `timeout`
    /// passes, or [`Self::wake_input_waiters`] is called; what it reports
    /// then.
    pub fn wait_peer_input_done(&self, past: u64, timeout: Duration) -> u64 {
        let seen = self
            .peer_input_done
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let woken = seen.1;
        let (seen, _) = self
            .peer_input_done_grew
            .wait_timeout_while(seen, timeout, |seen| seen.0 <= past && seen.1 == woken)
            .unwrap_or_else(|e| e.into_inner());
        seen.0
    }

    /// Wake every writer waiting in [`Self::wait_peer_input_done`] at once,
    /// to look again at why it waits (its generation exited, the session
    /// ended, the host's link version changed).
    /// PRD #2662 M9a: whether frames this end sent wait for the peer's
    /// acknowledgement.
    pub fn out_pending(&self) -> bool {
        self.lock_out().pending()
    }

    pub fn wake_input_waiters(&self) {
        let mut seen = self
            .peer_input_done
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        seen.1 = seen.1.wrapping_add(1);
        self.peer_input_done_grew.notify_all();
    }

    /// Append a sequenced frame to the outbound log; the live connection,
    /// or the next one, sends it.
    pub fn push(&self, body: Sequenced) -> Result<u64, LogFull> {
        let seq = self.lock_out().push(body)?;
        self.pushed.notify_one();
        Ok(seq)
    }

    /// [`Self::push`], waiting for room while the log refuses the entry
    /// (the daemon's bound, [`crate::agent_link::log::Bound::Refuse`]),
    /// until `deadline`. `None` when the deadline passes first.
    pub async fn push_waiting(
        &self,
        body: Sequenced,
        deadline: tokio::time::Instant,
    ) -> Option<u64> {
        loop {
            let acked = self.acked.notified();
            tokio::pin!(acked);
            acked.as_mut().enable();
            {
                let mut out = self.lock_out();
                if out.fits(&body) {
                    let seq = out.push(body).expect("checked that it fits");
                    drop(out);
                    self.pushed.notify_one();
                    return Some(seq);
                }
            }
            if tokio::time::timeout_at(deadline, acked).await.is_err() {
                return None;
            }
        }
    }

    /// Wait until the outbound log's logical connection entries weigh at
    /// most `limit`, or until `deadline`, or until `give_up` holds, which is
    /// read again on each acknowledgement and each
    /// [`Self::wake_conn_waiters`]; whether they do.
    pub async fn wait_conn_room(
        &self,
        limit: usize,
        deadline: tokio::time::Instant,
        give_up: impl Fn() -> bool,
    ) -> bool {
        loop {
            let acked = self.acked.notified();
            tokio::pin!(acked);
            acked.as_mut().enable();
            if self.lock_out().conn_bytes() <= limit {
                return true;
            }
            if give_up() {
                return false;
            }
            if tokio::time::timeout_at(deadline, acked).await.is_err() {
                return false;
            }
        }
    }

    /// Wake every task waiting in [`Self::wait_conn_room`] (and
    /// [`Self::push_waiting`]) to look again at whether it still waits: the
    /// host's daemon detached (review N-R3-1).
    pub fn wake_conn_waiters(&self) {
        self.acked.notify_waiters();
    }

    fn note_acked(&self, seq: u64) {
        self.lock_out().ack(seq);
        self.acked.notify_waiters();
    }

    /// Queue an unsequenced frame for the live connection, or the next one.
    /// Past [`CONTROL_QUEUE`] waiting frames it is dropped, with a warning:
    /// what goes this way is either repeated (a resize) or answered again
    /// (a process list).
    pub fn control(&self, frame: Frame) {
        if let Err(mpsc::error::TrySendError::Full(frame)) = self.control_tx.try_send(frame) {
            tracing::warn!(
                frame = frame_name(&frame),
                queued = CONTROL_QUEUE,
                "agent link: the control queue is full; dropped a frame"
            );
        }
    }

    /// [`Self::control`], waiting for room instead of dropping: for a frame
    /// that is part of a longer answer (a hook reply's chunks), so a flood
    /// slows its producer down rather than losing the middle of an answer.
    pub async fn control_wait(&self, frame: Frame) {
        let _ = self.control_tx.send(frame).await;
    }

    /// Test seam: the peer acknowledged everything up to `seq`. Its callers
    /// (`agent_host`, `remote_pty`) are Unix only.
    #[cfg(all(test, unix))]
    pub(crate) fn ack_for_test(&self, seq: u64) {
        self.note_acked(seq);
    }

    /// Test seam: the queue [`Self::control`] fills (Unix only, as above).
    #[cfg(all(test, unix))]
    pub(crate) fn control_rx_for_test(&self) -> &tokio::sync::Mutex<mpsc::Receiver<Frame>> {
        &self.control_rx
    }

    /// The newest inbound `seq` applied.
    pub fn applied(&self) -> u64 {
        self.applied.load(Ordering::SeqCst)
    }

    /// The outbound log's oldest kept and newest assigned `seq`.
    pub fn out_range(&self) -> (u64, u64) {
        let out = self.lock_out();
        (out.head(), out.tail())
    }

    /// Run `f` over the outbound log.
    pub fn with_out<T>(&self, f: impl FnOnce(&OutLog) -> T) -> T {
        f(&self.lock_out())
    }

    fn lock_out(&self) -> std::sync::MutexGuard<'_, OutLog> {
        self.out.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A frame's kind, for a log line that must not carry its contents.
fn frame_name(frame: &Frame) -> &'static str {
    match frame {
        Frame::Resize { .. } => "resize",
        Frame::HookReply { .. } => "hook_reply",
        Frame::Procs { .. } => "procs",
        Frame::ProcsReply(_) => "procs_reply",
        Frame::InputDone(_) => "input_done",
        Frame::InputDiscarded(_) => "input_discarded",
        Frame::Mode(_) => "mode",
        Frame::ModeReply(_) => "mode_reply",
        Frame::RingKeys { .. } => "ring_keys",
        Frame::RingKeysReply(_) => "ring_keys_reply",
        _ => "other",
    }
}

/// A frame the pump hands to its end's consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inbound {
    /// A sequenced frame, applied once, in order.
    Seq(Sequenced),
    /// Any unsequenced frame but an ack.
    Control(Frame),
}

/// How [`pump`] runs.
#[derive(Debug, Clone, Copy)]
pub struct PumpOptions {
    /// Ping the peer this often, and give up after [`MISSED_PONGS`]
    /// unanswered; `None` only answers pings.
    pub ping_every: Option<Duration>,
}

/// Why a connection ended.
#[derive(Debug)]
pub enum PumpEnd {
    /// The peer closed, or the stream ended.
    Closed,
    /// Reading or writing failed.
    Io(String),
    /// The peer stopped answering pings.
    Unresponsive,
    /// A write made no progress for [`WRITE_LIMIT`].
    Stalled,
    /// The peer broke the protocol, or sent an error.
    Protocol(String),
    /// The consumer went away: the end is shutting down.
    ConsumerGone,
}

/// Send one frame.
pub async fn send<S>(ws: &mut LinkSocket<S>, frame: &Frame) -> Result<(), PumpEnd>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let written = ws.get_ref().written();
    bounded_send(ws, Message::Binary(frame.encode().into()), &written).await
}

/// Send `message` on `sink`, giving up once `written` (the stream's count
/// of bytes written) has not moved for [`WRITE_LIMIT`].
async fn bounded_send<K>(
    sink: &mut K,
    message: Message,
    written: &std::sync::atomic::AtomicU64,
) -> Result<(), PumpEnd>
where
    K: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let sending = sink.send(message);
    tokio::pin!(sending);
    let mut seen = written.load(Ordering::SeqCst);
    let mut moved_at = tokio::time::Instant::now();
    let mut check = tokio::time::interval(WRITE_CHECK);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            sent = &mut sending => return sent.map_err(|e| PumpEnd::Io(e.to_string())),
            _ = check.tick() => {
                let now = written.load(Ordering::SeqCst);
                if now != seen {
                    seen = now;
                    moved_at = tokio::time::Instant::now();
                } else if moved_at.elapsed() >= WRITE_LIMIT {
                    return Err(PumpEnd::Stalled);
                }
            }
        }
    }
}

/// Read the next frame, skipping pings, pongs and dropped optional frames.
pub async fn recv<S>(ws: &mut WebSocketStream<S>) -> Result<Frame, PumpEnd>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        match ws.next().await {
            None => return Err(PumpEnd::Closed),
            Some(Err(e)) => return Err(PumpEnd::Io(e.to_string())),
            Some(Ok(Message::Binary(bytes))) => match Frame::decode(&bytes) {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => continue,
                Err(e) => return Err(PumpEnd::Protocol(e.to_string())),
            },
            Some(Ok(Message::Close(_))) => return Err(PumpEnd::Closed),
            Some(Ok(Message::Text(_))) => {
                return Err(PumpEnd::Protocol("text message on the link".into()));
            }
            Some(Ok(_)) => continue,
        }
    }
}

/// Drive one connection over `end` until it ends: replay what `end` kept
/// past `peer_applied`, then pump both ways. Reading and writing run
/// concurrently, so two ends each sending a long backlog never wait on each
/// other's reads.
pub async fn pump<S>(
    ws: LinkSocket<S>,
    end: &Arc<LinkEnd>,
    peer_applied: u64,
    deliver: &mpsc::Sender<Inbound>,
    options: PumpOptions,
) -> PumpEnd
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    // Whatever the peer applied, it no longer needs.
    end.note_acked(peer_applied);
    let mut control = end.control_rx.lock().await;
    let written = ws.get_ref().written();
    let (mut sink, mut stream) = ws.split();
    let missed_pongs = std::sync::atomic::AtomicU32::new(0);
    // Set while the reader waits for room in `deliver`: it reads nothing
    // then, pongs included, so the pings it does not read the answers to
    // are not counted against the peer.
    let parked = std::sync::atomic::AtomicBool::new(false);
    let ack_now = Notify::new();

    let reader = async {
        let mut unacked_bytes = 0usize;
        loop {
            let message = match stream.next().await {
                None => return PumpEnd::Closed,
                Some(Err(e)) => return PumpEnd::Io(e.to_string()),
                Some(Ok(message)) => message,
            };
            let bytes = match message {
                Message::Binary(bytes) => bytes,
                Message::Pong(_) => {
                    missed_pongs.store(0, Ordering::SeqCst);
                    continue;
                }
                Message::Close(_) => return PumpEnd::Closed,
                Message::Text(_) => return PumpEnd::Protocol("text message on the link".into()),
                _ => continue,
            };
            let frame = match Frame::decode(&bytes) {
                Ok(Some(frame)) => frame,
                Ok(None) => continue,
                Err(e) => return PumpEnd::Protocol(e.to_string()),
            };
            match frame {
                Frame::Seq(seq, body) => {
                    let weight = body.weight();
                    // Room for the frame first, waiting while the consumer
                    // is behind; then no `.await` between the check, the
                    // hand-over and the record: see the module docs.
                    let Ok(room) = parked_while(&parked, deliver.reserve()).await else {
                        return PumpEnd::ConsumerGone;
                    };
                    let mut applied = Applied(end.applied());
                    if applied.admit(seq) {
                        if let Sequenced::In(bytes) = &body {
                            end.input_admitted
                                .fetch_add(bytes.len() as u64, Ordering::SeqCst);
                        }
                        room.send(Inbound::Seq(body));
                        end.applied.store(applied.0, Ordering::SeqCst);
                        unacked_bytes += weight;
                        if unacked_bytes >= ACK_BYTES {
                            unacked_bytes = 0;
                            ack_now.notify_one();
                        }
                    }
                }
                Frame::Ack(seq) => end.note_acked(seq),
                Frame::InputDone(done) => end.note_peer_input_done(done),
                Frame::InputDiscarded(discarded) => {
                    end.peer_input_discarded
                        .fetch_max(discarded, Ordering::SeqCst);
                }
                Frame::Error(error) => {
                    let why = format!("{}: {}", error.code, error.message);
                    let _ =
                        parked_while(&parked, deliver.send(Inbound::Control(Frame::Error(error))))
                            .await;
                    return PumpEnd::Protocol(why);
                }
                Frame::Hello(_) | Frame::Attach(_) => {
                    return PumpEnd::Protocol("a second greeting on one connection".into());
                }
                other => {
                    if parked_while(&parked, deliver.send(Inbound::Control(other)))
                        .await
                        .is_err()
                    {
                        return PumpEnd::ConsumerGone;
                    }
                }
            }
        }
    };

    let writer = async {
        let mut sent = peer_applied;
        let mut acked_sent = end.applied();
        // What this connection told the peer of the keystrokes this end is
        // done with: nothing yet, so a count above zero goes out first.
        let mut input_done_sent = 0u64;
        let mut input_discarded_sent = 0u64;
        let mut ack_tick = tokio::time::interval(ACK_EVERY);
        ack_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ping_tick =
            tokio::time::interval(options.ping_every.unwrap_or(Duration::from_secs(3600)));
        ping_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_tick.tick().await;
        // Tell the peer where this end stands, so its log can shrink at once.
        if let Err(end) = send_on(&mut sink, &written, &Frame::Ack(acked_sent)).await {
            return end;
        }
        loop {
            // The done count before the discard count, and the discard count
            // sent first: a done count that covers a discard then reaches
            // the peer after it (review Q8).
            let input_done = end.input_done();
            let input_discarded = end.input_discarded();
            if input_discarded > input_discarded_sent {
                input_discarded_sent = input_discarded;
                if let Err(end) =
                    send_on(&mut sink, &written, &Frame::InputDiscarded(input_discarded)).await
                {
                    return end;
                }
            }
            if input_done > input_done_sent {
                input_done_sent = input_done;
                if let Err(end) = send_on(&mut sink, &written, &Frame::InputDone(input_done)).await
                {
                    return end;
                }
            }
            // Everything the log holds past what this connection sent.
            let pending: Vec<(u64, Sequenced)> = end.lock_out().after(sent).cloned().collect();
            for (seq, body) in pending {
                if let Err(end) = send_on(&mut sink, &written, &Frame::Seq(seq, body)).await {
                    return end;
                }
                sent = seq;
            }
            let mut ack = false;
            tokio::select! {
                () = end.pushed.notified() => {}
                // Looked at on every turn (the ack tick bounds the wait), so
                // a wake taken by a connection being replaced is not lost.
                () = end.input_done_grew.notified() => {}
                queued = control.recv() => {
                    let Some(frame) = queued else {
                        return PumpEnd::ConsumerGone;
                    };
                    if let Err(end) = send_on(&mut sink, &written, &frame).await {
                        return end;
                    }
                }
                () = ack_now.notified() => ack = true,
                _ = ack_tick.tick() => ack = true,
                _ = ping_tick.tick(), if options.ping_every.is_some() => {
                    if parked.load(Ordering::SeqCst) {
                        // The reader is held back by this end's consumer,
                        // not by the peer: a pong may be waiting unread.
                        missed_pongs.store(0, Ordering::SeqCst);
                    } else if missed_pongs.load(Ordering::SeqCst) >= MISSED_PONGS {
                        return PumpEnd::Unresponsive;
                    } else {
                        missed_pongs.fetch_add(1, Ordering::SeqCst);
                    }
                    if let Err(end) = bounded_send(&mut sink, Message::Ping(Vec::new().into()), &written).await {
                        return end;
                    }
                }
            }
            let applied = end.applied();
            if ack && applied > acked_sent {
                acked_sent = applied;
                if let Err(end) = send_on(&mut sink, &written, &Frame::Ack(applied)).await {
                    return end;
                }
            }
        }
    };

    tokio::select! {
        ended = reader => ended,
        ended = writer => ended,
    }
}

/// Await `wait` with `parked` set, for the reader's waits on its consumer.
async fn parked_while<F: std::future::Future>(
    parked: &std::sync::atomic::AtomicBool,
    wait: F,
) -> F::Output {
    parked.store(true, Ordering::SeqCst);
    let out = wait.await;
    parked.store(false, Ordering::SeqCst);
    out
}

async fn send_on<K>(
    sink: &mut K,
    written: &std::sync::atomic::AtomicU64,
    frame: &Frame,
) -> Result<(), PumpEnd>
where
    K: futures_util::Sink<Message, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    bounded_send(sink, Message::Binary(frame.encode().into()), written).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::frame::{Attach, Event, Hello, HostState, LINK_VERSION};
    use crate::agent_link::transport::Metered;
    use spec::spec;
    use tokio_tungstenite::tungstenite::protocol::Role;

    /// A WebSocket pair over an in-memory duplex.
    async fn ws_pair() -> (
        LinkSocket<tokio::io::DuplexStream>,
        LinkSocket<tokio::io::DuplexStream>,
    ) {
        // A small buffer, so a pump cut mid-stream leaves frames in flight.
        let (a, b) = tokio::io::duplex(4096);
        let a = WebSocketStream::from_raw_socket(Metered::new(a), Role::Client, None).await;
        let b = WebSocketStream::from_raw_socket(Metered::new(b), Role::Server, None).await;
        (a, b)
    }

    /// Exchange the greeting each end's real counterpart sends: the daemon
    /// side its applied in an `Attach`, the host side its in a `Hello`.
    async fn greet(
        daemon_ws: &mut LinkSocket<tokio::io::DuplexStream>,
        host_ws: &mut LinkSocket<tokio::io::DuplexStream>,
        daemon: &LinkEnd,
        host: &LinkEnd,
    ) -> (u64, u64) {
        send(
            daemon_ws,
            &Frame::Attach(Attach {
                link: LINK_VERSION,
                daemon_version: "test".into(),
                session_key: "00".repeat(32),
                out_acked: daemon.applied(),
                adopt: false,
            }),
        )
        .await
        .unwrap();
        let Frame::Attach(attach) = recv(host_ws).await.unwrap() else {
            panic!("attach first")
        };
        let (head, tail) = host.out_range();
        send(
            host_ws,
            &Frame::Hello(Hello {
                link: LINK_VERSION,
                host_version: "test".into(),
                boot_id: "boot".into(),
                state: HostState::Running,
                generation: 1,
                out_head: head,
                out_tail: tail,
                in_applied: host.applied(),
                input: None,
                ran: Some(true),
                reads_repositories: false,
            }),
        )
        .await
        .unwrap();
        let Frame::Hello(hello) = recv(daemon_ws).await.unwrap() else {
            panic!("hello second")
        };
        (attach.out_acked, hello.in_applied)
    }

    /// A writer waiting for the peer's count is woken at once by
    /// [`LinkEnd::wake_input_waiters`], not at the end of its wait.
    #[test]
    fn waking_the_input_waiters_ends_their_wait_at_once() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let waiter = Arc::clone(&end);
        let started = std::time::Instant::now();
        let waiting = std::thread::spawn(move || {
            waiter.wait_peer_input_done(0, Duration::from_secs(30));
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(100));
        end.wake_input_waiters();
        let waited = waiting.join().unwrap();
        assert!(waited < Duration::from_secs(5), "{waited:?}");
    }

    /// The host's `INPUT_DONE` lost with a connection that broke before the
    /// daemon read it is sent again on the next connection, and the count
    /// goes on growing from there.
    #[tokio::test]
    async fn an_input_done_lost_at_a_reconnect_is_sent_again() {
        let daemon = Arc::new(LinkEnd::new(Bound::DAEMON));
        let host = Arc::new(LinkEnd::new(Bound::HOST));
        let (to_daemon, _daemon_rx) = deliver_queue();
        let (to_host, _host_rx) = deliver_queue();
        host.add_input_done(100);

        // The host sends its count; the daemon's side never reads it.
        let (mut d_ws, mut h_ws) = ws_pair().await;
        let (host_peer_applied, _) = greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
        let h_end = Arc::clone(&host);
        let h_tx = to_host.clone();
        let lost = tokio::spawn(async move {
            pump(
                h_ws,
                &h_end,
                host_peer_applied,
                &h_tx,
                PumpOptions { ping_every: None },
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(d_ws);
        let _ = tokio::time::timeout(Duration::from_secs(5), lost).await;
        assert_eq!(daemon.peer_input_done(), 0, "the count was lost");

        let (mut d_ws, mut h_ws) = ws_pair().await;
        let (host_peer_applied, daemon_peer_applied) =
            greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
        let (d_end, h_end) = (Arc::clone(&daemon), Arc::clone(&host));
        let d_task = tokio::spawn(async move {
            pump(
                d_ws,
                &d_end,
                daemon_peer_applied,
                &to_daemon,
                PumpOptions { ping_every: None },
            )
            .await
        });
        let h_task = tokio::spawn(async move {
            pump(
                h_ws,
                &h_end,
                host_peer_applied,
                &to_host,
                PumpOptions { ping_every: None },
            )
            .await
        });
        let until = |want: u64| {
            let daemon = Arc::clone(&daemon);
            async move {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                while daemon.peer_input_done() < want {
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "{} of {want}",
                        daemon.peer_input_done()
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        until(100).await;
        host.add_input_done(50);
        until(150).await;
        d_task.abort();
        h_task.abort();
    }

    /// Scenario: The deck sends keystrokes to an agent in Substrate and notes how far they go. The agent's generation ends with those keystrokes still queued, so its host drops them and reports them done; the deck reads them as discarded, not written, so a doorbell waiting on them is not counted as typed. Keystrokes the host then writes count as written.
    #[spec("substrate/doorbell/004")]
    #[tokio::test(flavor = "multi_thread")]
    async fn doorbell_004_keystrokes_a_generation_dropped_do_not_count_as_written() {
        let daemon = Arc::new(LinkEnd::new(Bound::DAEMON));
        let host = Arc::new(LinkEnd::new(Bound::HOST));
        let (to_daemon, _daemon_rx) = deliver_queue();
        let (to_host, _host_rx) = deliver_queue();
        let (mut d_ws, mut h_ws) = ws_pair().await;
        let (host_peer_applied, daemon_peer_applied) =
            greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
        let (d_end, h_end) = (Arc::clone(&daemon), Arc::clone(&host));
        let d_task = tokio::spawn(async move {
            pump(
                d_ws,
                &d_end,
                daemon_peer_applied,
                &to_daemon,
                PumpOptions { ping_every: None },
            )
            .await
        });
        let h_task = tokio::spawn(async move {
            pump(
                h_ws,
                &h_end,
                host_peer_applied,
                &to_host,
                PumpOptions { ping_every: None },
            )
            .await
        });
        // Wait, on the daemon, for the host's done count to reach `want`.
        let until = |want: u64| {
            let daemon = Arc::clone(&daemon);
            async move {
                let seen = tokio::task::spawn_blocking(move || {
                    daemon.wait_peer_input_done(want - 1, Duration::from_secs(10))
                })
                .await
                .unwrap();
                assert!(seen >= want, "{seen} of {want}");
            }
        };

        // 50 bytes sent; the generation ends with them queued.
        let mark = daemon.peer_input_discarded();
        host.discard_input(50);
        until(50).await;
        assert_eq!(
            daemon.peer_input_through(50, mark),
            PeerInput::Discarded,
            "dropped keystrokes are not written ones"
        );

        // Control: 30 more sent and written.
        let mark = daemon.peer_input_discarded();
        host.add_input_done(30);
        until(80).await;
        assert_eq!(daemon.peer_input_through(80, mark), PeerInput::Written);
        d_task.abort();
        h_task.abort();
    }

    fn out_bytes(inbound: Inbound) -> Vec<u8> {
        match inbound {
            Inbound::Seq(Sequenced::Out { bytes, .. }) => bytes,
            other => panic!("expected output, got {other:?}"),
        }
    }

    /// `substrate/stream/001`: frames pushed on both ends while the link is
    /// cut mid-stream, twice, and reconnected each time, arrive exactly
    /// once and in order, and both logs drain once acknowledged.
    ///
    /// Scenario: Two session ends exchange numbered frames in both directions while the test cuts the link twice mid-stream and reconnects it. Every frame arrives once, in order, on the other end, and both ends' logs are empty once each side has acknowledged what it received.
    #[spec("substrate/stream/001")]
    #[tokio::test]
    async fn stream_001_exactly_once_across_cuts() {
        const N: usize = 3000;
        let daemon = Arc::new(LinkEnd::new(Bound::DAEMON));
        let host = Arc::new(LinkEnd::new(Bound::HOST));
        let (to_daemon, mut daemon_rx) = deliver_queue();
        let (to_host, mut host_rx) = deliver_queue();

        // The host produces output lines and hook events; the daemon
        // keystrokes. Half are pushed before the first connection.
        for i in 0..N / 2 {
            host.push(Sequenced::Out {
                generation: 1,
                bytes: format!("tick-{i}\n").into_bytes(),
            })
            .unwrap();
            if i % 100 == 0 {
                host.push(Sequenced::Event(Event::hook(i as u32, b"{}")))
                    .unwrap();
            }
            daemon
                .push(Sequenced::In(format!("k{i};").into_bytes()))
                .unwrap();
        }

        let mut got_out = Vec::new();
        let mut got_hooks = Vec::new();
        let mut got_in = Vec::new();
        for round in 0..3 {
            let (mut d_ws, mut h_ws) = ws_pair().await;
            let (host_peer_applied, daemon_peer_applied) =
                greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
            let (d_end, h_end) = (Arc::clone(&daemon), Arc::clone(&host));
            let (d_tx, h_tx) = (to_daemon.clone(), to_host.clone());
            let d_task = tokio::spawn(async move {
                pump(
                    d_ws,
                    &d_end,
                    daemon_peer_applied,
                    &d_tx,
                    PumpOptions {
                        ping_every: Some(Duration::from_millis(200)),
                    },
                )
                .await
            });
            let h_task = tokio::spawn(async move {
                pump(
                    h_ws,
                    &h_end,
                    host_peer_applied,
                    &h_tx,
                    PumpOptions { ping_every: None },
                )
                .await
            });
            if round == 1 {
                // The second half is pushed while a connection is live.
                for i in N / 2..N {
                    host.push(Sequenced::Out {
                        generation: 1,
                        bytes: format!("tick-{i}\n").into_bytes(),
                    })
                    .unwrap();
                    daemon
                        .push(Sequenced::In(format!("k{i};").into_bytes()))
                        .unwrap();
                }
            }
            // Read until a few hundred more lines arrived (or everything,
            // on the last round), then cut both halves abruptly.
            let want = if round == 2 { N } else { got_out.len() + 400 };
            while got_out.len() < want.min(N) {
                let next = tokio::time::timeout(Duration::from_secs(10), daemon_rx.recv())
                    .await
                    .expect("output keeps arriving")
                    .expect("pump alive");
                match next {
                    Inbound::Seq(Sequenced::Event(Event::Hook { conn, .. })) => {
                        got_hooks.push(conn)
                    }
                    other => got_out.push(String::from_utf8(out_bytes(other)).unwrap()),
                }
            }
            if round == 2 {
                while got_in.len() < N {
                    let next = tokio::time::timeout(Duration::from_secs(10), host_rx.recv())
                        .await
                        .expect("keystrokes keep arriving")
                        .expect("pump alive");
                    if let Inbound::Seq(Sequenced::In(bytes)) = next {
                        got_in.push(String::from_utf8(bytes).unwrap());
                    }
                }
                // Let the acks land before the logs are inspected.
                tokio::time::sleep(ACK_EVERY * 4).await;
            }
            d_task.abort();
            h_task.abort();
            let _ = d_task.await;
            let _ = h_task.await;
            while let Ok(next) = host_rx.try_recv() {
                if let Inbound::Seq(Sequenced::In(bytes)) = next {
                    got_in.push(String::from_utf8(bytes).unwrap());
                }
            }
            while let Ok(next) = daemon_rx.try_recv() {
                match next {
                    Inbound::Seq(Sequenced::Event(Event::Hook { conn, .. })) => {
                        got_hooks.push(conn)
                    }
                    other => got_out.push(String::from_utf8(out_bytes(other)).unwrap()),
                }
            }
        }
        let want_out: Vec<String> = (0..N).map(|i| format!("tick-{i}\n")).collect();
        assert_eq!(got_out, want_out, "every line once, in order");
        let want_in: Vec<String> = (0..N).map(|i| format!("k{i};")).collect();
        assert_eq!(got_in, want_in, "every keystroke once, in order");
        let want_hooks: Vec<u32> = (0..N / 2).step_by(100).map(|i| i as u32).collect();
        assert_eq!(got_hooks, want_hooks, "every hook once, in order");
        assert!(host.with_out(OutLog::is_empty), "the host's log drained");
        assert!(
            daemon.with_out(OutLog::is_empty),
            "the daemon's log drained"
        );
    }

    /// A consumer that stops taking frames holds the pump back: no more
    /// than [`DELIVER_QUEUE`] applied frames wait for it, the rest stay
    /// unapplied in the peer's log, and every frame still arrives, once and
    /// in order, when the consumer reads again.
    #[tokio::test]
    async fn a_slow_consumer_holds_the_pump_back() {
        const N: usize = 200;
        let daemon = Arc::new(LinkEnd::new(Bound::DAEMON));
        let host = Arc::new(LinkEnd::new(Bound::HOST));
        for i in 0..N {
            host.push(Sequenced::Out {
                generation: 1,
                bytes: format!("o{i};").into_bytes(),
            })
            .unwrap();
        }
        let (mut d_ws, mut h_ws) = ws_pair().await;
        let (host_peer_applied, daemon_peer_applied) =
            greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
        let (to_daemon, mut daemon_rx) = deliver_queue();
        let (to_host, _host_rx) = deliver_queue();
        let (d_end, h_end) = (Arc::clone(&daemon), Arc::clone(&host));
        let d_task = tokio::spawn(async move {
            pump(
                d_ws,
                &d_end,
                daemon_peer_applied,
                &to_daemon,
                PumpOptions { ping_every: None },
            )
            .await
        });
        let h_task = tokio::spawn(async move {
            pump(
                h_ws,
                &h_end,
                host_peer_applied,
                &to_host,
                PumpOptions { ping_every: None },
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            daemon.applied() <= DELIVER_QUEUE as u64 + 1,
            "the pump applied {} frames for a consumer holding none",
            daemon.applied()
        );
        let mut got = String::new();
        for _ in 0..N {
            let next = tokio::time::timeout(Duration::from_secs(10), daemon_rx.recv())
                .await
                .expect("frames keep arriving")
                .expect("pump alive");
            got.push_str(&String::from_utf8(out_bytes(next)).unwrap());
        }
        let want: String = (0..N).map(|i| format!("o{i};")).collect();
        assert_eq!(got, want);
        d_task.abort();
        h_task.abort();
    }

    /// A consumer that holds the pump back for many ping intervals does not
    /// make the pinging end give up on a live peer: while the reader waits
    /// for its consumer it reads no pong, and those pings are not counted.
    /// Every frame still arrives once the consumer reads again.
    #[tokio::test]
    async fn a_held_back_pump_does_not_give_up_on_a_live_peer() {
        const N: usize = 200;
        let daemon = Arc::new(LinkEnd::new(Bound::DAEMON));
        let host = Arc::new(LinkEnd::new(Bound::HOST));
        for i in 0..N {
            host.push(Sequenced::Out {
                generation: 1,
                bytes: format!("o{i};").into_bytes(),
            })
            .unwrap();
        }
        let (mut d_ws, mut h_ws) = ws_pair().await;
        let (host_peer_applied, daemon_peer_applied) =
            greet(&mut d_ws, &mut h_ws, &daemon, &host).await;
        let (to_daemon, mut daemon_rx) = deliver_queue();
        let (to_host, _host_rx) = deliver_queue();
        let (d_end, h_end) = (Arc::clone(&daemon), Arc::clone(&host));
        let ping = Duration::from_millis(20);
        let d_task = tokio::spawn(async move {
            pump(
                d_ws,
                &d_end,
                daemon_peer_applied,
                &to_daemon,
                PumpOptions {
                    ping_every: Some(ping),
                },
            )
            .await
        });
        let h_task = tokio::spawn(async move {
            pump(
                h_ws,
                &h_end,
                host_peer_applied,
                &to_host,
                PumpOptions { ping_every: None },
            )
            .await
        });
        // Far longer than `MISSED_PONGS` ping intervals.
        tokio::time::sleep(ping * (MISSED_PONGS + 1) * 10).await;
        assert!(
            !d_task.is_finished(),
            "the pump gave up while its consumer held it back: {:?}",
            d_task.await
        );
        let mut got = String::new();
        for _ in 0..N {
            let next = tokio::time::timeout(Duration::from_secs(10), daemon_rx.recv())
                .await
                .expect("frames keep arriving")
                .expect("pump alive");
            got.push_str(&String::from_utf8(out_bytes(next)).unwrap());
        }
        let want: String = (0..N).map(|i| format!("o{i};")).collect();
        assert_eq!(got, want);
        assert!(!d_task.is_finished(), "the link stays up once drained");
        d_task.abort();
        h_task.abort();
    }

    /// A peer that stops answering pings is given up on.
    #[tokio::test]
    async fn an_unresponsive_peer_ends_the_pump() {
        let (a, b) = ws_pair().await;
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let (tx, _rx) = deliver_queue();
        // `b` is never read, so no pong is ever written.
        let outcome = tokio::time::timeout(
            Duration::from_secs(10),
            pump(
                a,
                &end,
                0,
                &tx,
                PumpOptions {
                    ping_every: Some(Duration::from_millis(20)),
                },
            ),
        )
        .await
        .expect("gives up in time");
        assert!(matches!(outcome, PumpEnd::Unresponsive), "{outcome:?}");
        drop(b);
    }

    /// An idle link, where neither end has anything to send, still answers
    /// the pinging end's pings, so it is not given up on.
    #[tokio::test]
    async fn an_idle_link_stays_up() {
        let (a, b) = ws_pair().await;
        let (d_end, h_end) = (
            Arc::new(LinkEnd::new(Bound::DAEMON)),
            Arc::new(LinkEnd::new(Bound::HOST)),
        );
        let (d_tx, _d_rx) = deliver_queue();
        let (h_tx, _h_rx) = deliver_queue();
        let host = tokio::spawn(async move {
            pump(b, &h_end, 0, &h_tx, PumpOptions { ping_every: None }).await
        });
        let outcome = tokio::time::timeout(
            Duration::from_millis(600),
            pump(
                a,
                &d_end,
                0,
                &d_tx,
                PumpOptions {
                    ping_every: Some(Duration::from_millis(20)),
                },
            ),
        )
        .await;
        assert!(outcome.is_err(), "the idle link ended: {outcome:?}");
        host.abort();
    }

    /// A frame the codec refuses ends the connection with a protocol error.
    #[tokio::test]
    async fn a_bad_frame_ends_the_pump() {
        let (a, mut b) = ws_pair().await;
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let (tx, _rx) = deliver_queue();
        let task =
            tokio::spawn(
                async move { pump(a, &end, 0, &tx, PumpOptions { ping_every: None }).await },
            );
        b.send(Message::Binary(vec![250u8, 0].into()))
            .await
            .unwrap();
        let outcome = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome, PumpEnd::Protocol(_)), "{outcome:?}");
    }

    /// A peer that keeps the connection open but stops draining it ends the
    /// connection once a write has made no progress for [`WRITE_LIMIT`],
    /// whichever end pumps: the writer, and the heartbeat it carries, are
    /// never held for good, so the normal reconnect replays what was not
    /// acknowledged.
    #[tokio::test(start_paused = true)]
    async fn a_peer_that_stops_draining_ends_the_connection() {
        for ping_every in [Some(PING_EVERY), None] {
            let (a, b) = tokio::io::duplex(4096);
            let ws = WebSocketStream::from_raw_socket(Metered::new(a), Role::Client, None).await;
            // The peer: open, never read.
            let _peer = b;
            let end = Arc::new(LinkEnd::new(Bound::DAEMON));
            // Far more than the stream holds, within the keystrokes' half
            // of the daemon's log.
            for _ in 0..15 {
                end.push(Sequenced::In(vec![b'x'; 8 << 10])).unwrap();
            }
            let (tx, _rx) = deliver_queue();
            let started = tokio::time::Instant::now();
            let ended = tokio::time::timeout(
                WRITE_LIMIT * 4,
                pump(ws, &end, 0, &tx, PumpOptions { ping_every }),
            )
            .await
            .expect("the pump gave up on the stalled peer");
            assert!(matches!(ended, PumpEnd::Stalled), "{ended:?}");
            assert!(started.elapsed() >= WRITE_LIMIT, "{:?}", started.elapsed());
            assert!(
                end.out_range().1 == 15,
                "the frames stay in the log for the next connection to replay"
            );
        }
    }

    /// A frame far larger than the stream's buffer, on a peer that reads
    /// slowly but keeps reading, is sent whole although it takes many times
    /// [`WRITE_LIMIT`]: the limit is on going without progress, not on how
    /// long the write takes.
    #[tokio::test(start_paused = true)]
    async fn a_large_frame_on_a_slow_but_moving_link_is_not_cut_off() {
        use tokio::io::AsyncReadExt as _;
        let (a, mut b) = tokio::io::duplex(4096);
        let mut ws = WebSocketStream::from_raw_socket(Metered::new(a), Role::Client, None).await;
        let frame = Frame::Seq(1, Sequenced::In(vec![b'x'; 256 << 10]));
        let size = frame.encode().len();
        let peer = tokio::spawn(async move {
            let mut got = 0usize;
            let mut buf = vec![0u8; 4096];
            while got < size {
                tokio::time::sleep(WRITE_LIMIT / 3).await;
                match b.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
            got
        });
        let started = tokio::time::Instant::now();
        send(&mut ws, &frame)
            .await
            .expect("a moving link is not given up");
        assert!(
            started.elapsed() > WRITE_LIMIT * 4,
            "the write took longer than the limit: {:?}",
            started.elapsed()
        );
        assert!(peer.await.unwrap() >= size);
    }
}
