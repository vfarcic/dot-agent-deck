//! PRD #2662 M3 (decision 6): the daemon's side of the deck's mail to an
//! agent on an agent host — its receipts.
//!
//! A local agent's receivers (Claude's waiter, its prompt hook, `inbox
//! fetch`) read each attempt's caps and revoke marker from the generation's
//! receipt spool and publish their cap-bound `handed`/`committed` records
//! into it, where the daemon reads them back. An agent on an agent host has
//! a spool of its own beside it, which the host keeps
//! ([`crate::agent_host::mail`]); nothing names a path on the daemon's
//! machine to it. This module joins the two:
//!
//! - the daemon still keeps its own spool for the generation, and every
//!   write it makes there for the agent to read — an attempt's caps, a revoke
//!   marker, an attempt's removal — is also queued on the link
//!   ([`MailLink`], the generation spool's [`SpoolMirror`]), in order with
//!   whatever the daemon sends the agent next, so the caps of a batch reach
//!   the host's spool before the batch reaches the agent;
//! - each record the agent publishes on the host comes back
//!   ([`Mail::Record`]) and is written into the daemon's spool of the
//!   generation the link started ([`MailLink::record`]), where the receipt
//!   engine admits it only on the cap it issued for that exact attempt, as
//!   it admits a local agent's;
//! - before the engine takes a missing record as absence, it asks the host
//!   for everything published so far ([`Mail::Sync`]) and waits for its
//!   answer ([`Mail::Synced`]): a record still on its way is never read as a
//!   delivery that did not happen. While the link is cut no answer comes,
//!   and the attempt stays uncertain.
//!
//! A revoke the daemon issued stays issued: a record that arrives after it
//! goes into the spool as a late record does locally, under the same
//! correction rules, and no record removes a revoke marker. A stage claim on
//! a connection is never a record: only a record on the attempt's own cap is.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use super::frame::{MAIL_LINK_VERSION, Mail, PeerProc, Sequenced};
use super::session::LinkEnd;
use crate::inbox_receipt::{
    Admission, AttemptCaps, Cap, GenerationSpool, RecordBody, RecordCheck, SpoolMirror,
};

/// The far copy of one generation's spool, on the host its agent runs on.
pub struct MailLink {
    end: Arc<LinkEnd>,
    /// The link version agreed with the host, `0` before the first attach.
    version: Arc<AtomicU32>,
    generation: u32,
    pane_id: String,
    agent_id: String,
    /// The daemon's spool instance (`ENV_INBOX_SPOOL`'s value), where the
    /// host's records are written; `None` when the daemon runs without one.
    instance: Option<PathBuf>,
    sync: Mutex<SyncState>,
    copies: Mutex<Copies>,
    /// Audit H2: the generation's evidence store's check, attached when the
    /// inbox makes the generation ([`SpoolMirror::evidence`]): a record the
    /// host sends back is kept only when it names an attempt this generation
    /// issued, on that attempt's cap, before any file is made for it.
    evidence: Mutex<Option<RecordCheck>>,
}

/// The host's copies of this generation's long messages.
#[derive(Default)]
struct Copies {
    /// The directory the host keeps them in, as its start said.
    dir: Option<PathBuf>,
    /// The messages sent to it already, oldest first, each with when its
    /// [`COPY_WAIT`] started: when it was sent, or when the link came up
    /// again after it was (Qodo finding 13).
    sent: std::collections::VecDeque<(String, Instant)>,
    /// The link cannot carry the copies now: no pump runs on a connection to
    /// the host (it is being put to sleep, asleep, waking or being
    /// reconnected to). No [`COPY_WAIT`] runs meanwhile.
    link_down: bool,
    /// Those of [`Self::sent`] the host said it wrote ([`Mail::Copied`]):
    /// only these are named to the agent (review Q9).
    stored: std::collections::HashSet<String>,
    /// Messages whose copy the host said it could not write, newest last,
    /// the newest [`MAX_COPIES`] of them: while one is remembered here, a
    /// hand-over does not wait for its copy again ([`CopyName`]).
    failed: std::collections::VecDeque<String>,
}

/// How long a hand-over that can wait holds a long message for its host to
/// say the copy is written, counted from when the copy was sent; after it,
/// the message goes without naming the copy (review Q9).
pub const COPY_WAIT: Duration = Duration::from_secs(5);

/// What a hand-over of a long message to an agent on an agent host names
/// ([`copy_for`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyName {
    /// The host said the copy is written: the hand-over names this file.
    Written(PathBuf),
    /// The copy is on its way and the host has not answered: a hand-over
    /// that can wait holds the message until the answer, or until `until`;
    /// one that cannot names no file.
    Pending { until: Instant },
    /// There is no copy to name: the hand-over says how much did not fit.
    Unnamed,
}

