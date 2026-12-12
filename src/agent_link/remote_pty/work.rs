//! PRD #2662 M5b: the daemon's end of an agent's project.
//!
//! **Out:** the host asks for the bundle its `START` named over a logical
//! connection ([`ConnKind::BundleIn`]); [`Core::send_bundle`] answers it from
//! the plan's file. It is read by position, so a restart that asks again gets
//! it whole.
//!
//! **Back:** [`WorkState`] is one agent's project and what came back of it.
//! One task per session ([`Core::return_work`]) asks the host for the work
//! and keeps it in the project's repository
//! ([`crate::substrate::saved_work`]); whoever wants the work returned asks
//! that task ([`WorkState::ask`]), so two returns never overlap and an ask
//! made while one runs gets one that started after it. No lock is held while
//! the host, git or a file answers. A return that failed keeps the time of
//! the last one that did not.
//!
//! [`ConnKind::BundleIn`]: crate::agent_link::frame::ConnKind::BundleIn

use std::io::Write as _;
use std::os::unix::fs::FileExt as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, oneshot, watch};

use super::{Core, LinkState, RemoteLaunch, WakeTrigger};
use crate::agent_link::frame::{CONN_CHUNK, Frame, Returned, Sequenced, WorkAsk, unix_now};
use crate::substrate::saved_work::{self, SavedRef, clock};
use crate::substrate::work::CheckoutPlan;

/// How long one piece of a bundle waits for room in the log before the
/// daemon looks again at whether its generation still runs.
const ROOM_TICK: Duration = Duration::from_secs(5);

/// How often the work of an agent that did something comes back without
/// anyone asking: an agent whose turns the deck cannot see end, and a long
/// turn.
const RETURN_EVERY: Duration = Duration::from_secs(300);

/// How soon a return that failed is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long the host may take to start answering an ask: git reads the
/// project first.
const FIRST_BYTE: Duration = Duration::from_secs(120);

/// How long the host may then pause.
const STALL: Duration = Duration::from_secs(60);

/// The longest first line of an answer.
const MAX_LINE: usize = 1 << 20;

/// How often a wait for the link looks at it again.
const CONNECT_TICK: Duration = Duration::from_millis(200);

/// The longest an agent's stop waits for its last return.
pub const STOP_LIMIT: Duration = Duration::from_secs(30);

/// One agent's project, and what came back of it.
pub(super) struct WorkState {
    pub(super) plan: CheckoutPlan,
    inner: Mutex<Inner>,
    /// The answer to the ask that is out. Apart from [`Self::inner`], since
    /// its file is written under it: only the link's frames and the wait for
    /// them take it, never a client.
    arriving: Mutex<Option<Arriving>>,
    /// Wakes the task that returns the work.
    asked: Notify,
    /// How many asks are answered; closed once nobody answers any more.
    answered: watch::Sender<u64>,
}

#[derive(Default)]
struct Inner {
    /// The agent started in its checkout at least once.
    started: bool,
    pane: String,
    /// The newest ask, the newest one a return was started for, and the
    /// newest one answered.
    asked: u64,
    taken: u64,
    done: u64,
    closed: bool,
    req: u32,
    /// Where this agent's work is kept, once any came back.
    prefix: Option<String>,
    refs: Vec<SavedRef>,
    /// When the newest work that was kept was asked for, in Unix seconds.
    saved_at: Option<u64>,
    /// The link's activity count then.
    saved_mark: u64,
    /// Why the latest return failed; `None` once one succeeds.
    error: Option<String>,
}

/// The answer to the ask that is out.
struct Arriving {
    req: u32,
    conn: Option<u32>,
    /// The first line, until it is whole.
    line: Vec<u8>,
    returned: Option<Returned>,
    bundle: tempfile::NamedTempFile,
    bytes: u64,
    /// The most the daemon takes.
    max: u64,
    /// Counts each frame, for the wait's limits.
    frames: watch::Sender<u64>,
    done: oneshot::Sender<Result<(Returned, tempfile::NamedTempFile), String>>,
}

