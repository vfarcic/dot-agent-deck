//! PRD #2662 M3 (decision 6): the doorbell's terminal evidence for an agent
//! in an agent host.
//!
//! A local pane's doorbell reads `ICANON` and `ECHO` from the deck's own PTY
//! master right before it types, and a write it makes is in the agent's
//! terminal once the PTY took it. An agent in an agent host has neither on
//! this machine: its PTY master is the host's. So the host attests both.
//!
//! - **Mode.** The daemon asks ([`Frame::Mode`]); the host reads its own PTY
//!   master for the running generation and answers ([`ModeReply`]). The
//!   daemon dates each answer by when it SENT the question, on its own clock,
//!   and never reads the host's clock. An answer counts for
//!   [`MODE_MAX_AGE`] from that send, only while the connection it came on
//!   is still the live one, and only for the generation it names; anything
//!   else reads as unverified (or stale), and a read that finds no usable
//!   answer asks again, at most once per [`MODE_REFRESH`].
//! - **Writes.** A doorbell job's bytes are in the agent's terminal once the
//!   host's `INPUT_DONE` count covers them and the host has discarded no
//!   keystrokes since they were sent ([`Frame::InputDiscarded`]; review Q8)
//!   ([`RemoteTerminal::input_settled`]).
//!   A cut of the link before then is reported as such: the doorbell then
//!   ends its attempt without counting the line as typed and never types it
//!   again. The bytes themselves stay in the link's log, so they reach the
//!   agent at most once.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use crate::agent_link::frame::{Frame, MODE_LINK_VERSION, ModeAsk, ModeReply};
use crate::agent_link::session::{LinkEnd, PeerInput};
use crate::doorbell_generation::{InputMark, InputSettled, RemoteTerminal};
use crate::input_mode::ModeClause;

/// How long an answer counts, from when the daemon sent its question: the
/// same age a local wrapper's sample may have ([`crate::input_mode::MODE_MAX_AGE_NS`]).
pub(crate) const MODE_MAX_AGE: Duration = Duration::from_nanos(crate::input_mode::MODE_MAX_AGE_NS);

/// How often the daemon asks again while somebody reads the evidence: an
/// answer older than this is refreshed, and no two questions go closer
/// together than this.
pub(crate) const MODE_REFRESH: Duration = Duration::from_millis(250);

/// Questions kept waiting for their answer; older ones are forgotten (their
/// answers are dropped).
const ASKS_KEPT: usize = 8;

/// Arguments longer than this, in all, are not kept from an answer.
const MAX_ARGV_BYTES: usize = 8 << 10;

/// One session's mode evidence.
#[derive(Debug)]
pub(crate) struct ModeEvidence {
    end: Arc<LinkEnd>,
    link_version: Arc<AtomicU32>,
    /// Also ask for the generation's arguments (an e2e stand-in's check).
    argv: AtomicBool,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    next_req: u32,
    /// Bumped each time the link attaches: an answer counts only on the
    /// connection it arrived on.
    connection: u64,
    connected: bool,
    asks: VecDeque<(u32, Instant)>,
    last_ask: Option<Instant>,
    seen: Option<Seen>,
}

#[derive(Debug, Clone)]
struct Seen {
    generation: Option<u32>,
    /// When the daemon sent the question this answers.
    asked: Instant,
    connection: u64,
    icanon: Option<bool>,
    echo: Option<bool>,
    argv: Option<Vec<String>>,
}

