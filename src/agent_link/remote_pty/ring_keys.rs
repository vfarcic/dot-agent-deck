//! PRD #2662 M9f: the daemon's question whether a key binding of a Codex in an
//! agent host acts on the doorbell's line. The files Codex reads are the
//! sandbox's, so its host reads them ([`crate::composer_probe::ring_keys`])
//! and the daemon asks before each ring. An answer counts only for the
//! generation it names, on the connection it was asked on.

use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::agent_link::frame::{Frame, RingKeys, RingKeysReply};
use crate::agent_link::session::LinkEnd;

/// How long the daemon waits for the host's answer. A ring stops waiting
/// before that; the question after it can only start once this one ended.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// One session's key-binding questions.
#[derive(Debug)]
pub(crate) struct KeysAsker {
    end: Arc<LinkEnd>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    next_req: u32,
    connected: bool,
    waiting: HashMap<u32, Sender<RingKeysReply>>,
}

impl KeysAsker {
    pub(crate) fn new(end: Arc<LinkEnd>) -> Self {
        Self {
            end,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The link attached or was cut: no question asked before is answered.
    pub(crate) fn connected(&self, connected: bool) {
        let mut state = self.lock();
        state.connected = connected;
        state.waiting.clear();
    }

    pub(crate) fn reply(&self, reply: RingKeysReply) {
        if let Some(waiter) = self.lock().waiting.remove(&reply.req) {
            let _ = waiter.send(reply);
        }
    }

    /// Ask the host about `generation`, and wait for its answer.
    pub(crate) fn ask(&self, generation: u32) -> Option<RingKeys> {
        let (tx, rx) = channel();
        let req = {
            let mut state = self.lock();
            if !state.connected {
                return None;
            }
            state.next_req = state.next_req.wrapping_add(1);
            let req = state.next_req;
            state.waiting.insert(req, tx);
            req
        };
        self.end.control(Frame::RingKeys { req });
        let reply = rx.recv_timeout(ANSWER_LIMIT);
        self.lock().waiting.remove(&req);
        let reply = reply.ok()?;
        (reply.generation == Some(generation)).then_some(reply.keys)
    }
}