/// How many long messages' copies an agent host keeps, and one generation
/// remembers having sent: past it the host removes the oldest it wrote, and
/// one forgotten here is sent again.
pub const MAX_COPIES: usize = 64;

/// The name of message `msg`'s copy in the host's copies directory, `None`
/// for an id that is not one of the deck's (a token of letters, digits and
/// `-`).
pub fn copy_name(msg: &str) -> Option<String> {
    (!msg.is_empty()
        && msg.len() <= 128
        && msg.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    .then(|| format!("inbox-message-{msg}.md"))
}

#[derive(Default)]
struct SyncState {
    /// The last [`Mail::Sync`] number sent.
    next: u32,
    /// Each sync sent and not answered yet, by number, with when it went.
    sent: HashMap<u32, Instant>,
    /// When the newest sync that was answered went.
    answered: Option<Instant>,
    /// When a lapse check first asked about each attempt.
    asked: HashMap<(String, u32, u32), Instant>,
}

/// How many attempts' first asks one generation remembers; past it the
/// oldest are forgotten, which only makes their next ask wait for a newer
/// sync.
const MAX_ASKED: usize = 4096;

impl std::fmt::Debug for MailLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailLink")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl MailLink {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        end: Arc<LinkEnd>,
        version: Arc<AtomicU32>,
        generation: u32,
        pane_id: String,
        agent_id: String,
        instance: Option<PathBuf>,
    ) -> Arc<Self> {
        let link = Arc::new(Self {
            end,
            version,
            generation,
            pane_id,
            agent_id,
            instance,
            sync: Mutex::new(SyncState::default()),
            copies: Mutex::new(Copies::default()),
            evidence: Mutex::new(None),
        });
        registry().insert(
            (link.pane_id.clone(), link.agent_id.clone()),
            Arc::downgrade(&link),
        );
        link
    }

    /// Whether the host takes the deck's mail: link version
    /// [`MAIL_LINK_VERSION`] or later.
    pub fn carried(&self) -> bool {
        self.version.load(Ordering::SeqCst) >= MAIL_LINK_VERSION
    }

    fn push(&self, mail: Mail) -> io::Result<()> {
        if !self.carried() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "the agent host does not take the deck's mail",
            ));
        }
        self.end
            .push(Sequenced::Mail(mail))
            .map(|_| ())
            .map_err(|e| io::Error::new(io::ErrorKind::WouldBlock, e.to_string()))
    }

    /// This generation's number on its link.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The link carries frames to the host (`up`: a pump runs on a
    /// connection to it), or it does not: the host is being put to sleep,
    /// asleep, waking or being reconnected to (review R8-4).
    /// Qodo finding 13: a copy's [`COPY_WAIT`] counts only while the link
    /// is up, so a host that sleeps or takes a while to wake is not taken
    /// for one that failed to answer: when the link comes up again, every
    /// copy not yet answered gets its whole wait from then.
    pub fn set_link_up(&self, up: bool, now: Instant) {
        let mut copies = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        if up && copies.link_down {
            let Copies { sent, stored, .. } = &mut *copies;
            for (msg, at) in sent.iter_mut() {
                if !stored.contains(msg) {
                    *at = now;
                }
            }
        }
        copies.link_down = !up;
    }

    /// Whether the link cannot carry the copies now ([`Self::set_link_up`]).
    #[cfg(test)]
    pub fn link_down(&self) -> bool {
        self.copies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .link_down
    }

    /// The host said, at this generation's start, where it keeps long
    /// messages' copies.
    pub fn set_copies(&self, dir: PathBuf) {
        self.copies.lock().unwrap_or_else(|e| e.into_inner()).dir = Some(dir);
    }

    /// Have the host keep `text`, message `msg` whole, as a file in the
    /// agent's home, ahead of anything sent after it: the path the file has
    /// on the host once written, `None` when the host keeps no copies, did
    /// not say where, or the link has no room for it, now or ever (heavier
    /// than the daemon's log, or a frame past the largest one: review B3).
    /// Sent once per message while it is remembered, and again once the
    /// host says it could not write it. Whether a hand-over names it is
    /// [`Self::hand_over_name`]: only once the host said it is written
    /// (review Q9).
    pub fn copy(&self, msg: &str, text: impl FnOnce() -> String) -> Option<PathBuf> {
        let name = copy_name(msg)?;
        let mut copies = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        let path = copies.dir.as_ref()?.join(name);
        if copies.sent.iter().any(|(sent, _)| sent == msg) {
            return Some(path);
        }
        let pushed = self.push(Mail::Copy {
            generation: self.generation,
            msg: msg.to_string(),
            text: text(),
        });
        if let Err(error) = pushed {
            tracing::debug!(%error, "agent link: no room to send a long message's copy");
            return None;
        }
        copies.sent.push_back((msg.to_string(), Instant::now()));
        while copies.sent.len() > MAX_COPIES {
            if let Some((old, _)) = copies.sent.pop_front() {
                copies.stored.remove(&old);
            }
        }
        Some(path)
    }

    /// What a hand-over at `now` names for message `msg`, whose copy
    /// [`Self::copy`] sends first if it has not gone yet: the copy once the
    /// host said it is written; [`CopyName::Pending`] while the copy is on
    /// its way, within [`COPY_WAIT`] of sending it and not for a message
    /// the host already failed to keep while that failure is remembered (the
    /// newest [`MAX_COPIES`]); otherwise nothing.
    pub fn hand_over_name(
        &self,
        msg: &str,
        text: impl FnOnce() -> String,
        now: Instant,
    ) -> CopyName {
        let Some(path) = self.copy(msg, text) else {
            return CopyName::Unnamed;
        };
        let copies = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        if copies.stored.contains(msg) {
            return CopyName::Written(path);
        }
        if copies.failed.iter().any(|failed| failed == msg) {
            return CopyName::Unnamed;
        }
        match copies.sent.iter().find(|(sent, _)| sent == msg) {
            // The wait has not started: the link cannot carry the copy yet.
            Some(_) if copies.link_down => CopyName::Pending {
                until: now + COPY_WAIT,
            },
            Some((_, at)) if now < *at + COPY_WAIT => CopyName::Pending {
                until: *at + COPY_WAIT,
            },
            _ => CopyName::Unnamed,
        }
    }

    /// The host said what became of message `msg`'s copy ([`Mail::Copied`]).
    /// A copy written is named from now on; one that could not be is
    /// forgotten, so the next hand-over sends it again. An answer about a
    /// copy this generation did not send, or no longer remembers sending, is
    /// ignored either way (audit A4-1): what is kept is only ever an id
    /// [`Self::copy`] sent, which [`copy_name`] bounds.
    pub fn copied(&self, msg: &str, ok: bool) {
        let mut copies = self.copies.lock().unwrap_or_else(|e| e.into_inner());
        if !copies.sent.iter().any(|(sent, _)| sent == msg) {
            return;
        }
        if ok {
            copies.stored.insert(msg.to_string());
            copies.failed.retain(|failed| failed != msg);
        } else {
            tracing::debug!(
                msg,
                "agent link: the agent host could not keep a long message's copy"
            );
            copies.sent.retain(|(sent, _)| sent != msg);
            copies.stored.remove(msg);
            if !copies.failed.iter().any(|failed| failed == msg) {
                copies.failed.push_back(msg.to_string());
                while copies.failed.len() > MAX_COPIES {
                    copies.failed.pop_front();
                }
            }
        }
    }

    /// The host sent a record the agent published in `generation`'s spool:
    /// write it into the daemon's spool of this generation, where the
    /// receipt engine admits it only on the cap it issued. A record for
    /// another generation, or one that is not a record, is dropped.
    pub fn record(
        &self,
        generation: u32,
        msg: &str,
        a: u32,
        e: u32,
        stage: crate::inbox_receipt::RecordStage,
        cap: &str,
    ) {
        if generation != self.generation {
            tracing::warn!(
                generation,
                ours = self.generation,
                "agent link: dropped a receipt record for another generation"
            );
            return;
        }
        let Some(instance) = self.instance.as_deref() else {
            return;
        };
        let body = RecordBody {
            msg: msg.to_string(),
            a,
            e,
            stage,
            cap: cap.to_string(),
        };
        // Audit H2: checked before anything is written on this machine, so
        // an agent publishing records for attempts the deck never issued, or
        // on caps it was not given, makes no file and no work here.
        let check = self
            .evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // No evidence yet means no attempt was issued yet.
        let admitted = check.map_or(Admission::NotIssued, |check| check(&body));
        if !matches!(admitted, Admission::Admitted | Admission::Duplicate) {
            tracing::debug!(
                ?admitted,
                "agent link: dropped a receipt record for no attempt this generation issued on its cap"
            );
            return;
        }
        let Some(cap) = Cap::from_hex(cap) else {
            tracing::warn!("agent link: dropped a receipt record with a malformed cap");
            return;
        };
        let key = body.key();
        let written = GenerationSpool::open(
            instance,
            &crate::inbox::encode_token(&self.pane_id),
            &crate::inbox::encode_token(&self.agent_id),
        )
        .and_then(|spool| spool.publish(&key, &cap));
        match written {
            Ok(()) => {}
            // Sent again (a sync after the record already came): the first
            // one stands, as a record never changes.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => tracing::warn!(
                %error,
                "agent link: could not keep a receipt record from an agent in Substrate"
            ),
        }
    }

    /// The host answered sync `n`: every record published before it went
    /// is in the daemon's spool now.
    pub fn synced(&self, n: u32) {
        let mut sync = self.lock_sync();
        if let Some(sent) = sync.sent.remove(&n) {
            // Syncs are answered in order; any older one still waiting was
            // overtaken by this answer.
            sync.sent.retain(|_, at| *at > sent);
            if sync.answered.is_none_or(|answered| answered < sent) {
                sync.answered = Some(sent);
            }
        }
    }

    fn lock_sync(&self) -> std::sync::MutexGuard<'_, SyncState> {
        self.sync.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl SpoolMirror for MailLink {
    fn caps(&self, msg: &str, a: u32, e: u32, caps: &AttemptCaps) -> io::Result<()> {
        self.push(Mail::Caps {
            generation: self.generation,
            msg: msg.to_string(),
            a,
            e,
            handed: caps.handed.hex(),
            commit: caps.commit.hex(),
        })
    }

    fn revoke(&self, msg: &str, a: u32, e: u32) -> io::Result<()> {
        self.push(Mail::Revoke {
            generation: self.generation,
            msg: msg.to_string(),
            a,
            e,
        })
    }

    fn remove(&self, msg: &str, a: u32, e: u32) -> io::Result<()> {
        self.lock_sync().asked.remove(&(msg.to_string(), a, e));
        if !self.carried() {
            return Ok(());
        }
        self.push(Mail::Remove {
            generation: self.generation,
            msg: msg.to_string(),
            a,
            e,
        })
    }

    fn covers(&self, msg: &str, a: u32, e: u32, now: Instant) -> bool {
        let mut sync = self.lock_sync();
        let key = (msg.to_string(), a, e);
        if !sync.asked.contains_key(&key) && sync.asked.len() >= MAX_ASKED {
            let oldest = sync
                .asked
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                sync.asked.remove(&oldest);
            }
        }
        let first = *sync.asked.entry(key.clone()).or_insert(now);
        if sync.answered.is_some_and(|answered| answered >= first) {
            sync.asked.remove(&key);
            return true;
        }
        // One sync in flight that went after the first ask is enough.
        if sync.sent.values().any(|at| *at >= first) {
            return false;
        }
        sync.next = sync.next.wrapping_add(1);
        let n = sync.next;
        drop(sync);
        let pushed = self.push(Mail::Sync {
            generation: self.generation,
            n,
        });
        if pushed.is_ok() {
            self.lock_sync().sent.insert(n, now);
        }
        false
    }

    fn evidence(&self, check: RecordCheck) {
        *self.evidence.lock().unwrap_or_else(|e| e.into_inner()) = Some(check);
    }
}