impl Arriving {
    /// The next bytes of the answer.
    fn take(&mut self, mut bytes: &[u8]) -> Result<(), String> {
        if self.returned.is_none() {
            let end = bytes.iter().position(|b| *b == b'\n');
            let (line, rest) = match end {
                Some(end) => (&bytes[..end], &bytes[end + 1..]),
                None => (bytes, &[][..]),
            };
            if self.line.len() + line.len() > MAX_LINE {
                return Err("the agent's sandbox sent an answer the deck cannot read".into());
            }
            self.line.extend_from_slice(line);
            if end.is_none() {
                return Ok(());
            }
            let returned: Returned = serde_json::from_slice(&self.line).map_err(|e| {
                format!("the agent's sandbox sent an answer the deck cannot read: {e}")
            })?;
            let announced = returned.bundle.unwrap_or(0);
            let ours = returned.req == self.req;
            self.returned = Some(returned);
            if !ours {
                return Err("an answer to an earlier ask".into());
            }
            if announced > self.max {
                return Err("the agent's sandbox sent more than the deck takes".into());
            }
            bytes = rest;
        }
        let announced = self.returned.as_ref().and_then(|r| r.bundle).unwrap_or(0);
        self.bytes += bytes.len() as u64;
        if self.bytes > announced {
            return Err("the agent's sandbox sent more than it said".into());
        }
        self.bundle
            .write_all(bytes)
            .map_err(|e| format!("it cannot be kept on the deck's machine: {e}"))
    }

    /// Whether the answer is all here.
    fn whole(&self) -> Result<(), String> {
        match &self.returned {
            Some(returned) if returned.bundle.unwrap_or(0) == self.bytes => Ok(()),
            _ => Err("the agent's sandbox stopped sending it before the end".into()),
        }
    }
}

/// What an agent's work looks like to a client.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkView {
    pub saved_at: Option<u64>,
    pub error: Option<String>,
    /// Where it is kept, and what is there.
    pub prefix: Option<String>,
    pub refs: Vec<SavedRef>,
    pub repo: std::path::PathBuf,
}

/// What a wait that ran out says.
fn late(limit: Duration) -> String {
    format!("it did not come back within {} seconds", limit.as_secs())
}

/// Run `work`, which waits for git and files, off the session's executor.
async fn off_the_executor<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

