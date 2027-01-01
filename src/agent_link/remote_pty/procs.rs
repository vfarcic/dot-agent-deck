//! PRD #2662 M4: the daemon's question about the host's processes, for the
//! sleep check ([`crate::substrate::sleep`]). Modelled on [`super::mode`]:
//! each question is numbered, and an answer counts only on the connection it
//! was asked on; a cut ends every question waiting with no answer, which the
//! check reads as "unknown, stay awake".

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::agent_link::frame::{Frame, HostUse, ProcsReply};
use crate::agent_link::session::LinkEnd;
use crate::agent_pty::SandboxUse;
use crate::substrate::settings::{parse_bytes, parse_cpu_millicores};
use crate::substrate::sizes::AgentSize;

/// How long the daemon waits for the host's answer.
pub(crate) const PROCS_LIMIT: Duration = Duration::from_secs(5);

/// The least time a processors' share is taken over. The sleep check asks
/// twice at once, and a share of so short a time says nothing.
const SHARE_OVER: Duration = Duration::from_secs(1);

/// One session's process questions.
#[derive(Debug)]
pub(crate) struct ProcsAsker {
    end: Arc<LinkEnd>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    next_req: u32,
    connected: bool,
    /// What the host's last answer named, for a suspend
    /// ([`crate::agent_link::transport::SuspendHint`]).
    last: crate::agent_link::transport::SuspendHint,
    waiting: HashMap<u32, oneshot::Sender<ProcsReply>>,
    /// PRD #2662 M9i: what the last question's answer said the sandbox uses.
    used: Option<Reading>,
}

/// PRD #2662 M9i: what a sandbox says it uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Reading {
    memory: u64,
    cpu_millis: Option<u64>,
    /// When its processors had worked `cpu_ticks`, which the next share is
    /// counted from.
    since: tokio::time::Instant,
    cpu_ticks: u64,
}

impl Reading {
    /// `now`, read after `before` on the same connection.
    fn of(now: HostUse, before: Option<Reading>) -> Self {
        let at = tokio::time::Instant::now();
        let (cpu_millis, since, cpu_ticks) = match before {
            Some(before) if at.duration_since(before.since) < SHARE_OVER => {
                (before.cpu_millis, before.since, before.cpu_ticks)
            }
            before => {
                let share = before.and_then(|before| {
                    let worked = now.cpu_ticks.checked_sub(before.cpu_ticks)? as f64 * 10.0;
                    Some((worked / at.duration_since(before.since).as_secs_f64()) as u64)
                });
                (share, at, now.cpu_ticks)
            }
        };
        Self {
            memory: now.memory,
            cpu_millis,
            since,
            cpu_ticks,
        }
    }

    /// It, against the `size` the deck gave the sandbox. `None` when that is
    /// not known, or when it makes no sense: no memory used, or over a tenth
    /// more than there is. A busy sandbox's processors read as over its own
    /// now and then, as their share is taken over a moment: never shown as
    /// more than it has.
    pub(crate) fn against(&self, size: &AgentSize) -> Option<SandboxUse> {
        let size = size.numbers();
        let memory_limit = u64::try_from(parse_bytes(&size.memory?).ok()?).ok()?;
        let cpus = u64::try_from(parse_cpu_millicores(&size.cpu?).ok()?).ok()?;
        if self.memory == 0 || self.memory > memory_limit.saturating_add(memory_limit / 10) {
            return None;
        }
        Some(SandboxUse {
            cpu_millis: self.cpu_millis.map(|used| used.min(cpus)),
            memory: self.memory,
            memory_limit,
        })
    }
}

