//! PRD #2662 M5b: the daemon's end of an agent's project.
//!
//! **Out:** the host asks for the bundle its `START` named over a logical
//! connection ([`ConnKind::BundleIn`]); [`Core::push_bundle`] answers it from
//! the plan's file, once for each generation and as one of the pane's
//! connections ([`Core::open_conn`]), so it ends with that connection or that
//! generation. The file is read by position, so a restart that asks again
//! gets it whole.
//!
//! **Back:** [`WorkState`] is one agent's project and what came back of it.
//! One task per session ([`Core::return_work`]) asks the host for the work
//! and keeps it in the project's repository
//! ([`crate::substrate::saved_work`]); whoever wants the work returned asks
//! that task ([`WorkState::ask`]), so two returns never overlap and an ask
//! made while one runs gets one that started after it. A return that failed
//! keeps the time of the last one that did not.
//!
//! An answer on its way has one owner for each part of it: the link's frames
//! move [`Answer`], which says what each one means and waits for nothing, and
//! the return that asked ([`Core::receive`]) owns the file and the waiting.
//! Between them is a queue of [`PIECES`], which holds the link back while the
//! file is behind. No lock is held while the host, git or a file answers.
//!
//! [`ConnKind::BundleIn`]: crate::agent_link::frame::ConnKind::BundleIn

use std::io::Write as _;
use std::os::unix::fs::FileExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, mpsc, watch};

use super::{Core, LinkState, RemoteLaunch, WakeTrigger};
use crate::agent_link::frame::{CONN_CHUNK, Frame, Returned, Sequenced, WorkAsk, unix_now};
use crate::substrate::saved_work::{self, SavedRef, clock};
use crate::substrate::work::CheckoutPlan;

/// How long one piece of a bundle waits for room in the log before the
/// daemon looks again at whether its generation still runs.
const ROOM_TICK: Duration = Duration::from_secs(5);

/// How often the work of an awake agent comes back without anyone asking:
/// an agent whose turns the deck cannot see end, a long turn, and a program
/// the agent started that writes files without the link seeing anything.
/// When nothing changed, the host answers without a bundle.
const RETURN_EVERY: Duration = Duration::from_secs(300);

/// How soon a return that failed is tried again.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// How long the host may take to say it has an ask, which it does at once by
/// opening a connection, before it is asked again: the ask is not in the
/// link's log, so one sent as the link drops is lost.
const ASK_AGAIN: Duration = Duration::from_secs(3);

/// How long an ask the host never says it has is made again.
const UNHEARD: Duration = Duration::from_secs(20);

// A host that hears nothing holds up no later ask for longer than a stop
// waits for its own.
const _: () = assert!(UNHEARD.as_secs() < STOP_LIMIT.as_secs());

/// How long the host may take to answer an ask it has: git reads the project
/// first.
const FIRST_BYTE: Duration = Duration::from_secs(120);

/// How long the host may then pause, and one piece may take to be written.
const STALL: Duration = Duration::from_secs(60);

/// How often a return looks at those limits.
const LIMIT_TICK: Duration = Duration::from_millis(250);

/// How many pieces of an answer, each at most [`CONN_CHUNK`], wait for the
/// file.
const PIECES: usize = 8;

/// How recently the return a sleep asked for must have ended for a sleep
/// decided afterwards to take it ([`WorkState::before_sleep`]): twice the
/// sleep monitor's time between looks, so the look after the one it ended
/// before finds it fresh, however long it took (review R25-1).
const BEFORE_SLEEP_FRESH: Duration = Duration::from_secs(30);

const _: () = assert!(
    BEFORE_SLEEP_FRESH.as_secs() >= 2 * crate::substrate::sleep_monitor::SLEEP_TICK.as_secs()
);