impl Drop for MailLink {
    fn drop(&mut self) {
        let mut registry = registry();
        let key = (self.pane_id.clone(), self.agent_id.clone());
        if registry.get(&key).is_some_and(|w| w.strong_count() == 0) {
            registry.remove(&key);
        }
    }
}

/// PRD #2662 M3: the process that opened a hook connection on an agent
/// host, as the host read it at the accept: its pid there, the agent's own
/// process, and the ancestry between, nearest first. The daemon's hook
/// socket is told it on the connection's first line ([`PEER_LINE_TYPE`]),
/// and decides with it whom it admits as the agent's receiver, as it decides
/// with its own process table for a local agent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemotePeer {
    pub root: Option<u32>,
    pub chain: Vec<PeerProc>,
}

/// The `message_type` of the line a relay writes first on a hook
/// connection whose host said who opened it. The daemon's hook socket takes
/// it only as the first line of a connection its own process made.
pub const PEER_LINE_TYPE: &str = "agent_link_peer";

impl RemotePeer {
    /// The line that tells the daemon's hook socket.
    pub fn line(&self) -> Option<Vec<u8>> {
        let mut value = serde_json::to_value(self).ok()?;
        value.as_object_mut()?.insert(
            "message_type".into(),
            serde_json::Value::String(PEER_LINE_TYPE.into()),
        );
        let mut bytes = serde_json::to_vec(&value).ok()?;
        bytes.push(b'\n');
        Some(bytes)
    }