impl ProcsAsker {
    pub(crate) fn new(end: Arc<LinkEnd>) -> Self {
        Self {
            end,
            state: Mutex::new(State::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The link attached (again).
    pub(crate) fn connected(&self) {
        let mut state = self.lock();
        state.connected = true;
        state.waiting.clear();
    }

    /// The link's connection ended: every question waiting gets no answer.
    pub(crate) fn disconnected(&self) {
        let mut state = self.lock();
        state.connected = false;
        state.waiting.clear();
        state.used = None;
    }

    /// The host's answer, kept when it answers a question still waiting.
    pub(crate) fn reply(&self, reply: ProcsReply) {
        let waiter = {
            let mut state = self.lock();
            let waiter = state.waiting.remove(&reply.req);
            // Review A5-5: only an answer to a question the daemon asked
            // updates what a suspend is told; an unsolicited one does not.
            if waiter.is_some() {
                state.last = crate::agent_link::transport::SuspendHint {
                    host_pid: reply.host_pid,
                    agent_pgid: reply.agent_pgid,
                };
                // Under the lock that found the question waiting, so it is
                // an answer on this connection, and a cut after it clears it.
                state.used = reply.usage.map(|now| Reading::of(now, state.used));
            }
            waiter
        };
        match waiter {
            Some(tx) => {
                let _ = tx.send(reply);
            }
            None => tracing::debug!(
                req = reply.req,
                "agent link: a process answer to no waiting question"
            ),
        }
    }

    /// What the host's last answer named.
    pub(crate) fn hint(&self) -> crate::agent_link::transport::SuspendHint {
        self.lock().last
    }

    /// Ask the host for its process table and wait up to `limit` for the
    /// answer; `None` when the link is down, is cut before the answer, or
    /// the host does not answer in time. What the sandbox uses
    /// ([`Self::used`]) is then what this answer says, and unknown without
    /// one.
    pub(crate) async fn ask(&self, limit: Duration) -> Option<ProcsReply> {
        let (req, rx) = {
            let mut state = self.lock();
            if !state.connected {
                return None;
            }
            state.next_req = state.next_req.wrapping_add(1);
            let req = state.next_req;
            let (tx, rx) = oneshot::channel();
            state.waiting.insert(req, tx);
            (req, rx)
        };
        self.end.control(Frame::Procs { req });
        let answer = tokio::time::timeout(limit, rx).await;
        let mut state = self.lock();
        if state.waiting.remove(&req).is_some() {
            state.used = None;
        }
        drop(state);
        answer.ok()?.ok()
    }

    /// PRD #2662 M9i: what the last question on this connection found that the
    /// sandbox uses.
    pub(crate) fn used(&self) -> Option<Reading> {
        self.lock().used
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::log::Bound;
    use spec::spec;

    fn reply(req: u32) -> ProcsReply {
        ProcsReply {
            req,
            procs: Vec::new(),
            agent_pgid: Some(10),
            host_pid: Some(1),
            deck_pids: None,
            usage: None,
        }
    }

    async fn asked(end: &LinkEnd) -> Vec<u32> {
        let rx = end.control_rx_for_test();
        let mut rx = rx.lock().await;
        let mut asks = Vec::new();
        while let Ok(frame) = rx.try_recv() {
            if let Frame::Procs { req } = frame {
                asks.push(req);
            }
        }
        asks
    }

    /// Scenario: What a sandbox uses is read twice, 15 seconds apart, in which one and a half processors worked. The first reading names the memory alone, the second the processors too, and one right after it keeps that share; when the link is cut nothing is known, and the next reading starts over.
    #[spec("substrate/memory/005")]
    #[tokio::test(start_paused = true)]
    async fn memory_005_the_processors_share_is_between_two_readings() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let asker = Arc::new(ProcsAsker::new(Arc::clone(&end)));
        let read = async |memory: u64, cpu_ticks: u64| {
            let reading = tokio::spawn({
                let asker = Arc::clone(&asker);
                async move { asker.ask(PROCS_LIMIT).await }
            });
            tokio::task::yield_now().await;
            let asked = asked(&end).await;
            let mut reply = reply(asked[0]);
            reply.usage = Some(HostUse { memory, cpu_ticks });
            asker.reply(reply);
            reading.await.unwrap();
            asker.used().map(|used| (used.cpu_millis, used.memory))
        };
        asker.connected();
        assert_eq!(read(1 << 30, 500).await, Some((None, 1 << 30)));
        tokio::time::advance(Duration::from_secs(15)).await;
        let second = read(2 << 30, 500 + 2250).await;
        assert_eq!(second, Some((Some(1500), 2 << 30)));
        tokio::time::advance(Duration::from_millis(5)).await;
        let at_once = read(3 << 30, 500 + 2251).await;
        assert_eq!(at_once, Some((Some(1500), 3 << 30)));
        asker.disconnected();
        assert_eq!(asker.used(), None);
        asker.connected();
        assert_eq!(read(1 << 30, 9000).await, Some((None, 1 << 30)));
    }

    /// Scenario: What a sandbox uses was read, and its next question is not answered in time, or is answered without a reading: nothing is known of its use. Another time the answer arrives, and the connection is cut and made again before the deck gets to it: the new connection does not show it.
    #[spec("substrate/memory/015")]
    #[tokio::test(start_paused = true)]
    async fn memory_015_a_reading_lasts_until_the_next_question_or_a_cut() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let asker = Arc::new(ProcsAsker::new(Arc::clone(&end)));
        let ask = async || {
            let asking = tokio::spawn({
                let asker = Arc::clone(&asker);
                async move { asker.ask(PROCS_LIMIT).await }
            });
            tokio::task::yield_now().await;
            (asking, asked(&end).await[0])
        };
        let answer = |req, memory: Option<u64>| {
            asker.reply(ProcsReply {
                usage: memory.map(|memory| HostUse {
                    memory,
                    cpu_ticks: 500,
                }),
                ..reply(req)
            });
        };
        asker.connected();
        for silent in [true, false] {
            let (asking, req) = ask().await;
            answer(req, Some(1 << 30));
            asking.await.unwrap();
            assert!(asker.used().is_some());
            let (asking, req) = ask().await;
            if !silent {
                answer(req, None);
            }
            asking.await.unwrap();
            assert_eq!(asker.used(), None, "silent: {silent}");
        }

        let (asking, req) = ask().await;
        answer(req, Some(1 << 30));
        asker.disconnected();
        asker.connected();
        asking.await.unwrap();
        assert_eq!(asker.used(), None, "an answer from the connection before");
    }

    /// A question is answered by the reply naming it; a reply to another
    /// question, a cut, or silence past the limit gives no answer.
    #[tokio::test(start_paused = true)]
    async fn an_answer_counts_only_for_its_question_on_its_connection() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let asker = Arc::new(ProcsAsker::new(Arc::clone(&end)));
        assert!(
            asker.ask(PROCS_LIMIT).await.is_none(),
            "never asked while the link is down"
        );
        assert!(asked(&end).await.is_empty());

        asker.connected();
        let waiting = tokio::spawn({
            let asker = Arc::clone(&asker);
            async move { asker.ask(PROCS_LIMIT).await }
        });
        tokio::task::yield_now().await;
        let req = asked(&end).await[0];
        asker.reply(ProcsReply {
            agent_pgid: Some(99),
            ..reply(req + 1)
        });
        assert_eq!(
            asker.hint().agent_pgid,
            None,
            "review A5-5: an answer to no question tells a suspend nothing"
        );
        asker.reply(reply(req));
        assert_eq!(waiting.await.unwrap().map(|r| r.req), Some(req));
        assert_eq!(asker.hint().agent_pgid, Some(10));

        let cut = tokio::spawn({
            let asker = Arc::clone(&asker);
            async move { asker.ask(PROCS_LIMIT).await }
        });
        tokio::task::yield_now().await;
        asker.disconnected();
        assert!(cut.await.unwrap().is_none(), "a cut ends the question");

        asker.connected();
        assert!(
            asker.ask(PROCS_LIMIT).await.is_none(),
            "silence past the limit is no answer"
        );
    }
}