/// Review R24-3: the longest one return may take to arrive, from asking the
/// host to the end of its bundle. git's own time to read it into the
/// repository ([`saved_work::IMPORT_LIMIT`]) starts once it has arrived.
const RECEIVE_LIMIT: Duration = Duration::from_secs(15 * 60);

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
    /// Set once the session ended: git reading a return back for it stops
    /// ([`crate::substrate::work::Bound`]), and a ref step after it is not
    /// run.
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// The answer to the ask that is out.
    arriving: Mutex<Option<Answer>>,
    /// Wakes the task that returns the work.
    asked: Notify,
    /// How many asks are answered; closed once nobody answers any more.
    answered: watch::Sender<u64>,
    /// How long a return may take to arrive, and then to be read into the
    /// repository: [`RECEIVE_LIMIT`] and [`saved_work::IMPORT_LIMIT`].
    limits: (Duration, Duration),
    /// [`BEFORE_SLEEP_FRESH`].
    sleep_fresh: Duration,
    /// [`RETURN_EVERY`].
    every: Duration,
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
    /// The newest generation whose host was sent the bundle: it is sent once
    /// to each.
    sent_to: u32,
    /// Where this agent's work is kept, once any came back.
    prefix: Option<String>,
    refs: Vec<SavedRef>,
    /// When the newest work that was kept was asked for, in Unix seconds.
    saved_at: Option<u64>,
    /// What was kept then is the commits alone: the uncommitted changes were
    /// over the limit.
    commits_only: bool,
    /// The link's activity count then.
    saved_mark: u64,
    /// The link's activity count when the newest return that ended began,
    /// and when it ended, whatever it came to.
    tried_mark: Option<u64>,
    tried_ended: Option<Instant>,
    /// The return asked for the sleep the link decides next
    /// ([`WorkState::before_sleep`]).
    sleep_ticket: Option<u64>,
    /// That return was asked again because the one before it, at the same
    /// activity count, was too old when the sleep looked (audit A25-6).
    sleep_renewed: bool,
    /// The newest return failed, after the one that kept `saved_at`.
    failed_since: bool,
    /// Why the latest return failed, or did not bring everything; `None` once
    /// one does.
    error: Option<String>,
}

/// Whether a sleep may be taken, as far as the agent's work goes
/// ([`WorkState::before_sleep`]).
pub(super) enum BeforeSleep {
    /// A return asked for the sleep runs: not yet.
    Saving,
    /// It may.
    Ready,
}

/// Why a save did not keep everything, and whether the return it asked for
/// ended (audit A24-3): one that did not shows nothing of the commits made
/// since the last save of everything.
pub(super) struct Unsaved {
    why: String,
    answered: bool,
}

/// What a return that did not fail kept.
enum Kept {
    All,
    /// The commits, and why not the uncommitted changes.
    CommitsOnly(String),
}

/// The answer to the ask that is out, as the link's frames tell it.
struct Answer {
    req: u32,
    /// The connection it comes on, once the host opened one.
    conn: Option<u32>,
    /// The first line, until it is whole.
    line: Vec<u8>,
    /// What the first line said; only ever an answer to [`Self::req`].
    returned: Option<Returned>,
    /// The bundle's bytes so far, and the most the deck takes.
    bytes: u64,
    max: u64,
    /// To the return that asked.
    to: mpsc::Sender<Piece>,
}

/// What [`Answer`] hands the return that asked.
enum Piece {
    Bytes(Vec<u8>),
    /// The answer is all here.
    Whole(Box<Returned>),
    Failed(String),
}

/// What became of a connection with a frame of it.
enum Step {
    /// Nothing for the return yet.
    Nothing,
    Piece(Piece),
    /// It answers an earlier ask: the answer to this one is still to come,
    /// on another connection.
    Earlier,
}

impl Answer {
    /// The host opened `conn`: whether the answer comes on it. A host that
    /// opens another has given up the one before it, unless that one's answer
    /// is this ask's and began: it goes on, and the other is refused.
    fn opened(&mut self, conn: u32) -> bool {
        if self.returned.is_some() {
            return false;
        }
        self.conn = Some(conn);
        self.line.clear();
        true
    }

    /// The host ended the connection with nothing for this ask on it.
    fn let_go(&mut self) {
        self.conn = None;
        self.line.clear();
    }

    /// Take a frame of [`Self::conn`].
    fn frame(&mut self, body: Sequenced) -> Step {
        let failed = |why: &str| Step::Piece(Piece::Failed(why.to_string()));
        match body {
            Sequenced::ConnData { bytes, .. } => self.data(bytes),
            Sequenced::ConnEof { .. } => match &self.returned {
                Some(returned) if returned.bundle.unwrap_or(0) == self.bytes => {
                    Step::Piece(Piece::Whole(Box::new(returned.clone())))
                }
                _ => failed("the agent's sandbox stopped sending it before the end"),
            },
            // Closed before it said which ask it answers: the host gave an
            // earlier one up.
            _ if self.returned.is_none() => {
                self.let_go();
                Step::Earlier
            }
            _ => failed("the agent's sandbox stopped sending it"),
        }
    }