    /// The peer [`Self::line`] names, when `line` is one.
    pub fn from_line(line: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        if value.get("message_type").and_then(|t| t.as_str()) != Some(PEER_LINE_TYPE) {
            return None;
        }
        serde_json::from_value(value).ok()
    }

    /// The process that opened the connection.
    pub fn pid(&self) -> Option<u32> {
        self.chain.first().map(|p| p.pid)
    }

    /// `pid`'s parent, as the host read it.
    pub fn parent_of(&self, pid: u32) -> Option<u32> {
        self.chain.iter().find(|p| p.pid == pid).map(|p| p.ppid)
    }

    /// `pid`'s executable, as the host read it.
    pub fn executable_of(&self, pid: u32) -> Option<PathBuf> {
        self.chain
            .iter()
            .find(|p| p.pid == pid)
            .and_then(|p| p.exe.as_deref())
            .map(PathBuf::from)
    }
}

type Registry = HashMap<(String, String), Weak<MailLink>>;

static REGISTRY: std::sync::LazyLock<Mutex<Registry>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(|e| e.into_inner())
}

/// The far copy of `agent_id`'s spool in `pane_id`, when that generation
/// runs on an agent host: what the inbox attaches to the generation's spool
/// ([`GenerationSpool::with_mirror`]).
pub fn mirror_for(pane_id: &str, agent_id: &str) -> Option<Arc<dyn SpoolMirror>> {
    Some(link_for(pane_id, agent_id)? as Arc<dyn SpoolMirror>)
}