impl ModeEvidence {
    pub(crate) fn new(end: Arc<LinkEnd>, link_version: Arc<AtomicU32>) -> Self {
        Self {
            end,
            link_version,
            argv: AtomicBool::new(false),
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The link attached (again): earlier answers no longer count.
    pub(crate) fn connected(&self) {
        let mut state = self.lock();
        state.connection += 1;
        state.connected = true;
        state.asks.clear();
        state.last_ask = None;
    }

    /// The link's connection ended.
    pub(crate) fn disconnected(&self) {
        let mut state = self.lock();
        state.connected = false;
        state.asks.clear();
        state.last_ask = None;
    }

    /// The connection now, and whether it is live.
    pub(crate) fn connection(&self) -> (u64, bool) {
        let state = self.lock();
        (state.connection, state.connected)
    }

    /// Ask for the generation's arguments too, from now on.
    pub(crate) fn ask_argv(&self) {
        self.argv.store(true, Ordering::SeqCst);
    }

    /// The host's answer: kept when it answers a question still waiting,
    /// asked no earlier than the answer kept now, on a live connection.
    pub(crate) fn reply(&self, reply: ModeReply) {
        let mut state = self.lock();
        if !state.connected {
            return;
        }
        let Some(at) = state.asks.iter().position(|(req, _)| *req == reply.req) else {
            tracing::debug!(
                req = reply.req,
                "agent link: a mode answer to no waiting question"
            );
            return;
        };
        let (_, asked) = state.asks.remove(at).expect("found above");
        if state.seen.as_ref().is_some_and(|seen| seen.asked > asked) {
            return;
        }
        let argv = reply
            .argv
            .filter(|argv| argv.iter().map(String::len).sum::<usize>() <= MAX_ARGV_BYTES);
        state.seen = Some(Seen {
            generation: reply.generation,
            asked,
            connection: state.connection,
            icanon: reply.icanon,
            echo: reply.echo,
            argv,
        });
    }

    /// The answer that counts for `generation` at `now`, or why none does;
    /// asks again when no answer counts or the one that does is due a
    /// refresh.
    fn read(&self, generation: u32, now: Instant) -> Result<Seen, ModeClause> {
        let mut state = self.lock();
        let verdict = usable(&state, generation, now);
        let due = match &verdict {
            Ok(seen) => now.saturating_duration_since(seen.asked) >= MODE_REFRESH,
            Err(_) => true,
        };
        if due {
            self.ask(&mut state, now);
        }
        verdict
    }

    fn ask(&self, state: &mut State, now: Instant) {
        if !state.connected || self.link_version.load(Ordering::SeqCst) < MODE_LINK_VERSION {
            return;
        }
        if state
            .last_ask
            .is_some_and(|last| now.saturating_duration_since(last) < MODE_REFRESH)
        {
            return;
        }
        state.next_req = state.next_req.wrapping_add(1);
        let req = state.next_req;
        while state.asks.len() >= ASKS_KEPT {
            state.asks.pop_front();
        }
        state.asks.push_back((req, now));
        state.last_ask = Some(now);
        self.end.control(Frame::Mode(ModeAsk {
            req,
            argv: self.argv.load(Ordering::SeqCst),
        }));
    }
}

/// The kept answer, when it counts for `generation` at `now`.
fn usable(state: &State, generation: u32, now: Instant) -> Result<Seen, ModeClause> {
    if !state.connected {
        return Err(ModeClause::Unverified);
    }
    let Some(seen) = state.seen.as_ref() else {
        return Err(ModeClause::Unverified);
    };
    if seen.connection != state.connection || seen.generation != Some(generation) {
        return Err(ModeClause::Unverified);
    }
    if now.saturating_duration_since(seen.asked) > MODE_MAX_AGE {
        return Err(ModeClause::Stale);
    }
    Ok(seen.clone())
}

/// One remote generation's terminal, as its doorbell reads it.
pub(crate) struct Terminal {
    pub(super) mode: Arc<ModeEvidence>,
    pub(super) core: Weak<super::Core>,
    pub(super) generation: u32,
}

impl Terminal {
    fn seen(&self) -> Result<Seen, ModeClause> {
        self.mode.read(self.generation, Instant::now())
    }
}

impl RemoteTerminal for Terminal {
    fn mode_now(&self) -> Result<(), ModeClause> {
        let seen = self.seen()?;
        match (seen.icanon, seen.echo) {
            (Some(false), Some(false)) => Ok(()),
            (Some(true), _) | (_, Some(true)) => Err(ModeClause::Cooked),
            _ => Err(ModeClause::Unverified),
        }
    }

    fn canonical(&self) -> Option<bool> {
        self.seen().ok()?.icanon
    }

    fn argv_now(&self) -> Option<Vec<String>> {
        self.seen().ok()?.argv
    }

    fn ask_argv(&self) {
        self.mode.ask_argv();
    }

    fn input_mark(&self) -> Option<InputMark> {
        let core = self.core.upgrade()?;
        let (connection, connected) = self.mode.connection();
        if !connected {
            return None;
        }
        let sent = *core.in_sent.lock().unwrap_or_else(|e| e.into_inner());
        Some(InputMark {
            sent,
            connection,
            discarded: core.end.peer_input_discarded(),
        })
    }

    fn input_settled(&self, mark: InputMark) -> InputSettled {
        let Some(core) = self.core.upgrade() else {
            return InputSettled::Cut;
        };
        // Keystrokes of a generation that ended are counted done without
        // being written: not a confirmation.
        if core.exit_status(self.generation).is_some() || core.stopping.load(Ordering::SeqCst) {
            return InputSettled::Cut;
        }
        let (connection, connected) = self.mode.connection();
        if !connected || connection != mark.connection {
            return InputSettled::Cut;
        }
        // Review Q8: the host's done count covers keystrokes it discarded
        // with a generation that ended as well as written ones, and may say
        // so before the daemon reads that generation's exit.
        match core.end.peer_input_through(mark.sent, mark.discarded) {
            PeerInput::Written => InputSettled::Done,
            PeerInput::Pending => InputSettled::Pending,
            PeerInput::Discarded => InputSettled::Cut,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::log::Bound;

    fn evidence() -> (ModeEvidence, Arc<LinkEnd>) {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let evidence = ModeEvidence::new(Arc::clone(&end), Arc::new(AtomicU32::new(4)));
        evidence.connected();
        (evidence, end)
    }

    /// The questions the daemon queued for the host, in order.
    async fn asked(end: &LinkEnd) -> Vec<u32> {
        let mut asks = Vec::new();
        let rx = end.control_rx_for_test();
        let mut rx = rx.lock().await;
        while let Ok(frame) = rx.try_recv() {
            if let Frame::Mode(ask) = frame {
                asks.push(ask.req);
            }
        }
        asks
    }

    fn answer(req: u32, generation: u32, icanon: bool, echo: bool) -> ModeReply {
        ModeReply {
            req,
            generation: Some(generation),
            icanon: Some(icanon),
            echo: Some(echo),
            argv: None,
        }
    }

    /// A read with no answer asks once and says unverified; the answer
    /// then counts for its generation only.
    #[tokio::test]
    async fn a_read_asks_and_an_answer_counts_for_its_generation() {
        let (evidence, end) = evidence();
        let now = Instant::now();
        assert_eq!(
            evidence.read(1, now).err(),
            Some(ModeClause::Unverified),
            "nothing answered yet"
        );
        assert_eq!(evidence.read(1, now).err(), Some(ModeClause::Unverified));
        let asks = asked(&end).await;
        assert_eq!(asks.len(), 1, "one question per refresh: {asks:?}");
        evidence.reply(answer(asks[0], 1, false, false));
        assert!(evidence.read(1, Instant::now()).is_ok());
        assert_eq!(
            evidence.read(2, Instant::now()).err(),
            Some(ModeClause::Unverified),
            "another generation's answer says nothing about this one"
        );
    }

    /// An answer is dated by when its question was sent: one whose question
    /// went out longer ago than the bound is stale however recently it came.
    #[tokio::test]
    async fn an_answer_older_than_the_bound_is_stale() {
        let (evidence, end) = evidence();
        let long_ago = Instant::now() - MODE_MAX_AGE - Duration::from_millis(50);
        let _ = evidence.read(1, long_ago);
        let asks = asked(&end).await;
        evidence.reply(answer(asks[0], 1, false, false));
        assert_eq!(
            evidence.read(1, Instant::now()).err(),
            Some(ModeClause::Stale)
        );
    }

    /// A cut makes every earlier answer void, and an answer arriving while
    /// the link is down is not kept.
    #[tokio::test]
    async fn a_cut_voids_the_answer() {
        let (evidence, end) = evidence();
        let _ = evidence.read(1, Instant::now());
        let asks = asked(&end).await;
        evidence.reply(answer(asks[0], 1, false, false));
        assert!(evidence.read(1, Instant::now()).is_ok());
        evidence.disconnected();
        assert_eq!(
            evidence.read(1, Instant::now()).err(),
            Some(ModeClause::Unverified)
        );
        evidence.connected();
        assert_eq!(
            evidence.read(1, Instant::now()).err(),
            Some(ModeClause::Unverified),
            "an answer from before the cut does not count after it"
        );
    }

    /// An answer to no question, or to a question older than the answer
    /// already kept, changes nothing.
    #[tokio::test]
    async fn only_an_answer_to_a_waiting_question_counts() {
        let (evidence, end) = evidence();
        evidence.reply(answer(77, 1, false, false));
        assert!(evidence.read(1, Instant::now()).is_err());
        let first = asked(&end).await[0];
        let later = Instant::now() + MODE_REFRESH;
        let _ = evidence.read(1, later);
        let second = asked(&end).await[0];
        evidence.reply(answer(second, 1, false, false));
        evidence.reply(answer(first, 1, true, true));
        assert!(
            evidence.read(1, later).is_ok(),
            "an older question's answer does not replace a newer one"
        );
    }

    /// A host on an older link is never asked.
    #[tokio::test]
    async fn an_older_host_is_never_asked() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let evidence = ModeEvidence::new(Arc::clone(&end), Arc::new(AtomicU32::new(3)));
        evidence.connected();
        assert!(evidence.read(1, Instant::now()).is_err());
        assert!(asked(&end).await.is_empty());
    }
}