impl WorkState {
    pub(super) fn new(plan: CheckoutPlan) -> Self {
        Self {
            plan,
            inner: Mutex::default(),
            arriving: Mutex::default(),
            asked: Notify::new(),
            answered: watch::channel(0).0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_arriving(&self) -> std::sync::MutexGuard<'_, Option<Arriving>> {
        self.arriving.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `pane`'s agent started in its checkout: there is work to bring back.
    pub(super) fn started(&self, pane: Option<String>) {
        let mut inner = self.lock();
        inner.started = true;
        inner.pane = pane.unwrap_or_default();
    }

    /// Nobody answers asks any more: the session ended.
    pub(super) fn close(&self) {
        self.lock().closed = true;
        self.answered.send_modify(|_| {});
    }

    /// Ask for a return that starts after now; the number to wait for. Asks
    /// made while one runs share the next.
    fn ask(&self) -> u64 {
        let ticket = {
            let mut inner = self.lock();
            if inner.asked <= inner.taken {
                inner.asked = inner.taken + 1;
            }
            inner.asked
        };
        self.asked.notify_one();
        ticket
    }

    /// Whether a return runs or is asked for.
    fn in_flight(&self) -> bool {
        let inner = self.lock();
        !inner.closed && inner.asked > inner.done
    }

    /// Whether the agent did nothing since its work was last kept, its
    /// session's activity count being `mark`.
    fn all_kept(&self, mark: u64) -> bool {
        let inner = self.lock();
        inner.error.is_none() && inner.saved_at.is_some() && inner.saved_mark == mark
    }

    /// What the return numbered `ticket`, asked for at `at` and activity
    /// count `mark`, came to.
    fn finished(&self, ticket: u64, at: u64, mark: u64, kept: Result<(), String>) {
        {
            let mut inner = self.lock();
            match kept {
                Ok(()) => {
                    inner.saved_at = Some(at);
                    inner.saved_mark = mark;
                    inner.error = None;
                }
                Err(why) => inner.error = Some(why),
            }
            inner.done = ticket;
        }
        *self.lock_arriving() = None;
        self.answered.send_modify(|done| *done = ticket);
    }

    /// Wait until the ask `ticket` is answered: why the work was not kept,
    /// when it was not.
    async fn answer(&self, ticket: u64) -> Result<(), String> {
        let mut answered = self.answered.subscribe();
        loop {
            {
                let inner = self.lock();
                if inner.done >= ticket {
                    return inner.error.clone().map_or(Ok(()), Err);
                }
                if inner.closed {
                    return Err("the agent's sandbox is gone".into());
                }
            }
            if answered.changed().await.is_err() {
                return Err("the agent's sandbox is gone".into());
            }
        }
    }

    /// The return an agent that ended by itself leaves behind.
    pub(super) async fn last_return(&self) -> Result<(), String> {
        tokio::time::timeout(STOP_LIMIT, self.answer(self.ask()))
            .await
            .unwrap_or_else(|_| Err(late(STOP_LIMIT)))
    }

    pub(super) fn view(&self) -> WorkView {
        let inner = self.lock();
        WorkView {
            saved_at: inner.saved_at,
            error: inner.error.clone(),
            refs: inner.refs.clone(),
            prefix: inner.prefix.clone(),
            repo: self.plan.repo.clone(),
        }
    }

    /// What outlives the agent, for the last line of its pane when its
    /// sandbox is gone; `None` when it never started.
    pub(super) fn left(&self) -> Option<String> {
        let inner = self.lock();
        if !inner.started {
            return None;
        }
        Some(match (inner.saved_at, &inner.prefix) {
            (Some(at), Some(prefix)) => format!(
                "its work up to {} is in {prefix} of {}",
                clock(at),
                self.plan.repo.display()
            ),
            _ => "none of its work had come back".to_string(),
        })
    }
}

impl RemoteLaunch {
    /// The agent's work on its project; `None` for one without a project.
    pub fn work(&self) -> Option<WorkView> {
        self.work.as_ref().map(|work| work.view())
    }

    /// The agent's turn ended: bring its work back, in the background.
    pub fn work_turn_ended(&self) {
        if let (Some(work), Some(_)) = (&self.work, self.live_session())
            && work.lock().started
        {
            work.ask();
        }
    }

    /// Bring the agent's work back now and wait for it, at most `limit`:
    /// `Ok` once everything it did until this call is in the deck's
    /// repository, and for an agent with no project. A sleeping agent is
    /// woken for it, unless it did nothing since its work was last kept.
    pub async fn save_work(&self, limit: Duration) -> Result<(), String> {
        let Some(work) = &self.work else {
            return Ok(());
        };
        if !work.lock().started {
            return Ok(());
        }
        let Some(session) = self.live_session() else {
            return Err("the agent's sandbox is gone".into());
        };
        let core = Arc::clone(&session.core);
        // Not for a wake, which may be what keeps the session.
        drop(session);
        let saved = async {
            if core.link_state() != LinkState::Connected {
                // Nothing it did is missing, asleep or cut off.
                if work.all_kept(core.activity_mark()) {
                    return Ok(());
                }
                if core.is_sleeping() {
                    core.wake(WakeTrigger::Person);
                }
                while core.link_state() != LinkState::Connected {
                    if work.lock().closed {
                        return Err("the agent's sandbox is gone".into());
                    }
                    tokio::time::sleep(CONNECT_TICK).await;
                }
            }
            work.answer(work.ask()).await
        };
        tokio::time::timeout(limit, saved)
            .await
            .unwrap_or_else(|_| Err(late(limit)))
    }
}

impl RemoteLaunch {
    /// What stopping the agent now would lose, once its last work had
    /// [`STOP_LIMIT`] to come back; `None` when that is nothing: it came
    /// back, the agent has no project, or its sandbox is gone already.
    pub async fn unsaved_work(&self) -> Option<String> {
        let why = self.save_work(STOP_LIMIT).await.err()?;
        self.lost(&why)
    }

    /// What stopping the agent loses when its work could not be brought back
    /// because of `why`; `None` when its sandbox is gone already.
    pub fn lost(&self, why: &str) -> Option<String> {
        let work = self.work.as_ref()?;
        if work.lock().closed || self.live_session().is_none() {
            return None;
        }
        Some(match self.work()?.saved_at {
            Some(at) => format!(
                "the agent's work since {} is not saved ({why}), and stopping it now loses that \
                 work",
                clock(at)
            ),
            None => format!(
                "none of the agent's work is saved ({why}), and stopping it now loses all of it"
            ),
        })
    }
}

impl Core {
    /// Bring the agent's work back whenever it is asked for, and by itself
    /// every [`RETURN_EVERY`] while the agent does something, until the
    /// session ends.
    pub(super) async fn return_work(self: Arc<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        loop {
            let failed = work.lock().error.is_some();
            let pause = if failed { RETRY_AFTER } else { RETURN_EVERY };
            tokio::select! {
                () = work.asked.notified() => {}
                () = tokio::time::sleep(pause) => {
                    let due = work.lock().started
                        && self.link_state() == LinkState::Connected
                        && !self.preparing()
                        && !work.all_kept(self.activity_mark());
                    if !due {
                        continue;
                    }
                    work.ask();
                }
            }
            let ticket = {
                let mut inner = work.lock();
                if inner.asked <= inner.done {
                    continue;
                }
                inner.taken = inner.asked;
                inner.taken
            };
            let (at, mark) = (unix_now(), self.activity_mark());
            let kept = self.bring_back(&work).await;
            if let Err(why) = &kept {
                tracing::warn!(why, host = %self.transport.describe(), "agent link: the agent's work did not come back");
            }
            work.finished(ticket, at, mark, kept);
            self.poke_watcher();
        }
    }

    /// One return: ask, receive, keep.
    async fn bring_back(self: &Arc<Self>, work: &Arc<WorkState>) -> Result<(), String> {
        if self.link_state() != LinkState::Connected {
            return Err("the deck is not connected to the agent's sandbox".into());
        }
        let repo = work.plan.repo.clone();
        let (pane, had) = {
            let inner = work.lock();
            (inner.pane.clone(), inner.prefix.clone())
        };
        let seed = work.plan.spec.commit.clone();
        let (prefix, have, max) = off_the_executor(move || {
            let prefix = match had {
                Some(prefix) => prefix,
                None => saved_work::prefix_for(&repo, &pane)?,
            };
            let mut have: Vec<String> = saved_work::list(&repo, &prefix)?
                .into_iter()
                .map(|saved| saved.commit)
                .collect();
            have.push(seed);
            have.sort();
            have.dedup();
            let settings =
                crate::substrate::settings::load_from(&crate::substrate::settings::settings_path())
                    .unwrap_or_default();
            Ok((prefix, have, settings.max_bundle()))
        })
        .await?;
        let (returned, bundle) = self.receive(work, have.clone(), max).await?;
        if let Some(why) = returned.error {
            return Err(why);
        }
        let repo = work.plan.repo.clone();
        let (keeping, at) = (returned.clone(), prefix.clone());
        let refs = off_the_executor(move || {
            let bundle = keeping.bundle.map(|_| bundle.path());
            saved_work::keep(&repo, &at, &keeping, bundle, &have)
        })
        .await?;
        {
            let mut inner = work.lock();
            inner.prefix = Some(prefix);
            inner.refs = refs;
        }
        if returned.uncommitted_too_large {
            return Err(format!(
                "its uncommitted changes are over the limit of {} (checkout.max_bundle), so only \
                 its commits came back",
                crate::substrate::work::mib(max)
            ));
        }
        Ok(())
    }

    /// Ask the host and take its answer.
    async fn receive(
        self: &Arc<Self>,
        work: &Arc<WorkState>,
        have: Vec<String>,
        max: u64,
    ) -> Result<(Returned, tempfile::NamedTempFile), String> {
        let bundle = tempfile::NamedTempFile::new()
            .map_err(|e| format!("it cannot be kept on the deck's machine: {e}"))?;
        let (done, mut arrived) = oneshot::channel();
        let (frames, mut moved) = watch::channel(0u64);
        let req = {
            let mut inner = work.lock();
            inner.req = inner.req.wrapping_add(1);
            inner.req
        };
        *work.lock_arriving() = Some(Arriving {
            req,
            conn: None,
            line: Vec::new(),
            returned: None,
            bundle,
            bytes: 0,
            max,
            frames,
            done,
        });
        self.end.control(Frame::Work(WorkAsk { req, have, max }));
        let mut limit = FIRST_BYTE;
        loop {
            tokio::select! {
                biased;
                answer = &mut arrived => {
                    return answer.unwrap_or_else(|_| Err("the answer was cut off".into()));
                }
                Ok(()) = moved.changed() => limit = STALL,
                () = tokio::time::sleep(limit) => {
                    // Dropped with the lock let go: its file goes with it.
                    let given_up = work.lock_arriving().take();
                    if let Some(conn) = given_up.and_then(|a| a.conn) {
                        self.tell_closed(conn);
                    }
                    return Err("the agent's sandbox did not send it in time".into());
                }
            }
        }
    }

    /// The host's `BundleOut` connection `conn`: the answer to the ask that
    /// is out. One nobody waits for is closed.
    pub(super) fn take_returned(self: &Arc<Self>, conn: u32) {
        let taken = self.work.as_ref().is_some_and(|work| {
            match work.lock_arriving().as_mut() {
                // A host that opens another has given the one before it up.
                Some(arriving) => {
                    arriving.conn = Some(conn);
                    arriving.line.clear();
                    arriving.returned = None;
                    arriving.bytes == 0
                }
                None => false,
            }
        });
        if !taken {
            self.tell_closed(conn);
        }
    }

    /// Whether `body` is part of the return the daemon waits for.
    pub(super) fn is_returned(&self, body: &Sequenced) -> bool {
        let (Sequenced::ConnData { conn, .. }
        | Sequenced::ConnEof { conn }
        | Sequenced::ConnClose { conn }) = body
        else {
            return false;
        };
        self.work.as_ref().is_some_and(|work| {
            work.lock_arriving()
                .as_ref()
                .is_some_and(|arriving| arriving.conn == Some(*conn))
        })
    }

    /// Take `body`, which [`Self::is_returned`]. Written here, before the
    /// frame is acknowledged, so the host sends no faster than the daemon
    /// keeps it.
    pub(super) fn returned_frame(self: &Arc<Self>, body: Sequenced) {
        let (Sequenced::ConnData { conn, .. }
        | Sequenced::ConnEof { conn }
        | Sequenced::ConnClose { conn }) = &body
        else {
            return;
        };
        let conn = *conn;
        let Some(work) = &self.work else {
            return;
        };
        let mut slot = work.lock_arriving();
        let Some(arriving) = slot.as_mut().filter(|a| a.conn == Some(conn)) else {
            return;
        };
        arriving.frames.send_modify(|n| *n += 1);
        let ended = match &body {
            Sequenced::ConnData { bytes, .. } => match arriving.take(bytes) {
                Ok(()) => return,
                Err(why) => Err(why),
            },
            Sequenced::ConnEof { .. } => arriving.whole(),
            _ => Err("the agent's sandbox stopped sending it".to_string()),
        };
        // A reply to an earlier ask, which the host had not seen replaced.
        let stale = matches!(&arriving.returned, Some(r) if r.req != arriving.req);
        if stale {
            arriving.conn = None;
            arriving.line.clear();
            arriving.returned = None;
            drop(slot);
            return self.tell_closed(conn);
        }
        let arriving = slot.take().expect("looked up above");
        drop(slot);
        if ended.is_err() {
            self.tell_closed(conn);
        }
        let answer = ended.map(|()| (arriving.returned.unwrap_or_default(), arriving.bundle));
        let _ = arriving.done.send(answer);
    }

    /// The host's `BundleIn` connection `conn`: send `generation`'s bundle
    /// over it and half-close, in the background. Each piece waits for room
    /// in the log, which comes as the host keeps the ones before it, so the
    /// bundle never fills the log ahead of a signal. A connection for a
    /// generation that is not the newest running one, or a pane without a
    /// bundle, is closed.
    pub(super) fn send_bundle(self: &Arc<Self>, conn: u32, generation: u32) {
        let work = self.work.clone().filter(|work| {
            work.plan.bundle.is_some() && self.identity_of(Some(generation)).is_some()
        });
        let Some(work) = work else {
            tracing::warn!(
                conn,
                generation,
                "agent link: the host asked for a project the deck does not send it"
            );
            return self.tell_closed(conn);
        };
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let mut at = 0u64;
            loop {
                let reading = Arc::clone(&work);
                let read = tokio::task::spawn_blocking(move || {
                    let file = reading.plan.bundle.as_ref().expect("checked above");
                    let mut bytes = vec![0u8; CONN_CHUNK];
                    file.read_at(&mut bytes, at).map(|n| {
                        bytes.truncate(n);
                        bytes
                    })
                })
                .await;
                let bytes = match read {
                    Ok(Ok(bytes)) => bytes,
                    failed => {
                        tracing::warn!(
                            conn,
                            ?failed,
                            "agent link: the project's bundle could not be read"
                        );
                        return core.tell_closed(conn);
                    }
                };
                at += bytes.len() as u64;
                let last = bytes.is_empty();
                let body = if last {
                    Sequenced::ConnEof { conn }
                } else {
                    Sequenced::ConnData { conn, bytes }
                };
                if !core.push_for(generation, body).await || last {
                    return;
                }
            }
        });
    }

    /// Whether the agent's project is on its way to it or back. Suspending
    /// the host then would cut the connections that carry it.
    pub(super) fn work_in_flight(&self) -> bool {
        self.preparing() || self.work.as_ref().is_some_and(|work| work.in_flight())
    }

    /// Whether a generation's project is still being checked out on its
    /// host.
    fn preparing(&self) -> bool {
        self.lock_gens()
            .values()
            .any(|g| g.preparing && g.exit.is_none())
    }

    /// Push `body` once there is room, for as long as `generation` runs;
    /// whether it was pushed.
    async fn push_for(&self, generation: u32, body: Sequenced) -> bool {
        loop {
            let by = tokio::time::Instant::now() + ROOM_TICK;
            if self.end.push_waiting(body.clone(), by).await.is_some() {
                return true;
            }
            if self.exit_status(generation).is_some() {
                return false;
            }
        }
    }
}