/// `agent_id`'s link in `pane_id`, while it lives. The registry's lock is
/// released before this returns (audit A4-2): the handle it hands back can
/// be the generation's last, and dropping that one runs [`MailLink`]'s
/// `Drop`, which takes the same lock. Every lookup goes through here, so no
/// caller drops a link while the lock is held.
fn link_for(pane_id: &str, agent_id: &str) -> Option<Arc<MailLink>> {
    let weak = registry()
        .get(&(pane_id.to_string(), agent_id.to_string()))
        .cloned();
    weak?.upgrade()
}

/// Whether `agent_id` in `pane_id` runs on an agent host, whatever its link
/// version: a path on this machine names nothing it can read.
pub fn on_agent_host(pane_id: &str, agent_id: &str) -> bool {
    link_for(pane_id, agent_id).is_some()
}

/// [`MailLink::hand_over_name`] for `agent_id` in `pane_id`, now:
/// [`CopyName::Unnamed`] when it runs on no agent host. `text` is made only
/// when the copy is sent.
pub fn copy_for(
    pane_id: &str,
    agent_id: &str,
    msg: &str,
    text: impl FnOnce() -> String,
) -> CopyName {
    match link_for(pane_id, agent_id) {
        Some(link) => link.hand_over_name(msg, text, Instant::now()),
        None => CopyName::Unnamed,
    }
}

