//! PRD #2662 M4: the daemon's question about the host's processes, for the
//! sleep check ([`crate::substrate::sleep`]). Modelled on [`super::mode`]:
//! each question is numbered, and an answer counts only on the connection it
//! was asked on; a cut ends every question waiting with no answer, which the
//! check reads as "unknown, stay awake".

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;

use crate::agent_link::frame::{Frame, ProcsReply};
use crate::agent_link::session::LinkEnd;
use crate::agent_pty::SandboxUse;

/// How long the daemon waits for the host's answer.
pub(crate) const PROCS_LIMIT: Duration = Duration::from_secs(5);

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
    /// PRD #2662 M9i: what the sandbox used when it was last read
    /// ([`ProcsAsker::read_use`]), and its processors' time then.
    used: Option<(SandboxUse, tokio::time::Instant, u64)>,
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
    /// the host does not answer in time.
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
        self.lock().waiting.remove(&req);
        answer.ok()?.ok()
    }

    /// PRD #2662 M9i: what the sandbox used when it was last read on this
    /// connection.
    pub(crate) fn used(&self) -> Option<SandboxUse> {
        self.lock().used.map(|(used, ..)| used)
    }

    /// Read what the sandbox uses; the processors' share is that since the
    /// reading before.
    pub(crate) async fn read_use(&self, limit: Duration) {
        let Some(now) = self.ask(limit).await.and_then(|reply| reply.usage) else {
            return;
        };
        let at = tokio::time::Instant::now();
        let mut state = self.lock();
        if !state.connected {
            return;
        }
        let cpu_millis = state.used.and_then(|(_, before, ticks)| {
            let worked = now.cpu_ticks.checked_sub(ticks)? as f64 * 10.0;
            let passed = at.duration_since(before).as_secs_f64();
            (passed > 0.0).then_some((worked / passed) as u64)
        });
        let used = SandboxUse {
            cpu_millis,
            memory: now.memory,
            memory_limit: now.memory_limit,
        };
        state.used = Some((used, at, now.cpu_ticks));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::frame::HostUse;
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

    /// Scenario: What a sandbox uses is read twice, 15 seconds apart, in which one and a half processors worked. The first reading names the memory alone, the second the processors too; when the link is cut nothing is known, and the next reading starts over.
    #[spec("substrate/memory/005")]
    #[tokio::test(start_paused = true)]
    async fn memory_005_the_processors_share_is_between_two_readings() {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let asker = Arc::new(ProcsAsker::new(Arc::clone(&end)));
        let read = async |memory: u64, cpu_ticks: u64| {
            let reading = tokio::spawn({
                let asker = Arc::clone(&asker);
                async move { asker.read_use(PROCS_LIMIT).await }
            });
            tokio::task::yield_now().await;
            let asked = asked(&end).await;
            let mut reply = reply(asked[0]);
            reply.usage = Some(HostUse {
                memory_limit: 8 << 30,
                memory,
                cpu_ticks,
            });
            asker.reply(reply);
            reading.await.unwrap();
            asker.used()
        };
        let used = |cpu_millis, memory| SandboxUse {
            cpu_millis,
            memory,
            memory_limit: 8 << 30,
        };
        asker.connected();
        assert_eq!(read(1 << 30, 500).await, Some(used(None, 1 << 30)));
        tokio::time::advance(Duration::from_secs(15)).await;
        let second = read(2 << 30, 500 + 2250).await;
        assert_eq!(second, Some(used(Some(1500), 2 << 30)));
        asker.disconnected();
        assert_eq!(asker.used(), None);
        asker.connected();
        assert_eq!(read(1 << 30, 9000).await, Some(used(None, 1 << 30)));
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