    fn data(&mut self, mut bytes: Vec<u8>) -> Step {
        let failed = |why: String| Step::Piece(Piece::Failed(why));
        if self.returned.is_none() {
            let unreadable = "the agent's sandbox sent an answer the deck cannot read";
            let end = bytes.iter().position(|b| *b == b'\n');
            let line = &bytes[..end.unwrap_or(bytes.len())];
            if self.line.len() + line.len() > MAX_LINE {
                return failed(unreadable.into());
            }
            self.line.extend_from_slice(line);
            let Some(end) = end else {
                return Step::Nothing;
            };
            let returned: Returned = match serde_json::from_slice(&self.line) {
                Ok(returned) => returned,
                Err(e) => return failed(format!("{unreadable}: {e}")),
            };
            if returned.req != self.req {
                self.let_go();
                return Step::Earlier;
            }
            if returned.bundle.unwrap_or(0) > self.max {
                return failed("the agent's sandbox sent more than the deck takes".into());
            }
            self.returned = Some(returned);
            bytes.drain(..=end);
        }
        let announced = self.returned.as_ref().and_then(|r| r.bundle).unwrap_or(0);
        self.bytes += bytes.len() as u64;
        if self.bytes > announced {
            return failed("the agent's sandbox sent more than it said".into());
        }
        if bytes.is_empty() {
            return Step::Nothing;
        }
        Step::Piece(Piece::Bytes(bytes))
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

/// `limit` as a person reads it: whole minutes from two on, else seconds.
fn spoken(limit: Duration) -> String {
    let secs = limit.as_secs();
    if secs >= 120 && secs.is_multiple_of(60) {
        format!("{} minutes", secs / 60)
    } else {
        format!("{secs} seconds")
    }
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
            stop: Arc::default(),
            arriving: Mutex::default(),
            asked: Notify::new(),
            answered: watch::channel(0).0,
            limits: (RECEIVE_LIMIT, saved_work::IMPORT_LIMIT),
            sleep_fresh: BEFORE_SLEEP_FRESH,
            every: RETURN_EVERY,
        }
    }

    /// [`Self::new`], with [`RETURN_EVERY`] of `every`.
    #[cfg(test)]
    pub(super) fn with_return_every(mut self, every: Duration) -> Self {
        self.every = every;
        self
    }

    /// [`Self::new`], with a return's time to arrive and to be read in.
    #[cfg(test)]
    pub(super) fn with_limits(mut self, receive: Duration, import: Duration) -> Self {
        self.limits = (receive, import);
        self
    }