/// Whether `agent_id` in `pane_id` runs on an agent host whose link takes
/// the deck's mail.
pub fn carried_for(pane_id: &str, agent_id: &str) -> bool {
    link_for(pane_id, agent_id).is_some_and(|link| link.carried())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_link::log::Bound;
    use spec::spec;

    fn link(version: u32) -> (Arc<MailLink>, Arc<LinkEnd>) {
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let link = MailLink::new(
            Arc::clone(&end),
            Arc::new(AtomicU32::new(version)),
            2,
            format!(
                "pane-{version}-{}",
                crate::agent_link::random_hex(4).unwrap()
            ),
            "agent".into(),
            None,
        );
        (link, end)
    }

    fn sent(end: &LinkEnd) -> Vec<Mail> {
        end.with_out(|out| {
            out.after(0)
                .filter_map(|(_, body)| match body {
                    Sequenced::Mail(mail) => Some(mail.clone()),
                    _ => None,
                })
                .collect()
        })
    }

    /// An absent record is absence only once a sync sent after the first
    /// ask has been answered; until then one sync is in flight, not one per
    /// ask.
    #[test]
    fn absence_waits_for_a_sync_sent_after_the_first_ask() {
        let (link, end) = link(MAIL_LINK_VERSION);
        let t0 = Instant::now();
        assert!(!link.covers("m-1", 1, 1, t0));
        assert!(!link.covers("m-1", 1, 1, t0 + std::time::Duration::from_millis(5)));
        let syncs: Vec<u32> = sent(&end)
            .into_iter()
            .filter_map(|m| match m {
                Mail::Sync { n, .. } => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(syncs, vec![1], "one sync in flight");
        link.synced(1);
        assert!(link.covers("m-1", 1, 1, t0 + std::time::Duration::from_millis(9)));
        // A later ask about another attempt needs a newer sync.
        let later = t0 + std::time::Duration::from_secs(1);
        assert!(!link.covers("m-2", 1, 1, later));
    }

    /// A host on an older link version is sent no mail, and a write for the
    /// agent fails rather than claiming to have reached it.
    #[test]
    fn an_older_host_is_sent_no_mail() {
        let (link, end) = link(3);
        let caps = AttemptCaps {
            handed: Cap([1; 16]),
            commit: Cap([2; 16]),
        };
        assert!(link.caps("m-1", 1, 1, &caps).is_err());
        assert!(link.revoke("m-1", 1, 1).is_err());
        assert!(!link.covers("m-1", 1, 1, Instant::now()));
        assert!(sent(&end).is_empty());
        assert!(!carried_for(&link.pane_id, "agent"));
    }

    /// A long message's copy is sent once the host said where it keeps
    /// them, once per message, and named by the file it will be on the
    /// host; before that, or for an id that is not the deck's, nothing is
    /// sent and no file is named.
    #[test]
    fn a_copy_goes_once_and_names_the_hosts_file() {
        let (link, end) = link(MAIL_LINK_VERSION);
        assert_eq!(link.copy("m-1", || "whole".into()), None);
        assert!(sent(&end).is_empty());
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        assert_eq!(link.copy("m/../x", || "whole".into()), None);
        let path = link.copy("m-1", || "whole".into());
        assert_eq!(
            path,
            Some(PathBuf::from(
                "/home/agent/.dot-agent-deck/inbox-message-m-1.md"
            ))
        );
        let again = link.copy("m-1", || panic!("not made again"));
        assert_eq!(again, path);
        assert_eq!(
            sent(&end),
            vec![Mail::Copy {
                generation: 2,
                msg: "m-1".into(),
                text: "whole".into(),
            }]
        );
    }

    /// A host on an older link version is sent no copy, and none is named.
    #[test]
    fn an_older_host_is_sent_no_copy() {
        let (link, end) = link(3);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        assert_eq!(link.copy("m-1", || "whole".into()), None);
        assert!(sent(&end).is_empty());
    }

    /// Scenario: The inbox hands a long message to an agent in Substrate. The first hand-over sends the host the message's copy and is told to wait for the host's answer, a few seconds at most, after which it names no file; the host then says the copy failed, so the next hand-over sends it again, names no file and is not told to wait again; once the host says the copy is written, hand-overs name its file and send nothing more.
    #[spec("substrate/mail/014")]
    #[test]
    fn mail_014_a_copy_is_named_only_once_the_host_says_it_is_there() {
        let (link, end) = link(MAIL_LINK_VERSION);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        let pane = link.pane_id.clone();
        let file = PathBuf::from("/home/agent/.dot-agent-deck/inbox-message-m-1.md");
        let copies = |end: &LinkEnd| {
            sent(end)
                .into_iter()
                .filter(|mail| matches!(mail, Mail::Copy { .. }))
                .count()
        };
        let CopyName::Pending { until } = copy_for(&pane, "agent", "m-1", || "whole".into()) else {
            panic!("a hand-over waits for the host's answer before naming the copy");
        };
        assert_eq!(copies(&end), 1, "sent ahead of the hand-over");
        let now = Instant::now();
        assert!(
            until > now && until <= now + COPY_WAIT,
            "it waits {COPY_WAIT:?} at most"
        );
        assert_eq!(
            link.hand_over_name("m-1", || panic!("not sent again while on its way"), now),
            CopyName::Pending { until }
        );
        assert_eq!(
            link.hand_over_name("m-1", || panic!("not sent again"), until),
            CopyName::Unnamed,
            "past the wait, the hand-over names no file"
        );
        assert_eq!(copies(&end), 1);

        link.copied("m-1", false);
        assert_eq!(
            link.hand_over_name("m-1", || "whole".into(), Instant::now()),
            CopyName::Unnamed,
            "a copy the host could not write is not named, nor waited for again"
        );
        assert_eq!(copies(&end), 2, "and is sent again");

        link.copied("m-1", true);
        assert_eq!(
            copy_for(&pane, "agent", "m-1", || panic!(
                "not sent again once there"
            )),
            CopyName::Written(file)
        );
        assert_eq!(copies(&end), 2);
        assert_eq!(
            copy_for("no-such-pane", "agent", "m-1", || panic!(
                "no host to send it to"
            )),
            CopyName::Unnamed
        );
    }

    /// Scenario: A long message is handed to an agent in Substrate whose host is asleep. Its copy is sent ahead and the hand-over waits for the host's answer for as long as the host is asleep or waking, however long that takes; once the link is up again the host has its usual few seconds to answer, after which the hand-over names no file (Qodo finding 13).
    #[test]
    fn a_copys_wait_starts_once_the_link_can_carry_it() {
        let (link, _end) = link(MAIL_LINK_VERSION);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        let start = Instant::now();
        link.set_link_up(false, start);
        let CopyName::Pending { .. } = link.hand_over_name("m-1", || "whole".into(), start) else {
            panic!("a hand-over waits for the host's answer");
        };
        // Asleep, then waking for a minute: still waiting, not given up.
        let woken = start + Duration::from_secs(60);
        assert!(
            matches!(
                link.hand_over_name("m-1", || panic!("not sent again"), woken),
                CopyName::Pending { .. }
            ),
            "the wait does not run while the link cannot carry the copy"
        );
        link.set_link_up(true, woken);
        let CopyName::Pending { until } = link.hand_over_name(
            "m-1",
            || panic!("not sent again"),
            woken + Duration::from_secs(1),
        ) else {
            panic!("the host has its few seconds once the link is up");
        };
        assert_eq!(until, woken + COPY_WAIT);
        assert_eq!(
            link.hand_over_name("m-1", || panic!("not sent again"), until),
            CopyName::Unnamed,
            "past the wait on a link that is up, the hand-over names no file"
        );
    }

    /// Scenario: The inbox hands a long message to an agent in Substrate while the agent's generation ends: the only other holder of the generation's mail link lets it go during the hand-over, so the hand-over's own handle is the last one. The hand-over returns within seconds, and the link is forgotten, rather than the inbox locking up on the mail links' registry.
    #[spec("substrate/mail/017")]
    #[test]
    fn mail_017_a_hand_over_holding_the_last_handle_does_not_lock_up() {
        let (link, _end) = link(MAIL_LINK_VERSION);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        let pane = link.pane_id.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let looked_up = pane.clone();
        std::thread::spawn(move || {
            let mut held = Some(link);
            let named = copy_for(&looked_up, "agent", "m-1", move || {
                // The generation ends while the copy is being sent: the
                // hand-over's handle is now the only one.
                drop(held.take());
                "whole".into()
            });
            let _ = done_tx.send(named);
        });
        let named = done_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the hand-over locked up on the registry when its handle was the last one");
        assert!(matches!(named, CopyName::Pending { .. }), "{named:?}");
        assert!(!on_agent_host(&pane, "agent"), "the link is forgotten");
        assert!(!carried_for(&pane, "agent"));
    }

    /// Scenario: An agent host says that copies the deck never sent could not be written: one under a name the deck would never use, kilobytes long, and many under short names. The deck keeps none of them, so a copy it did send and the host failed to write is still remembered as failed, and a later hand-over of that message is not told to wait for it.
    #[spec("substrate/mail/018")]
    #[test]
    fn mail_018_a_failure_for_a_copy_never_sent_is_ignored() {
        let (link, _end) = link(MAIL_LINK_VERSION);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        assert!(link.copy("m-1", || "whole".into()).is_some());
        link.copied("m-1", false);
        let huge = "x".repeat(64 * 1024);
        link.copied(&huge, false);
        for n in 0..(MAX_COPIES * 2) {
            link.copied(&format!("m-never-{n}"), false);
        }
        {
            let copies = link.copies.lock().unwrap();
            assert_eq!(
                copies.failed.iter().cloned().collect::<Vec<_>>(),
                vec!["m-1".to_string()],
                "only the failure of a copy the deck sent is kept"
            );
        }
        assert_eq!(
            link.hand_over_name("m-1", || "whole".into(), Instant::now()),
            CopyName::Unnamed,
            "the failed copy is still not waited for"
        );
    }

    /// The registry hands the inbox the generation's mirror while its link
    /// lives, and forgets it after.
    #[test]
    fn the_mirror_is_found_while_the_link_lives() {
        let (link, _end) = link(MAIL_LINK_VERSION);
        let pane = link.pane_id.clone();
        assert!(mirror_for(&pane, "agent").is_some());
        assert!(carried_for(&pane, "agent"));
        drop(link);
        assert!(mirror_for(&pane, "agent").is_none());
    }

    /// `substrate/mail/006`: a long message's copy never goes in a frame the
    /// link cannot hold or deliver (review B3): one heavier than the daemon's
    /// log is not sent, even on an empty log, so the hand-over falls back to
    /// saying how much did not fit rather than wedging the link on a frame the
    /// host refuses forever. An entry whose JSON would pass the largest frame
    /// is refused by the log itself
    /// (`log::tests::a_start_whose_frame_is_too_large_never_fits`, review NN3).
    ///
    /// Scenario: On an empty link, ask for the copy of a message larger than the daemon's link log: it is not sent and names no file. Then ask for a copy of control characters just inside the log's bound, whose escaped JSON is six times its text: it is sent exactly when its frame fits the largest frame, every frame pushed fits that frame, and a small copy is still sent. (A copy inside the log's bound always fits a frame; the log's own test covers an entry whose frame does not.)
    #[spec("substrate/mail/006")]
    #[test]
    fn mail_006_a_copy_too_big_for_the_link_is_not_sent() {
        use crate::agent_link::frame::{Frame, MAX_FRAME_BYTES};
        use crate::agent_link::log::DAEMON_LOG_BYTES;
        let (link, end) = link(MAIL_LINK_VERSION);
        link.set_copies(PathBuf::from("/home/agent/.dot-agent-deck"));
        let heavy = "x".repeat(DAEMON_LOG_BYTES + 1);
        assert_eq!(link.copy("m-heavy", || heavy), None);
        // Under the log's weight, but six bytes of JSON for each one here.
        let escaped = "\u{1}".repeat(DAEMON_LOG_BYTES - 4096);
        let frame = Frame::Seq(
            1,
            Sequenced::Mail(Mail::Copy {
                generation: 2,
                msg: "m-escaped".into(),
                text: escaped.clone(),
            }),
        );
        let fits = frame.encode().len() <= MAX_FRAME_BYTES;
        let sent_escaped = link.copy("m-escaped", || escaped).is_some();
        assert_eq!(sent_escaped, fits, "sent exactly when its frame fits");
        assert!(
            sent(&end).iter().all(|mail| match mail {
                Mail::Copy { text, .. } => text.len() <= DAEMON_LOG_BYTES,
                _ => true,
            }),
            "nothing heavier than the log went"
        );
        end.with_out(|out| {
            for (seq, body) in out.after(0) {
                let len = Frame::Seq(*seq, body.clone()).encode().len();
                assert!(len <= MAX_FRAME_BYTES, "a {len}-byte frame went");
            }
        });
        assert!(link.copy("m-small", || "whole".into()).is_some());
    }

    /// Scenario: An agent host relays receipt records for one generation before the deck has issued anything, then three after it issued one attempt: one for that attempt on its cap, one for an attempt it never issued, and one on a cap it never gave. The daemon keeps only the record for the issued attempt on its cap, and makes no file for any other.
    #[spec("substrate/mail/011")]
    #[test]
    fn mail_011_the_daemon_keeps_only_records_for_attempts_it_issued() {
        use crate::inbox_receipt::{EvidenceStore, RecordKey, RecordStage, Spool};
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let spool = Spool::start(&base).unwrap();
        let end = Arc::new(LinkEnd::new(Bound::DAEMON));
        let pane = format!("pane-{}", crate::agent_link::random_hex(4).unwrap());
        let link = MailLink::new(
            Arc::clone(&end),
            Arc::new(AtomicU32::new(MAIL_LINK_VERSION)),
            2,
            pane.clone(),
            "agent".into(),
            Some(spool.instance_path()),
        );
        let _generation = spool
            .generation(
                &crate::inbox::encode_token(&pane),
                &crate::inbox::encode_token("agent"),
            )
            .unwrap();
        let committed = RecordStage::Committed;
        let records = |base: &std::path::Path| -> Vec<String> {
            walk(base)
                .into_iter()
                .filter_map(|p| p.file_name()?.to_str().map(str::to_string))
                .filter(|n| RecordKey::parse(n).is_some())
                .collect()
        };
        // Before the inbox attached its evidence, nothing was issued.
        link.record(2, "m-early", 1, 1, committed, &Cap([6; 16]).hex());
        assert!(records(&base).is_empty(), "{:?}", records(&base));
        let store = Arc::new(Mutex::new(EvidenceStore::default()));
        let caps = store.lock().unwrap().issue("m-1", 1, 1).unwrap();
        let checked = Arc::clone(&store);
        link.evidence(Arc::new(move |body| checked.lock().unwrap().check(body)));
        link.record(2, "m-1", 1, 1, committed, &caps.commit.hex());
        link.record(2, "m-never", 1, 1, committed, &caps.commit.hex());
        link.record(2, "m-1", 1, 1, RecordStage::Handed, &Cap([5; 16]).hex());
        let kept = RecordKey {
            msg: "m-1".into(),
            a: 1,
            e: 1,
            stage: committed,
        };
        assert_eq!(records(&base), vec![kept.file_name()]);
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                out.extend(walk(&path));
            } else {
                out.push(path);
            }
        }
        out
    }
}