    /// [`Self::new`], with [`BEFORE_SLEEP_FRESH`] of `fresh`.
    #[cfg(test)]
    pub(super) fn with_sleep_fresh(mut self, fresh: Duration) -> Self {
        self.sleep_fresh = fresh;
        self
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_arriving(&self) -> std::sync::MutexGuard<'_, Option<Answer>> {
        self.arriving.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `pane`'s agent started in its checkout: there is work to bring back.
    pub(super) fn started(&self, pane: Option<String>) {
        let mut inner = self.lock();
        inner.started = true;
        inner.pane = pane.unwrap_or_default();
    }

    /// Nobody answers asks any more: the session ended. The task that returns
    /// the work ends too, with the return it is in the middle of.
    pub(super) fn close(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.lock().closed = true;
        *self.lock_arriving() = None;
        self.asked.notify_one();
        self.answered.send_modify(|_| {});
    }

    /// Whether `generation`'s host may be sent the bundle, which it then was:
    /// there is one, and it was not sent to that host before.
    pub(super) fn begin_sending(&self, generation: u32) -> bool {
        let mut inner = self.lock();
        let first = self.plan.bundle.is_some() && inner.sent_to < generation;
        if first {
            inner.sent_to = generation;
        }
        first
    }

    /// Ask for a return that starts after now; the number to wait for. Asks
    /// made while one runs share the next.
    pub(super) fn ask(&self) -> u64 {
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
    #[cfg(test)]
    pub(super) fn all_kept(&self, mark: u64) -> bool {
        let inner = self.lock();
        inner.error.is_none() && inner.saved_at.is_some() && inner.saved_mark == mark
    }

    /// Whether a sleep decided at activity count `mark` may be taken
    /// (audit A24-1, A25-6, A26-6, review R24-1, R25-1). Each sleep asks for
    /// a return of its own, which begins after it is decided, so the deck
    /// attempts a save in case the sandbox is lost while it sleeps, and is
    /// refused while that runs. What the return came to is what
    /// [`Self::view`] shows: a failed one lets the sleep go ahead too. The next sleep decided at the same
    /// count takes it, whatever it came to, when it ended less than
    /// [`BEFORE_SLEEP_FRESH`] ago; an older one is asked for again once, and
    /// the one after that is taken whatever its age, so looks that come late
    /// do not keep the agent awake. A return asked for anything else does
    /// not count. Nothing here vouches for the checkout the suspend freezes:
    /// a save of a sleeping agent wakes it ([`Core::admit_save`]). An agent
    /// that never started has nothing to save.
    pub(super) fn before_sleep(&self, mark: u64) -> BeforeSleep {
        {
            let mut inner = self.lock();
            if !inner.started || inner.closed {
                return BeforeSleep::Ready;
            }
            if let Some(ticket) = inner.sleep_ticket {
                if inner.done < ticket {
                    return BeforeSleep::Saving;
                }
                let same = inner.tried_mark == Some(mark);
                let fresh = inner
                    .tried_ended
                    .is_some_and(|at| at.elapsed() < self.sleep_fresh);
                if same && (fresh || inner.sleep_renewed) {
                    inner.sleep_ticket = None;
                    inner.sleep_renewed = false;
                    return BeforeSleep::Ready;
                }
                inner.sleep_renewed = same;
            }
            if inner.asked <= inner.taken {
                inner.asked = inner.taken + 1;
            }
            inner.sleep_ticket = Some(inner.asked);
        }
        self.asked.notify_one();
        BeforeSleep::Saving
    }

    /// What a return's step may take, `limit`, and until when, for this
    /// pane: it stops when the pane closes.
    fn bound(&self, limit: Duration) -> crate::substrate::work::Bound {
        crate::substrate::work::Bound {
            stop: Arc::clone(&self.stop),
            until: std::time::Instant::now() + limit,
        }
    }

    /// What the return numbered `ticket`, asked for at `at` (Unix seconds)
    /// and activity count `mark`, came to.
    fn finished(&self, ticket: u64, at: u64, mark: u64, kept: Result<Kept, String>) {
        {
            let mut inner = self.lock();
            match kept {
                Ok(kept) => {
                    inner.saved_at = Some(at);
                    inner.saved_mark = mark;
                    inner.error = match kept {
                        Kept::All => None,
                        Kept::CommitsOnly(why) => Some(why),
                    };
                    inner.commits_only = inner.error.is_some();
                    inner.failed_since = false;
                }
                Err(why) => {
                    inner.error = Some(why);
                    inner.failed_since = true;
                }
            }
            inner.tried_mark = Some(mark);
            inner.tried_ended = Some(Instant::now());
            inner.done = ticket;
        }
        *self.lock_arriving() = None;
        self.answered.send_modify(|done| *done = ticket);
    }

    /// Wait until the ask `ticket` is answered: why the work was not kept,
    /// when it was not.
    pub(super) async fn answer(&self, ticket: u64) -> Result<(), String> {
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

    /// What stopping the agent loses when its work could not be brought back
    /// because of `why`; `answered`: the return the save asked for ended.
    pub(super) fn lost(&self, why: &str, answered: bool) -> String {
        let inner = self.lock();
        match inner.saved_at {
            // Review R23-1, audit A24-3: a later return that failed, or that
            // did not end in time, shows nothing of the commits since.
            Some(at) if inner.commits_only && (inner.failed_since || !answered) => format!(
                "the agent's commits up to {} are saved, without its uncommitted changes; any \
                 commits since then and its uncommitted changes are not ({why}): stopping it now \
                 loses them",
                clock(at)
            ),
            Some(at) if inner.commits_only => format!(
                "the agent's commits up to {} are saved, and its uncommitted changes are not \
                 ({why}): stopping it now loses them",
                clock(at)
            ),
            Some(at) => format!(
                "the agent's work since {} is not saved ({why}), and stopping it now loses that \
                 work",
                clock(at)
            ),
            None => format!(
                "none of the agent's work is saved ({why}), and stopping it now loses all of it"
            ),
        }
    }

    /// [`Self::lost`] of an agent that is stopped whatever it loses.
    pub(super) fn lost_for_good(&self, why: &str, answered: bool) -> String {
        let inner = self.lock();
        match inner.saved_at {
            Some(at) if inner.commits_only && (inner.failed_since || !answered) => format!(
                "any commits since {at} and its uncommitted changes were lost ({why}); its commits \
                 up to {at} are saved",
                at = clock(at)
            ),
            Some(at) if inner.commits_only => format!(
                "its uncommitted changes were lost ({why}); its commits up to {} are saved",
                clock(at)
            ),
            Some(at) => format!("its work since {} was lost ({why})", clock(at)),
            None => format!("all of its work was lost ({why})"),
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
            (Some(at), Some(prefix)) => {
                let (what, but) = if inner.commits_only {
                    ("commits", ", without its uncommitted changes")
                } else {
                    ("work", "")
                };
                format!(
                    "its {what} up to {} {} in {prefix} of {}{but}",
                    clock(at),
                    if inner.commits_only { "are" } else { "is" },
                    self.plan.repo.display()
                )
            }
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
    /// repository, and for an agent with no project. The agent's host is
    /// asked every time (audit A26-1): what came back before is a sample of
    /// the checkout as it was then, and a program the agent runs can write
    /// files without the link seeing anything. When nothing changed, the
    /// host's answer brings no bundle, since the deck has every commit it
    /// names. A sleeping agent is woken for it (audit A25-1).
    pub async fn save_work(&self, limit: Duration) -> Result<(), String> {
        self.save(limit).await.map_err(|unsaved| unsaved.why)
    }

    /// [`Self::save_work`], and when the work was not all kept, why and
    /// what stopping the agent now would lose (`None` when its sandbox is
    /// gone already).
    pub async fn save_work_or_say_lost(
        &self,
        limit: Duration,
    ) -> Result<(), (String, Option<String>)> {
        let unsaved = self.save(limit).await.err();
        match unsaved {
            None => Ok(()),
            Some(Unsaved { why, answered }) => {
                let lost = self.lost(&why, answered);
                Err((why, lost))
            }
        }
    }

    async fn save(&self, limit: Duration) -> Result<(), Unsaved> {
        let gone = || Unsaved {
            why: "the agent's sandbox is gone".into(),
            answered: false,
        };
        let Some(work) = &self.work else {
            return Ok(());
        };
        if !work.lock().started {
            return Ok(());
        }
        let Some(session) = self.live_session() else {
            return Err(gone());
        };
        let core = Arc::clone(&session.core);
        // Not for a wake, which may be what keeps the session.
        drop(session);
        let saved = async {
            let mut woken = false;
            loop {
                if work.lock().closed {
                    return Err(gone());
                }
                match core.admit_save(work) {
                    Admitted::Asked(ticket) => {
                        return work.answer(ticket).await.map_err(|why| Unsaved {
                            answered: work.lock().done >= ticket,
                            why,
                        });
                    }
                    // Audit A23-3: falling asleep counts, so the wake comes
                    // once the suspend is done.
                    Admitted::Asleep if !woken => {
                        core.wake(WakeTrigger::Person);
                        woken = true;
                    }
                    // Review R26-2: the wake this save asked for was tried
                    // and failed, so nothing more comes of waiting.
                    Admitted::Asleep => {
                        if let Some(why) = core.wake_failed() {
                            return Err(Unsaved {
                                why: format!("the agent could not be woken: {why}"),
                                answered: false,
                            });
                        }
                    }
                    Admitted::Away => {}
                }
                tokio::time::sleep(CONNECT_TICK).await;
            }
        };
        tokio::time::timeout(limit, saved)
            .await
            .unwrap_or_else(|_| {
                Err(Unsaved {
                    why: late(limit),
                    answered: false,
                })
            })
    }
}

impl RemoteLaunch {
    /// What stopping the agent now would lose, once its last work had
    /// [`STOP_LIMIT`] to come back; `None` when that is nothing: it came
    /// back, the agent has no project, or its sandbox is gone already.
    pub async fn unsaved_work(&self) -> Option<String> {
        let Unsaved { why, answered } = self.save(STOP_LIMIT).await.err()?;
        self.lost(&why, answered)
    }

    /// The last save before the deck itself stops: what is lost, once the
    /// work had `limit` to come back; `None` when that is nothing. Audit
    /// A23-1: an agent that is awake is asked whatever the link saw it do,
    /// since a program it runs can write files without the link seeing it;
    /// a sleeping one is woken for it ([`Self::save_work`]).
    pub async fn lost_with_the_deck(&self, limit: Duration) -> Option<String> {
        let work = self.work.as_ref()?;
        self.live_session()?;
        let Unsaved { why, answered } = self.save(limit).await.err()?;
        let gone = work.lock().closed || self.live_session().is_none();
        (!gone).then(|| work.lost_for_good(&why, answered))
    }

    /// What stopping the agent loses when its work could not be brought back
    /// because of `why`; `None` when its sandbox is gone already.
    fn lost(&self, why: &str, answered: bool) -> Option<String> {
        let work = self.work.as_ref()?;
        if work.lock().closed || self.live_session().is_none() {
            return None;
        }
        Some(work.lost(why, answered))
    }
}

/// Whether a save may ask the agent's host now ([`Core::admit_save`]).
pub(super) enum Admitted {
    /// It was asked: the number to wait for.
    Asked(u64),
    /// The agent sleeps, or is asked to or falling asleep: wake it.
    Asleep,
    /// The link is not up, or a wake or a suspend is under way: wait.
    Away,
}

impl Core {
    /// Audit A23-3: ask for the agent's work if its host is awake and
    /// connected, decided under the sleep lock a suspend is decided under,
    /// so a suspend either began first (and the agent is woken) or sees the
    /// return in flight (and does not begin). Audit A25-1, A26-1, review
    /// R25-5: no return that ended before is taken for the checkout as it
    /// is now, an awake agent's or a sleeping one's; a sleeping agent is
    /// woken.
    pub(super) fn admit_save(&self, work: &WorkState) -> Admitted {
        use super::SleepPhase;
        let sleep = self.lock_sleep();
        match sleep.phase {
            SleepPhase::Awake if self.link_state() == LinkState::Connected => {
                Admitted::Asked(work.ask())
            }
            SleepPhase::Awake => Admitted::Away,
            // It runs again before the wake ends: asked once it is connected.
            SleepPhase::Waking => Admitted::Away,
            // Asked: the pump is ending for the sleep, and a wake cancels it.
            // Suspending: woken once the suspend is done.
            SleepPhase::Asked
            | SleepPhase::Suspending
            | SleepPhase::Asleep
            | SleepPhase::WakeFailed(_) => Admitted::Asleep,
        }
    }

    /// Why the agent could not be woken, once the wake asked last was tried
    /// and failed; `None` while one is asked and not yet tried, or the agent
    /// is in any other phase. A person's wake ([`WakeTrigger::Person`], the
    /// one a save asks) asked while a failed one is shown sets `wake_asked`
    /// until the link takes it, so a failure shown without it came after
    /// that wake (review R26-2).
    pub(super) fn wake_failed(&self) -> Option<String> {
        let sleep = self.lock_sleep();
        match &sleep.phase {
            super::SleepPhase::WakeFailed(why) if !sleep.wake_asked => Some(why.clone()),
            _ => None,
        }
    }

    /// Bring the agent's work back whenever it is asked for, and by itself
    /// every [`RETURN_EVERY`] while the agent is awake, until the session
    /// ends. Qodo, PR #2732: the link's activity does not decide it, since a
    /// program the agent started can change its files without the link
    /// seeing anything; a return that finds nothing new costs the host a few
    /// git commands and sends no bundle.
    pub(super) async fn return_work(self: Arc<Self>) {
        let Some(work) = self.work.clone() else {
            return;
        };
        loop {
            let (failed, closed) = {
                let inner = work.lock();
                (inner.error.is_some(), inner.closed)
            };
            if closed {
                return;
            }
            let pause = if failed { RETRY_AFTER } else { work.every };
            tokio::select! {
                () = work.asked.notified() => {}
                () = tokio::time::sleep(pause) => {
                    let due = work.lock().started
                        && self.link_state() == LinkState::Connected
                        && !self.preparing();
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
            if let Err(why) | Ok(Kept::CommitsOnly(why)) = &kept {
                tracing::warn!(why, host = %self.transport.describe(), "agent link: the agent's work did not come back");
            }
            work.finished(ticket, at, mark, kept);
            self.poke_watcher();
        }
    }

    /// One return: ask, receive, keep.
    async fn bring_back(self: &Arc<Self>, work: &Arc<WorkState>) -> Result<Kept, String> {
        if self.link_state() != LinkState::Connected {
            return Err("the deck is not connected to the agent's sandbox".into());
        }
        let repo = work.plan.repo.clone();
        let (pane, had) = {
            let inner = work.lock();
            (inner.pane.clone(), inner.prefix.clone())
        };
        let first = had.is_none();
        let seed = work.plan.spec.commit.clone();
        // Review R24-3, audit A24-4: what the return needs before it asks,
        // and the answer, have a time of their own; git's time to read it in
        // starts once it has arrived. Both end when the pane closes.
        let (receive_limit, import_limit) = work.limits;
        let receiving = work.bound(receive_limit);
        let until = receiving.until;
        let pane_for_keep = pane.clone();
        let (prefix, mut have, scratch) =
            off_the_executor(move || saved_work::prepare(&repo, &pane, had, &receiving)).await?;
        have.push(seed.clone());
        have.sort();
        have.dedup();
        let (max, memory) = off_the_executor(|| {
            let settings =
                crate::substrate::settings::load_from(&crate::substrate::settings::settings_path())
                    .unwrap_or_default();
            Ok((settings.max_bundle(), settings.import_memory()))
        })
        .await?;
        let (returned, bundle) = self
            .receive(work, have.clone(), max, scratch, until)
            .await?;
        let bound = work.bound(import_limit);
        if let Some(why) = returned.error {
            return Err(why);
        }
        let repo = work.plan.repo.clone();
        let keeping = returned.clone();
        // Audit A23-2 and A22-6: git stops with the pane, and reads back no
        // more than the limits.
        let limits = saved_work::Limits {
            bytes: max,
            objects: saved_work::MAX_OBJECTS,
            memory,
        };
        let saved = off_the_executor(move || {
            let bundle = keeping.bundle.map(|_| bundle.path());
            // Qodo, PR #2732: a first save claims the place it chose, which
            // another deck's agent in a pane of the same id may have chosen too,
            // with a claim on the commit the agent was sent (audit AQ2-1).
            let place = if first {
                saved_work::Place::First {
                    prefix: &prefix,
                    pane: &pane_for_keep,
                    seed: &seed,
                }
            } else {
                saved_work::Place::Own(&prefix)
            };
            crate::substrate::work::within(&bound, || {
                saved_work::keep_at(&repo, place, &keeping, bundle, &have, limits)
            })
        })
        .await?;
        {
            let mut inner = work.lock();
            if saved.prefix.is_some() {
                inner.prefix = saved.prefix;
            }
            inner.refs = saved.refs;
        }
        Ok(if returned.uncommitted_too_large {
            Kept::CommitsOnly(format!(
                "its uncommitted changes are over the limit of {} (checkout.max_bundle), so only \
                 its commits are saved",
                crate::substrate::work::mib(max)
            ))
        } else {
            Kept::All
        })
    }

    /// Ask the host and take its answer into `bundle`, by `until`.
    async fn receive(
        self: &Arc<Self>,
        work: &Arc<WorkState>,
        have: Vec<String>,
        max: u64,
        mut bundle: tempfile::NamedTempFile,
        until: Instant,
    ) -> Result<(Returned, tempfile::NamedTempFile), String> {
        /// The answer nobody waits for any more is forgotten, and the host
        /// told, however the wait for it ends.
        struct Waiting<'a>(&'a Arc<Core>, &'a WorkState);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                let answer = self.1.lock_arriving().take();
                if let Some(conn) = answer.and_then(|answer| answer.conn) {
                    self.0.tell_closed(conn);
                }
            }
        }
        let (to, mut pieces) = mpsc::channel(PIECES);
        *work.lock_arriving() = Some(Answer {
            req: 0,
            conn: None,
            line: Vec::new(),
            returned: None,
            bytes: 0,
            max,
            to,
        });
        let _waiting = Waiting(self, work);
        let ask = || {
            let req = {
                let mut inner = work.lock();
                inner.req = inner.req.wrapping_add(1);
                inner.req
            };
            // Numbered anew each time: an answer to the ask before it, which
            // was not lost after all, is told from this one's.
            if let Some(answer) = work.lock_arriving().as_mut() {
                answer.req = req;
            }
            let have = have.clone();
            self.end.control(Frame::Work(WorkAsk { req, have, max }));
        };
        ask();
        let late = || Err("the agent's sandbox did not send it in time".to_string());
        let over = || {
            format!(
                "the agent's sandbox did not send it within {}",
                spoken(work.limits.0)
            )
        };
        // Review R25-2, audit A25-3: the deadline holds while pieces keep
        // coming. It is looked at before each one is taken, and its timer
        // comes first in the select.
        let deadline = tokio::time::sleep_until(tokio::time::Instant::from_std(until));
        tokio::pin!(deadline);
        // When it was last asked, last had a connection open for the answer
        // or not, and last sent some of it.
        let mut asked = Instant::now();
        let (mut unheard, mut opened, mut heard) = (asked, None, None);
        loop {
            if Instant::now() >= until {
                return Err(over());
            }
            tokio::select! {
                biased;
                () = &mut deadline => return Err(over()),
                piece = pieces.recv() => match piece {
                    None => return Err("the agent's sandbox is gone".into()),
                    Some(Piece::Whole(returned)) => return Ok((*returned, bundle)),
                    Some(Piece::Failed(why)) => return Err(why),
                    Some(Piece::Bytes(bytes)) => {
                        let write = off_the_executor(move || {
                            bundle.write_all(&bytes).map(|()| bundle).map_err(|e| {
                                format!("it cannot be kept on the deck's machine: {e}")
                            })
                        });
                        let left = until.saturating_duration_since(Instant::now());
                        bundle = match tokio::time::timeout(STALL.min(left), write).await {
                            Ok(written) => written?,
                            Err(_) if left < STALL => return Err(over()),
                            Err(_) => return Err(
                                "it took too long to keep on the deck's machine".into()
                            ),
                        };
                        heard = Some(Instant::now());
                    }
                },
                () = tokio::time::sleep(LIMIT_TICK) => {
                    let now = Instant::now();
                    let Some((open, began)) = work
                        .lock_arriving()
                        .as_ref()
                        .map(|answer| (answer.conn.is_some(), answer.returned.is_some()))
                    else {
                        // Its end is among the pieces, or the session's is.
                        continue;
                    };
                    if !open {
                        opened = None;
                        if now - unheard > UNHEARD {
                            return Err("the agent's sandbox does not answer".into());
                        }
                        if now - asked > ASK_AGAIN && self.link_state() == LinkState::Connected {
                            asked = now;
                            ask();
                        }
                        continue;
                    }
                    unheard = now;
                    let since = *opened.get_or_insert(now);
                    let (since, limit) = if began {
                        (heard.map_or(since, |heard: Instant| heard.max(since)), STALL)
                    } else {
                        (since, FIRST_BYTE)
                    };
                    if now - since > limit {
                        return late();
                    }
                }
            }
        }
    }

    /// The host's `BundleOut` connection `conn`: the answer to the ask that
    /// is out. One nobody waits for is closed.
    pub(super) fn take_returned(self: &Arc<Self>, conn: u32) {
        let taken = self.work.as_ref().is_some_and(|work| {
            work.lock_arriving()
                .as_mut()
                .is_some_and(|answer| answer.opened(conn))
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
                .is_some_and(|answer| answer.conn == Some(*conn))
        })
    }

    /// Take `body`, which [`Self::is_returned`]. Waits while the return is
    /// [`PIECES`] behind, which holds the pump, so the host sends no faster
    /// than the deck keeps it; the return gives up after [`STALL`], which
    /// ends the wait.
    pub(super) async fn returned_frame(self: &Arc<Self>, body: Sequenced) {
        let Some(work) = &self.work else {
            return;
        };
        let by_host = matches!(body, Sequenced::ConnClose { .. });
        let (conn, step, to) = {
            let mut slot = work.lock_arriving();
            let Some(answer) = slot.as_mut() else {
                return;
            };
            let Some(conn) = answer.conn else {
                return;
            };
            let step = answer.frame(body);
            let to = answer.to.clone();
            if matches!(step, Step::Piece(Piece::Whole(_) | Piece::Failed(_))) {
                *slot = None;
            }
            (conn, step, to)
        };
        let ended_early = matches!(step, Step::Earlier | Step::Piece(Piece::Failed(_)));
        if ended_early && !by_host {
            self.tell_closed(conn);
        }
        if let Step::Piece(piece) = step {
            let _ = to.send(piece).await;
        }
    }

    /// Send `generation`'s bundle over the host's connection `conn` and
    /// half-close; whether all of it went. One piece is read at a time, and
    /// waits for room in the log, which comes as the host keeps the ones
    /// before it, so the bundle never fills the log ahead of a signal.
    /// Dropped to end it ([`Core::open_conn`]).
    pub(super) async fn push_bundle(&self, conn: u32, generation: u32) -> bool {
        let Some(work) = self.work.clone() else {
            return false;
        };
        let mut at = 0u64;
        loop {
            let reading = Arc::clone(&work);
            let read = tokio::task::spawn_blocking(move || {
                let file = reading.plan.bundle.as_ref()?;
                let mut bytes = vec![0u8; CONN_CHUNK];
                Some(file.read_at(&mut bytes, at).map(|n| {
                    bytes.truncate(n);
                    bytes
                }))
            })
            .await;
            let bytes = match read {
                Ok(Some(Ok(bytes))) => bytes,
                failed => {
                    tracing::warn!(
                        conn,
                        ?failed,
                        "agent link: the project's bundle could not be read"
                    );
                    return false;
                }
            };
            at += bytes.len() as u64;
            let last = bytes.is_empty();
            let body = if last {
                Sequenced::ConnEof { conn }
            } else {
                Sequenced::ConnData { conn, bytes }
            };
            if !self.push_for(generation, body).await {
                return false;
            }
            if last {
                return true;
            }
        }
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
