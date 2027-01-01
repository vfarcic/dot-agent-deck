//! PRD #1666 part 3, round 5-wake (plan §1.1, §2.3, §2.4, §3.4′, §4.6): the
//! doorbell's ring on the real writer, and the re-projection publisher.
//!
//! [`AgentPtyRegistry::ring_doorbell`] acquires the pane's writer and hands
//! it, owned, to a supervised task that drives one [`txn::Txn`] against the
//! daemon: the admission's inputs read from the generation (its activation,
//! its input-mode evidence, its ledger, its Clean frame, its settle window),
//! the final seam read under `try_lock`s that stay held across the job's
//! enqueue, each job queued under the transaction's own claim and named to
//! the input epoch as the ring's (`queue_ring_job`), and the writer's
//! answers, the hook's
//! ring evidence and the passing time fed back as events. Dropping the
//! caller detaches it; the task ends at a terminal state or the deadline, and
//! only then releases the writer, so the human frames queued behind it are
//! written after it, in order.
//!
//! The publisher ([`AgentPtyRegistry::spawn_doorbell_publisher`]) is one task
//! per daemon that runs re-projection requests one at a time, coalescing a
//! generation's pending ones: each run reads the generation's latch cell and
//! its activation inputs as they are when it runs, and tells the inbox what
//! the card shows (`uncertain_input`, `dialog_during_ring`) and whether the
//! deck will type into the generation at all (Q16, Q18).

use super::*;
use crate::doorbell_generation::Shown;
use crate::doorbell_screen::PastedText;
use crate::doorbell_txn as txn;

/// A transaction job the writer started and has not answered after this
/// long is reported stalled (plan §2.3's write caps).
pub(crate) const PHASE_WRITE_CAP: Duration = Duration::from_millis(200);

/// The command word a ring's doorbell line names: the deck this daemon runs
/// from ([`crate::platform::paths::binary_name`], issue #1730).
#[cfg(not(test))]
fn doorbell_command() -> String {
    crate::platform::paths::binary_name()
}

/// Issue #2289: in this crate's unit-test build the running executable is the
/// libtest binary under the checkout's `target/`, so naming it would make the
/// typed line's length, and whether it wraps in a test pane, follow where the
/// repository is checked out. The unit tests' rings name this fixed path
/// instead; the e2e tests, built without `cfg(test)`, keep the real one.
#[cfg(test)]
pub(crate) const TEST_DOORBELL_COMMAND: &str = "/opt/deck/dot-agent-deck";

/// See [`TEST_DOORBELL_COMMAND`].
#[cfg(test)]
fn doorbell_command() -> String {
    TEST_DOORBELL_COMMAND.to_string()
}

/// How often a ring that holds the writer asks again whether the generation
/// is still fit for it.
const STILL_ADMITTED_EVERY: Duration = Duration::from_millis(50);

/// The longest a transaction ending `Unresolved` before its deadline waits
/// for the publisher to show it, so the card says so before the writer is
/// released when the publisher is not contended (plan §2.4).
const REPROJECT_WAIT: Duration = Duration::from_millis(100);

/// Test seam: the longest a re-projection waits at the publisher's write
/// hold. Past the 10 s the tests poll for, under nextest's 60 s slow mark.
#[cfg(test)]
const PUBLISHER_WRITE_GATE_CAP: Duration = Duration::from_secs(20);

/// The most a transaction step waits between looks at the pane.
const STEP: Duration = Duration::from_millis(10);

/// What [`AgentPtyRegistry::ring_doorbell`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingOutcome {
    /// The pane is gone or now belongs to another generation; nothing was
    /// written.
    NotOwner,
    /// The pane's writer could not be had, or the pane is not taking input;
    /// nothing was written.
    NotReading,
    /// The generation's doorbell is suspended on an earlier attempt; nothing
    /// is admitted until the user's own submit or clear, or exact evidence,
    /// lifts it.
    Suspended,
    /// The transaction ran and ended so.
    Txn(txn::Outcome),
}

/// Why the deck's own line isn't rung into a generation it may otherwise type
/// into ([`AgentPtyRegistry::doorbell_ring_refusal`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingRefusal {
    pub clause: &'static str,
    /// It holds until the generation ends. Otherwise the next ring asks
    /// again, so nothing here keeps one from being tried.
    pub lasting: bool,
    /// What the card says beside `cannot_type`.
    pub detail: Option<crate::inbox_display::HoldDetail>,
}

/// A ring's report to the doorbell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingReport {
    pub outcome: RingOutcome,
    /// The attempt's number, when one was admitted.
    pub attempt: Option<u32>,
    /// An Enter reached the pane: a withdrawal after it is a not-taken Enter.
    pub cr_reached: bool,
}

impl RingReport {
    fn before_admission(outcome: RingOutcome) -> Self {
        Self {
            outcome,
            attempt: None,
            cr_reached: false,
        }
    }
}

/// What the doorbell may type into a generation under: the screen profile,
/// what it measured, and the first-ring settle window.
#[derive(Clone)]
pub(crate) struct Typing {
    pub(crate) profile: &'static crate::doorbell_screen::ScreenProfile,
    pub(crate) caps: txn::Caps,
    pub(crate) settle: Duration,
    /// How the verdict reads in the `doorbell attempt` line.
    pub(crate) verdict: String,
    /// The release the verdict was read for, latched from the generation's
    /// start-up header; none for the e2e build's stand-in.
    pub(crate) release: Option<String>,
}

/// A terminal's own reports (focus, a query's reply, the pointer moving, the
/// wheel), handed to the ring that holds their pane's writer. A ring waits up to
/// [`txn::LATE_ECHO_MAX`] for an agent that has not drawn its line, and such
/// a report is no person typing: it should neither end that wait nor wait it
/// out, and a query's reply may be what the agent is waiting for.
#[derive(Default)]
pub(crate) struct ReportLane(Mutex<Lane>);

#[derive(Default)]
struct Lane {
    open: bool,
    offers: std::collections::VecDeque<Offer>,
}

struct Offer {
    frame: Box<UserFrame>,
    /// Whether the pane takes input now; `None` when that cannot be read
    /// without waiting. Asked when the report is written: the ring can take
    /// it seconds after it was offered.
    live: Box<dyn Fn() -> Option<bool> + Send>,
    answer: oneshot::Sender<ReportAnswer>,
}

/// What a ring did with an offered report.
pub(crate) enum ReportAnswer {
    /// Handed to the PTY writer, which answers the receiver.
    Submitted(ReportWrite),
    /// The pane's fence holds it, ticket and all.
    Held,
    /// Not written here: the frame back, for the usual way.
    NotTaken(Box<UserFrame>),
}

/// A submitted report's write.
pub(crate) struct ReportWrite(pub(super) oneshot::Receiver<PtyJobDone>);

/// How [`AgentPtyRegistry::write_during_ring`] left a frame.
pub(crate) enum DuringRing {
    Written(std::io::Result<()>),
    Held,
    NotTaken(Box<UserFrame>),
}

impl ReportLane {
    /// Take reports until the returned guard is dropped.
    fn open(&self) -> OpenLane<'_> {
        self.0.lock().unwrap().open = true;
        OpenLane(self)
    }

    /// `frame`, for the ring that holds the writer; back when none does.
    fn offer(
        &self,
        frame: Box<UserFrame>,
        live: impl Fn() -> Option<bool> + Send + 'static,
    ) -> Result<oneshot::Receiver<ReportAnswer>, Box<UserFrame>> {
        let mut lane = self.0.lock().unwrap();
        if !lane.open {
            return Err(frame);
        }
        let (tx, rx) = oneshot::channel();
        lane.offers.push_back(Offer {
            frame,
            live: Box::new(live),
            answer: tx,
        });
        Ok(rx)
    }
}

/// A ring's hold of its [`ReportLane`]. Dropping it, when the ring ends in
/// any way, gives back what was not written.
struct OpenLane<'a>(&'a ReportLane);

impl OpenLane<'_> {
    /// Write what was offered through `writer`; whether anything was. A
    /// report for a pane that takes no input any more goes back, for its
    /// connection to refuse; one whose pane cannot be asked right now stays
    /// for the next call, with those after it.
    fn serve(&self, writer: &PaneWriter, pane: &str) -> bool {
        let mut offers = std::mem::take(&mut self.0.0.lock().unwrap().offers);
        let mut wrote = false;
        while let Some(offer) = offers.pop_front() {
            let Some(live) = (offer.live)() else {
                offers.push_front(offer);
                break;
            };
            let Offer { frame, answer, .. } = offer;
            let done = if live {
                writer.accept_report(frame)
            } else {
                ReportAnswer::NotTaken(frame)
            };
            if !matches!(done, ReportAnswer::NotTaken(_)) {
                wrote = true;
                writer.note_user_input(pane);
            }
            let _ = answer.send(done);
        }
        if !offers.is_empty() {
            let mut lane = self.0.0.lock().unwrap();
            offers.append(&mut lane.offers);
            lane.offers = offers;
        }
        wrote
    }
}

impl Drop for OpenLane<'_> {
    fn drop(&mut self) {
        let offers = {
            let mut lane = self.0.0.lock().unwrap();
            lane.open = false;
            std::mem::take(&mut lane.offers)
        };
        for Offer { frame, answer, .. } in offers {
            let _ = answer.send(ReportAnswer::NotTaken(frame));
        }
    }
}

/// One step that writes, while it waits for its evidence of the input mode. A
/// step has its own, so that no other step's wait counts for it.
#[derive(Debug, Default)]
struct ModeStep {
    /// When it was first asked for.
    #[cfg(windows)]
    asked: Option<Instant>,
    /// When it first found the newest report too old (`CLOCK_MONOTONIC`).
    #[cfg(unix)]
    late: Option<u64>,
}

/// A generation's handles, cloned out of the registry under its lock.
pub(crate) struct Generation {
    pub(crate) agent_id: String,
    pub(crate) pane_id: String,
    pub(crate) bus: Arc<AgentBus>,
    pub(crate) ledger: Arc<crate::ingress_ledger::IngressLedger>,
    pub(crate) mode: Arc<Mutex<crate::input_mode::InputModeStore>>,
    pub(crate) doorbell: Arc<crate::doorbell_generation::GenerationDoorbell>,
    pub(crate) retired: Arc<AtomicBool>,
    pub(crate) exited: Arc<AtomicBool>,
    pub(crate) writer: Arc<AsyncMutex<PaneWriter>>,
    /// PRD #1666 part 3 (Q35-16): the generation's physical boundary, read
    /// and waited on without the writer.
    pub(crate) physical: Arc<crate::composer_probe::planner::Physical>,
    /// The effective agent type: the spawn type, else the type the
    /// generation's own hooks reported.
    pub(crate) agent: Option<AgentType>,
    #[cfg_attr(not(feature = "e2e"), allow(dead_code))]
    pub(crate) child_pid: Option<u32>,
}

impl Generation {
    /// The input-mode evidence now (plan §1.3): a wrapped pane's from its
    /// wrapper's reports (or a pane any reporter is bound to), an unwrapped
    /// one's from the deck's own PTY master.
    ///
    /// On Windows it is the newest reading of the pane's console, which is
    /// enough to admit on: each step that then writes has its own
    /// ([`Self::mode_for_step`]).
    #[cfg_attr(windows, allow(unused_variables))]
    fn mode_now(&self, store: &crate::input_mode::InputModeStore) -> Result<(), &'static str> {
        #[cfg(windows)]
        return self
            .doorbell
            .newest_mode(crate::console_mode::WHILE_WAITING, self.takes_pastes())
            .unwrap_or(Err(crate::input_mode::ModeClause::Unverified.as_str()));
        #[cfg(unix)]
        if self.mode_is_reported(store) {
            let now = crate::input_mode::monotonic_ns()
                .ok_or(crate::input_mode::ModeClause::Unverified.as_str())?;
            store
                .usable(now)
                .map(|_| ())
                .map_err(crate::input_mode::ModeClause::as_str)
        } else {
            self.doorbell.unwrapped_mode()
        }
    }

    /// Whether the agent's own console has to show that a paste reaches it as
    /// one ([`crate::console_mode::Input::pastes`]). Codex turns bracketed
    /// paste on in its output on every Windows console, also on one that hands
    /// it a paste as keys, where a letter of the deck's line could act in a
    /// dialog (issue #2955). Claude Code was measured running with
    /// that mode on.
    #[cfg(windows)]
    fn takes_pastes(&self) -> bool {
        self.agent == Some(AgentType::Codex)
    }

    /// Whether the mode comes from a wrapper's reports.
    #[cfg(unix)]
    fn mode_is_reported(&self, store: &crate::input_mode::InputModeStore) -> bool {
        self.doorbell.wrapped() || store.observer().is_some() || store.sticky().is_some()
    }

    /// The input-mode evidence for `step`, which writes, or `None` while it has
    /// to be waited for, and the caller asks again: on Unix a wrapper's report
    /// that is late ([`crate::input_mode::InputModeStore::for_step`]), on
    /// Windows a reading that started after the step was asked for.
    fn mode_for_step(
        &self,
        store: &crate::input_mode::InputModeStore,
        step: &mut ModeStep,
    ) -> Option<Result<(), &'static str>> {
        #[cfg(unix)]
        {
            match crate::input_mode::monotonic_ns() {
                Some(now) if self.mode_is_reported(store) => store
                    .for_step(&mut step.late, now)
                    .map(|read| read.map_err(crate::input_mode::ModeClause::as_str)),
                _ => Some(self.mode_now(store)),
            }
        }
        #[cfg(windows)]
        {
            let _ = store;
            self.doorbell
                .mode_for_step(&mut step.asked, self.takes_pastes())
        }
    }

    /// Whether a ring goes on between its steps. A reading that is missing or
    /// late stops nothing here: the next step waits for its own.
    fn mode_holds(&self, store: &crate::input_mode::InputModeStore) -> bool {
        #[cfg(unix)]
        {
            let late = crate::input_mode::ModeClause::Stale.as_str();
            self.mode_now(store)
                .map_or_else(|why| why == late, |()| true)
        }
        #[cfg(windows)]
        {
            let _ = store;
            self.doorbell
                .newest_mode(crate::console_mode::BETWEEN_STEPS, self.takes_pastes())
                != Some(Err(crate::input_mode::ModeClause::Cooked.as_str()))
        }
    }

    /// From when the first-ring window is counted, for what the store knows of
    /// it: a wrapper's report, or on Windows, where none comes, the agent's
    /// first empty box on screen.
    fn anchor(&self, store: &crate::input_mode::InputModeStore) -> Option<u64> {
        #[cfg(unix)]
        {
            store.anchor()
        }
        #[cfg(windows)]
        {
            let _ = store;
            self.doorbell.screen_anchor()
        }
    }

    /// Wait for a fresh reading of the input mode before the pane's writer is
    /// taken, and answer why nothing may be typed, if the reading says so. On
    /// Unix the mode is read where it is used, and this does nothing.
    async fn mode_read(&self) -> Result<(), &'static str> {
        #[cfg(windows)]
        {
            let mut asked = None;
            loop {
                if let Some(read) = self.doorbell.mode_for_step(&mut asked, self.takes_pastes()) {
                    return read;
                }
                real_sleep(txn::SEAM_RETRY).await;
            }
        }
        #[cfg(unix)]
        Ok(())
    }

    /// PRD #2905: notes `frame`, just read from `state`, for the hold after a
    /// Codex dialog, and whether the hold stands. `frame` says what the
    /// screen shows, its `touched` unset: the person's answer to the question
    /// is a key that touches the box, and the composer drawn after it is the
    /// one the hold is for. With no clock to date the frame by, it holds.
    fn after_dialog(&self, state: &AgentBusState, frame: &txn::Frame) -> bool {
        if self.agent != Some(AgentType::Codex) {
            return false;
        }
        let shown = Shown::of(frame);
        let held = crate::input_mode::monotonic_ns()
            .is_none_or(|now| self.doorbell.after_dialog(shown, state.last_output_ns, now));
        // A dialog frame restarts the wait but is not held here: admission
        // refuses it and logs the dialog as why, as it always has.
        held && shown != Shown::Dialog
    }

    fn open(&self) -> bool {
        !self.retired.load(Ordering::SeqCst) && !self.exited.load(Ordering::SeqCst)
    }
}

/// The frame the evidence state shows now, through `profile`.
fn frame_of(
    state: &AgentBusState,
    profile: &crate::doorbell_screen::ScreenProfile,
    line: Option<&str>,
) -> txn::Frame {
    let epoch = state.evidence.layout_epoch();
    match state.evidence.clean_frame() {
        Some(grid) => crate::doorbell_screen::frame(profile, &grid, epoch, true, line),
        None => txn::Frame {
            epoch,
            clean: false,
            ..txn::Frame::default()
        },
    }
}

/// The final seam (plan §2.4): the ledger, the bus state and the mode store
/// by `try_lock`, held from the read until the driver has enqueued whatever
/// the transaction decided on it, then dropped.
struct DaemonSeam<'g> {
    generation: &'g Generation,
    step: &'g mut ModeStep,
    /// The registry's repaint nudges ([`AgentPtyRegistry::nudge_repaint`]).
    /// A nudge that started after the ring's admission read and before its
    /// transaction began is still in flight at the first seam; one from later
    /// waits for the transaction. It reads as a layout edge, so the first
    /// byte waits for it as admission would have (PR #2918 round 4).
    nudges: &'g std::sync::Mutex<HashMap<String, bool>>,
    profile: &'static crate::doorbell_screen::ScreenProfile,
    line: String,
    #[allow(clippy::type_complexity)]
    held: Option<(
        crate::ingress_ledger::LedgerHold<'g>,
        std::sync::MutexGuard<'g, AgentBusState>,
        std::sync::MutexGuard<'g, crate::input_mode::InputModeStore>,
    )>,
}

impl DaemonSeam<'_> {
    fn release(&mut self) {
        self.held = None;
    }
}

impl txn::Seam for DaemonSeam<'_> {
    fn next_step(&mut self) {
        *self.step = ModeStep::default();
    }

    fn watermark(&mut self) -> Option<u64> {
        let ledger = self.generation.ledger.try_hold()?;
        Some(ledger.marks().watermark)
    }

    fn read(&mut self) -> Option<txn::SeamRead> {
        self.held = None;
        let ledger = self.generation.ledger.try_hold()?;
        let bus = self.generation.bus.state.try_lock().ok()?;
        let mode = self.generation.mode.try_lock().ok()?;
        let nudge = self
            .nudges
            .try_lock()
            .ok()?
            .contains_key(&self.generation.agent_id);
        // Last of what can still be missing: it is used up by being read, and
        // `None` lets go of every lock above while it is waited for.
        let read = self.generation.mode_for_step(&mode, self.step)?;
        // Q35-21: read inside the ledger's hold, which keeps every person's
        // op out until the job is enqueued, so no person's op moves the epoch
        // under it. An external edit (`GenerationInput::external_edit`) can
        // still move it without the ledger; the ring's reconcile refuses that
        // case by `last_foreign <= E_admit`.
        let touched = self.generation.bus.input().touched();
        let marks = ledger.marks();
        let read = txn::SeamRead {
            watermark: marks.watermark,
            job_mark: marks.job_mark,
            frame: {
                let frame = frame_of(&bus, self.profile, Some(&self.line));
                txn::Frame {
                    touched,
                    clean: frame.clean && !nudge,
                    ..frame
                }
            },
            mode: read,
            // Under the bus's lock, with the frame.
            paste_mode: bus.output_hook.paste_mode().on(),
            open: self.generation.open(),
        };
        self.held = Some((ledger, bus, mode));
        Some(read)
    }
}

/// What admission reads of a generation, with nothing written yet.
struct AdmissionReads {
    typing: Result<Typing, &'static str>,
    /// The ledger's counters and outstanding set, in one hold.
    marks: crate::ingress_ledger::LedgerMarks,
    frame: txn::Frame,
    /// Issue #2620: the frame's grid is its profile's ready screen with no
    /// dialog ([`frame_ready_shown`]), whatever its composer shows.
    ready: bool,
    /// Issue #2620: what the frame's composer shows, read from the same grid
    /// ([`crate::doorbell_screen::ComposerShown`]).
    shown: Option<crate::doorbell_screen::ComposerShown>,
    mode: Result<(), &'static str>,
    /// Issue #2955: the agent has bracketed paste on, read with the frame.
    paste_mode: bool,
    anchor: Option<u64>,
    nudge_in_flight: bool,
    /// The generation's query-wait estimate stands ahead of now
    /// ([`txn::Admission::redraw_waiting`]).
    redraw_waiting: bool,
    /// PRD #2905: the frame is inside the hold after a Codex dialog. The tick
    /// and the typed driver ask before they decide, on an earlier frame: one
    /// that showed the dialog, or nothing whole yet, holds nothing there, and
    /// the composer can be drawn before admission reads its own.
    after_dialog: bool,
    /// PRD #1666 part 3 (Q35-21, R3 §3.5): `E_admit`, the box's input epoch
    /// in the same hold as the frame: what the ring's `Submitted` reconcile
    /// compares with.
    epoch: crate::composer_probe::epoch::InputEpoch,
}

/// The transaction's one job on the writer, from its enqueue until it ends
/// or is taken back.
struct JobSlot {
    job: DeckJob,
    started_at: Option<Instant>,
    stalled: bool,
    /// PRD #2662 M3: for a generation on an agent host, where its input
    /// stood just before the job was queued: the link connection, and the
    /// host's count of keystrokes it discarded (review R4-1).
    queued: Option<crate::doorbell_generation::InputMark>,
}

/// PRD #2662 M3: what a doorbell job's answer is read against: the
/// generation's terminal on an agent host, when it runs on one, and whose
/// generation it is, for the log.
struct JobTerminal<'a> {
    remote: Option<&'a dyn crate::doorbell_generation::RemoteTerminal>,
    pane_id: &'a str,
    agent_id: &'a str,
}

impl Generation {
    fn job_terminal(&self) -> JobTerminal<'_> {
        JobTerminal {
            remote: self.doorbell.remote().map(|remote| &**remote),
            pane_id: &self.pane_id,
            agent_id: &self.agent_id,
        }
    }
}

/// PRD #2662 M3: the longest a doorbell job's keystrokes, sent to an agent
/// host, wait for the host to confirm it wrote them before the job counts as
/// not written whole.
const REMOTE_CONFIRM_CAP: Duration = Duration::from_secs(1);

/// PRD #2662 M3: a doorbell job the writer finished for a generation on an
/// agent host, waiting for the host to confirm its keystrokes.
struct Confirming {
    accepted: usize,
    mark: crate::doorbell_generation::InputMark,
    since: Instant,
}

/// The writer's answer to a job, `accepted` bytes and `ok`, as the
/// transaction is told it: at once for a local generation; for one on an
/// agent host, a whole write waits in `confirming` for the host's
/// confirmation, and one whose link connection changed since the job was
/// queued (`queued`) ends as not written whole.
fn job_answered(
    terminal: &JobTerminal<'_>,
    accepted: usize,
    ok: bool,
    queued: Option<crate::doorbell_generation::InputMark>,
    confirming: &mut Option<Confirming>,
    pending: &mut std::collections::VecDeque<txn::Event>,
) {
    let Some(remote) = terminal.remote else {
        pending.push_back(txn::Event::JobEnded { accepted, ok });
        return;
    };
    if accepted == 0 {
        pending.push_back(txn::Event::JobEnded { accepted, ok });
        return;
    }
    // Review R4-1: the keystrokes sent end where they stand now, but the
    // host's discard count is the one read before the job was queued. Read
    // now, it may already count this job's keystrokes, dropped with a
    // generation that ended and reported before the writer's answer was
    // read, and the drop would then read as a write.
    let mark = match (queued, remote.input_mark()) {
        (Some(queued), Some(now)) if ok && now.connection == queued.connection => {
            Some(crate::doorbell_generation::InputMark {
                discarded: queued.discarded,
                ..now
            })
        }
        _ => None,
    };
    match mark {
        Some(mark) => {
            *confirming = Some(Confirming {
                accepted,
                mark,
                since: Instant::now(),
            })
        }
        None => {
            tracing::warn!(
                target: "doorbell",
                pane_id = %terminal.pane_id,
                agent_id = %terminal.agent_id,
                "doorbell: the agent link was cut while the doorbell typed; the attempt is not counted as typed and is not typed again"
            );
            pending.push_back(txn::Event::JobEnded {
                accepted,
                ok: false,
            });
        }
    }
}

/// Look at a job waiting in `confirming` again: the host confirmed it (the
/// write ends whole), the link was cut first or the host did not confirm in
/// [`REMOTE_CONFIRM_CAP`] (it ends not whole), or it waits on.
fn job_confirmed(
    terminal: &JobTerminal<'_>,
    confirming: &mut Option<Confirming>,
    pending: &mut std::collections::VecDeque<txn::Event>,
) {
    let (Some(waiting), Some(remote)) = (confirming.as_ref(), terminal.remote) else {
        return;
    };
    let ok = match remote.input_settled(waiting.mark) {
        crate::doorbell_generation::InputSettled::Done => true,
        crate::doorbell_generation::InputSettled::Pending
            if waiting.since.elapsed() < REMOTE_CONFIRM_CAP =>
        {
            return;
        }
        settled => {
            tracing::warn!(
                target: "doorbell",
                pane_id = %terminal.pane_id,
                agent_id = %terminal.agent_id,
                ?settled,
                "doorbell: the agent host did not confirm the doorbell's keystrokes; the attempt is not counted as typed and is not typed again"
            );
            false
        }
    };
    let accepted = waiting.accepted;
    *confirming = None;
    pending.push_back(txn::Event::JobEnded { accepted, ok });
}

/// Ring evidence from the pane's channel, kept when it is this
/// generation's and carries a token.
fn note_evidence(
    got: Result<RingEvidence, broadcast::error::RecvError>,
    agent: &str,
    pending: &mut std::collections::VecDeque<txn::Event>,
) {
    if let Ok(seen) = got
        && seen.agent_id == agent
        && let Some(token) = txn::RingToken::parse(&seen.token)
    {
        pending.push_back(txn::Event::Evidence {
            token,
            exact: seen.shape == crate::event::PromptShape::Exact,
        });
    }
}

/// A wait on the wall clock, which the transaction's deadline lives on, and
/// not on Tokio's (see [`within_real_time`]).
async fn real_sleep(duration: Duration) {
    let _ = real_time_alarm(duration).await;
}

/// Issue #2620 (review R8): how long the typing task keeps asking a typed
/// press's admission that reads [`TypedAdmission::Contended`] before it takes
/// the press as no longer admitted (nothing written: the driver queues it
/// again). Asked off the writer thread, between async sleeps, so no worker
/// or writer is held meanwhile.
const ADMISSION_CONTENDED_WAIT: Duration = Duration::from_millis(100);

/// Issue #2620 (review R8): whether a typed press is still admitted, read
/// from the async typing task: a contended read is asked again after a
/// short async sleep, for at most [`ADMISSION_CONTENDED_WAIT`], and still
/// contended then reads as not admitted.
pub(super) async fn admission_now(admitted: &TypedAdmissionCheck) -> bool {
    let until = Instant::now() + ADMISSION_CONTENDED_WAIT;
    loop {
        match admitted() {
            TypedAdmission::Holds => return true,
            TypedAdmission::Lapsed | TypedAdmission::MovedByOutput => return false,
            TypedAdmission::Contended if Instant::now() >= until => return false,
            TypedAdmission::Contended => real_sleep(Duration::from_millis(1)).await,
        }
    }
}

/// Whether the pane still reads single keys, read for one step of a typed
/// press (its paste, then its Enter). What is not there yet is asked again
/// after a short async sleep, until `deadline` at the latest, and still missing
/// then reads as no.
async fn mode_for_step(generation: &Generation, deadline: Instant) -> bool {
    // The evidence bounds its own wait; this one is for a contended store.
    #[cfg(windows)]
    let evidence = crate::console_mode::ANSWER_WAIT;
    #[cfg(unix)]
    let evidence = crate::input_mode::MODE_LATE_WAIT;
    let until = (Instant::now() + evidence + ADMISSION_CONTENDED_WAIT).min(deadline);
    let mut step = ModeStep::default();
    loop {
        let read = generation
            .mode
            .try_lock()
            .ok()
            .and_then(|store| generation.mode_for_step(&store, &mut step));
        match read {
            Some(Ok(())) => return true,
            Some(Err(clause)) => {
                tracing::debug!(
                    target: "doorbell",
                    agent_id = %generation.agent_id,
                    clause,
                    "typed press: the pane's input mode refuses this step"
                );
                return false;
            }
            None if Instant::now() >= until => return false,
            None => real_sleep(txn::SEAM_RETRY).await,
        }
    }
}

impl AgentPtyRegistry {
    /// Write `frame` now when it is a terminal's own report and a ring holds
    /// `agent_id`'s writer ([`ReportLane`]); any other frame, one no ring
    /// takes, and one whose pane is no longer `live` (`None`: ask again) when
    /// the ring gets to it, comes back for the usual way.
    pub(crate) async fn write_during_ring(
        &self,
        agent_id: &str,
        frame: UserFrame,
        live: impl Fn() -> Option<bool> + Send + 'static,
    ) -> DuringRing {
        let frame = Box::new(frame);
        let handles = {
            let inner = self.inner.lock();
            inner
                .agents
                .get(agent_id)
                .map(|agent| (Arc::clone(&agent.bus), Arc::clone(&agent.doorbell)))
        };
        let Some((bus, doorbell)) = handles else {
            return DuringRing::NotTaken(frame);
        };
        if !bus.input().passes_a_ring(frame.bytes()) {
            return DuringRing::NotTaken(frame);
        }
        let answer = match doorbell.reports.offer(frame, live) {
            Ok(answer) => answer,
            Err(frame) => return DuringRing::NotTaken(frame),
        };
        let gone = || DuringRing::Written(Err(PtyWriterThread::gone()));
        match answer.await {
            Ok(ReportAnswer::Submitted(write)) => match write.0.await {
                Ok(done) => DuringRing::Written(done.result),
                Err(_) => gone(),
            },
            Ok(ReportAnswer::Held) => DuringRing::Held,
            Ok(ReportAnswer::NotTaken(frame)) => DuringRing::NotTaken(frame),
            // The lane answers every offer it takes; this is its lock
            // poisoned.
            Err(_) => gone(),
        }
    }

    /// `agent_id`'s handles, when it still holds `pane_id`.
    pub(crate) fn doorbell_generation(&self, pane_id: &str, agent_id: &str) -> Option<Generation> {
        let inner = self.inner.lock();
        let agent = inner.agents.get(agent_id)?;
        if agent.pane_id_env.as_deref() != Some(pane_id) {
            return None;
        }
        Some(Generation {
            agent_id: agent_id.to_string(),
            pane_id: pane_id.to_string(),
            bus: Arc::clone(&agent.bus),
            ledger: Arc::clone(&agent.ingress),
            mode: Arc::clone(&agent.input_mode),
            doorbell: Arc::clone(&agent.doorbell),
            retired: Arc::clone(&agent.pane_retired),
            exited: Arc::clone(&agent.exited),
            writer: Arc::clone(&agent.writer),
            physical: agent.gate.physical(),
            agent: agent
                .spawn_agent_type
                .clone()
                .or_else(|| agent.agent_type.clone()),
            child_pid: agent.child.process_id(),
        })
    }

    /// Issue #2620: whether the start-up window in which `agent_id`'s
    /// generation in `pane_id` could latch its release from its header has
    /// closed (its first prompt, the byte limit, its exit, or the scanner
    /// dropped), so a release it has not latched by now it never will.
    /// `None` when the pane holds no such generation.
    pub fn release_window_closed(&self, pane_id: &str, agent_id: &str) -> Option<bool> {
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        let state = generation
            .bus
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Some(state.release.closed().is_some())
    }

    /// What the doorbell may type into `generation` under, or the clause
    /// that holds it (plan §4.6): the activation table over the
    /// generation's effective agent type and latched release, with the e2e
    /// build's stand-in editor typed into under its own profile.
    /// `hook_route` says whether the generation's own prompt hook reports
    /// its prompts.
    pub(crate) fn doorbell_typing(
        &self,
        generation: &Generation,
        hook_route: bool,
    ) -> Result<Typing, &'static str> {
        self.doorbell_typing_from(generation, hook_route, |state| Some(state.lock().unwrap()))
            .expect("a blocking read always reads")
    }

    /// [`Self::doorbell_typing`] with the generation's bus state read by
    /// `try_lock`: `None` while it is contended, for a reader that holds the
    /// writer and so must not wait on it (plan §2.3).
    fn doorbell_typing_now(
        &self,
        generation: &Generation,
        hook_route: bool,
    ) -> Option<Result<Typing, &'static str>> {
        self.doorbell_typing_from(generation, hook_route, |state| state.try_lock().ok())
    }

    fn doorbell_typing_from<'s>(
        &self,
        generation: &'s Generation,
        hook_route: bool,
        lock: impl FnOnce(&'s Mutex<AgentBusState>) -> Option<std::sync::MutexGuard<'s, AgentBusState>>,
    ) -> Option<Result<Typing, &'static str>> {
        #[cfg(feature = "e2e")]
        if let (Some(binary), Some(profile)) = (
            generation.doorbell.standin(),
            generation.doorbell.standin_profile(),
        ) {
            // PRD #2662 M3: an agent host's process is not on this machine to
            // be looked at; its stand-in is the command it was started with.
            let running = generation.doorbell.remote().is_some()
                || crate::doorbell_screen::standin_running(generation.child_pid, binary);
            if !running {
                return Some(Err(crate::doorbell_activation::NoGo::UnknownAgent.clause()));
            }
            return Some(Ok(Typing {
                profile,
                caps: txn::Caps {
                    delete_key: true,
                    placeholder: true,
                    hook_route: false,
                    transcript_route: true,
                    staged_head: None,
                },
                settle: Duration::ZERO,
                verdict: "Go (e2e stand-in)".to_string(),
                release: None,
            }));
        }
        let agent = generation.agent.clone();
        let (latch, evidence_profile) = {
            let state = lock(&generation.bus.state)?;
            let latch = agent
                .as_ref()
                .map(|a| state.release.latched_for(a))
                .unwrap_or(crate::doorbell_activation::LatchedRelease::Unseen);
            (latch, state.evidence.profile())
        };
        Some(self.typing_for(
            hook_route,
            agent,
            latch,
            evidence_profile,
            generation.doorbell.switch(),
        ))
    }

    /// The verdict and its typing, from what the generation latched, under
    /// the doorbell switch it was started with.
    fn typing_for(
        &self,
        hook_route: bool,
        agent: Option<AgentType>,
        latch: crate::doorbell_activation::LatchedRelease,
        evidence_profile: Option<&'static crate::doorbell_screen::ScreenProfile>,
        switch: &crate::doorbell_switch::DoorbellSwitch,
    ) -> Result<Typing, &'static str> {
        use crate::doorbell_activation::{AGENT_FACTS, Activation, facts_for};
        let verdict = crate::doorbell_generation::generation_activation(
            &AGENT_FACTS,
            agent.as_ref(),
            &latch,
            switch,
        );
        let released = match &latch {
            crate::doorbell_activation::LatchedRelease::Known(release) => Some(release.clone()),
            _ => None,
        };
        let (profile_id, staged, settle) = match &verdict {
            Activation::Go {
                profile,
                staged,
                settle,
            } => (*profile, *staged, *settle),
            Activation::NoGo(no_go) => return Err(no_go.clause()),
        };
        if cfg!(windows)
            && agent == Some(AgentType::Codex)
            && released.as_ref().is_some_and(|release| {
                !crate::doorbell_activation::codex_reads_pastes_on_windows(release)
            })
        {
            return Err(crate::input_mode::ModeClause::PasteAsKeys.as_str());
        }
        // `Go` names the profile of the agent's own facts; the screen must
        // be read under that profile too, which it is once the evidence has
        // taken up the agent's type.
        let Some(profile) = crate::doorbell_screen::profile(profile_id)
            .filter(|p| evidence_profile.is_some_and(|e| e.id == p.id))
        else {
            return Err(crate::doorbell_activation::NoGo::UnknownAgent.clause());
        };
        let Some(record) = agent.as_ref().and_then(|a| facts_for(&AGENT_FACTS, a)) else {
            return Err(crate::doorbell_activation::NoGo::AgentNotSupported.clause());
        };
        let verified = |m: bool| m;
        let caps = txn::Caps {
            delete_key: verified(record.delete_key.verified().is_some()),
            placeholder: verified(record.placeholder_empty.verified().is_some()),
            hook_route: hook_route
                && matches!(
                    agent,
                    Some(AgentType::ClaudeCode | AgentType::Codex | AgentType::Antigravity)
                ),
            transcript_route: record.transcript_echo.verified().is_some(),
            // Q27: the first stage is the token head alone.
            staged_head: staged.then_some(crate::doorbell_screen::TOKEN_HEAD_CHARS),
        };
        #[cfg(test)]
        let settle = self
            .doorbell_settle_for_test
            .lock()
            .unwrap()
            .unwrap_or(settle);
        Ok(Typing {
            profile,
            caps,
            settle,
            verdict: format!("{verdict:?}"),
            release: released.as_ref().map(ToString::to_string),
        })
    }

    /// Admission's reads (plan §1.1 step 1), each lock by `try_lock`: `None`
    /// while any is contended, since the caller holds the writer. The
    /// ledger, the bus state and the mode store are held together, in the
    /// final seam's order, and the input epoch is read while they are, so the
    /// frame, whether the box is touched, the mode and the ledger's marks are
    /// one moment.
    fn admission_reads(&self, generation: &Generation, hook_route: bool) -> Option<AdmissionReads> {
        let typing = self.doorbell_typing_now(generation, hook_route)?;
        let ledger = generation.ledger.try_hold()?;
        let state = generation.bus.state.try_lock().ok()?;
        let store = generation.mode.try_lock().ok()?;
        let epoch = generation.bus.input().epoch();
        let redraw_waiting = generation
            .bus
            .input()
            .query_wait_estimate()
            .is_some_and(|at| Instant::now() < at);
        let (frame, ready, shown, after_dialog) = match &typing {
            Ok(typing) => {
                let (frame, ready, shown) =
                    frame_ready_shown(&state, typing.profile, generation.agent.as_ref());
                let after_dialog = generation.after_dialog(&state, &frame);
                (
                    txn::Frame {
                        touched: epoch.touched(),
                        ..frame
                    },
                    ready,
                    shown,
                    after_dialog,
                )
            }
            Err(_) => (txn::Frame::default(), false, None, false),
        };
        let reads = AdmissionReads {
            marks: ledger.marks(),
            frame,
            ready,
            shown,
            mode: generation.mode_now(&store),
            paste_mode: state.output_hook.paste_mode().on(),
            anchor: generation.anchor(&store),
            nudge_in_flight: false,
            redraw_waiting,
            after_dialog,
            typing,
            epoch,
        };
        drop((store, state, ledger));
        let nudge_in_flight = self
            .repaint_nudges
            .try_lock()
            .ok()?
            .contains_key(&generation.agent_id);
        Some(AdmissionReads {
            nudge_in_flight,
            ..reads
        })
    }

    /// The clause that holds `agent_id`'s generation in `pane_id` from the
    /// typed doorbell right now, for its card (plan §5.1 row 8): its
    /// activation, its input-mode evidence, its spent attempt numbers, no
    /// submit route. `None` when the doorbell may type, or the generation is
    /// gone.
    pub fn doorbell_refusal(
        &self,
        pane_id: &str,
        agent_id: &str,
        hook_route: bool,
    ) -> Option<&'static str> {
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        let typing = match self.doorbell_typing(&generation, hook_route) {
            Ok(typing) => typing,
            Err(clause) => return Some(clause),
        };
        // On Windows the first reading is asked for here. Until it is in, the
        // mode refuses nothing: a ring waits for a reading of its own.
        #[cfg(windows)]
        let mode = generation
            .doorbell
            .newest_mode(
                crate::console_mode::WHILE_WAITING,
                generation.takes_pastes(),
            )
            .unwrap_or(Ok(()));
        #[cfg(unix)]
        let mode = generation.mode_now(&generation.mode.lock().unwrap());
        if let Err(clause) = mode {
            return Some(clause);
        }
        // The same clause the publisher gives WAKE (Q18).
        if generation.doorbell.counter().exhausted() {
            return Some("attempt_exhausted");
        }
        if !(typing.caps.hook_route || typing.caps.transcript_route) {
            return Some("no_submit_route");
        }
        None
    }

    /// Issues #2955, #2956: why the deck's own line, naming message
    /// `message`, isn't rung into `agent_id`'s generation in `pane_id`, for a
    /// reason a typed press doesn't share: a press is one paste, whose text
    /// the driver judges itself, so [`Self::doorbell_refusal`], which both
    /// paths ask, says nothing of these. Reads no file: a key binding is what
    /// the rings' own reads found.
    pub fn doorbell_ring_refusal(
        &self,
        pane_id: &str,
        agent_id: &str,
        message: &str,
    ) -> Option<RingRefusal> {
        use crate::composer_probe::ring_keys::RingKeysHold;
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        if generation.agent != Some(AgentType::Codex) {
            return None;
        }
        if let Some(hold) = generation.doorbell.ring_keys().and_then(|k| k.hold()) {
            use crate::inbox_display::{HoldCause, HoldDetail};
            let bound = matches!(hold, RingKeysHold::Bound(_));
            let cause = match hold {
                RingKeysHold::Bound(_) => Some(HoldCause::KeyBinding),
                // On Windows this can last as long as the pane does.
                RingKeysHold::Unreadable => cfg!(windows).then_some(HoldCause::BindingsUnreadable),
            };
            return Some(RingRefusal {
                clause: hold.clause(),
                lasting: bound,
                detail: cause.map(|cause| HoldDetail::new(cause, None, None)),
            });
        }
        let rest = crate::doorbell::doorbell_line_naming(message, &doorbell_command());
        txn::paste_refusal(&rest).map(|clause| RingRefusal {
            clause,
            lasting: true,
            detail: None,
        })
    }

    /// Issue #2956: read a Codex generation's key bindings now, before a ring
    /// takes the writer, and say whether one of them, or not being able to
    /// read them, refuses it. The files are read on a thread of the check's
    /// own with no lock held, and a read that outlasts `bound` counts as
    /// unreadable, now and for the card.
    pub(crate) async fn ring_keys_refuse(
        &self,
        generation: &Generation,
        bound: Duration,
    ) -> Option<&'static str> {
        use crate::composer_probe::ring_keys::RingKeysHold;
        if generation.agent != Some(AgentType::Codex) {
            return None;
        }
        let Some(keys) = generation.doorbell.ring_keys().cloned() else {
            return Some(RingKeysHold::Unreadable.clause());
        };
        let held = keys.hold();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let read = keys.start(&generation.agent_id, generation.child_pid, move |answer| {
            let _ = tx.send(answer);
        });
        let answer = match read {
            Err(hold) => Err(hold),
            Ok(read) => match within_real_time(bound, rx).await {
                Some(Ok(answer)) => answer,
                _ => {
                    keys.give_up(read);
                    Err(RingKeysHold::Unreadable)
                }
            },
        };
        if keys.hold() != held {
            self.request_reprojection(&generation.pane_id, &generation.agent_id);
        }
        answer.err().map(|hold| hold.clause())
    }

    /// PRD #1666 part 3 (Q35-21, R3 §3.6): why the doorbell holds for
    /// `agent_id`'s generation in `pane_id` when its box is touched and its
    /// observer, with `permission` (`None`: no observer), can't check it
    /// ([`PaneInputHold::unchecked`]): `cannot_check` while the permission
    /// waits for the release's header or the agent's binding, or when the
    /// deck refused the agent's export directory (Q35-27); otherwise the
    /// route that still delivers the message, which no notice of the deck's
    /// can now: a Claude generation's own fetch (`needs_fetch`: no native
    /// waiter is armed for it, or the doorbell would not be asked), and for
    /// one in a sandbox and every other agent a prompt or turn-end hand-over (`cannot_type`).
    pub fn doorbell_unchecked_hold(
        &self,
        pane_id: &str,
        agent_id: &str,
        permission: Option<crate::composer_probe::Permission>,
    ) -> crate::inbox_display::WakeHold {
        use crate::composer_probe::{InertCause, Permission};
        use crate::inbox_display::WakeHold;
        // Q35-27: a refused export directory holds the box with its own
        // reason (`doorbell_hold_detail`), whatever the agent.
        if matches!(
            permission,
            Some(Permission::Pending | Permission::Inert(InertCause::ExportDirectory))
        ) {
            return WakeHold::CannotCheck;
        }
        let generation = self.doorbell_generation(pane_id, agent_id);
        // PRD #2662: `needs_fetch` says to reinstall the integration, which
        // gives an agent in a sandbox no check of its box either.
        let sandboxed = generation
            .as_ref()
            .is_some_and(|generation| generation.doorbell.remote().is_some());
        match generation.and_then(|generation| generation.agent) {
            Some(AgentType::ClaudeCode) if !sandboxed => WakeHold::NeedsFetch,
            _ => WakeHold::CannotType,
        }
    }

    /// PRD #1666 part 3, Q28: whether `agent_id`'s generation in `pane_id`
    /// may be rung before its own hooks report: its effective agent's first
    /// hook comes with its first prompt
    /// ([`crate::agent_registry::FirstHook::WithFirstPrompt`]) and its own
    /// latched release is activated. That is permission to try, not
    /// readiness: every ring's transaction still needs the generation's own
    /// Clean frame of the empty ready composer, mode evidence and settle
    /// anchor, and no hook route is assumed (`hook_route` stays false, so
    /// submit evidence is the transcript's).
    pub fn doorbell_ready_before_hooks(&self, pane_id: &str, agent_id: &str) -> bool {
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return false;
        };
        let Some(agent) = generation.agent.as_ref() else {
            return false;
        };
        crate::agent_registry::spec(agent).first_hook
            == crate::agent_registry::FirstHook::WithFirstPrompt
            && self.doorbell_typing(&generation, false).is_ok()
    }

    /// Whether `agent_id`'s first ring still waits out the settle window
    /// (plan §4.4), so its hold clock is paused. A release with no window
    /// waits for nothing. An unwrapped generation's anchor is its first Clean
    /// frame showing the empty ready composer, noted here when the doorbell
    /// first sees it as well as at admission.
    pub fn doorbell_settling(&self, pane_id: &str, agent_id: &str, hook_route: bool) -> bool {
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return false;
        };
        let Ok(typing) = self.doorbell_typing(&generation, hook_route) else {
            return false;
        };
        if typing.settle.is_zero() {
            return false;
        }
        let Some(now) = crate::input_mode::monotonic_ns() else {
            return true;
        };
        if generation.doorbell.settles_from_screen() {
            let touched = generation.bus.input().touched();
            let ready = txn::Frame {
                touched,
                ..frame_of(&generation.bus.state.lock().unwrap(), typing.profile, None)
            }
            .empty_and_ready();
            if ready {
                generation.doorbell.note_ready_frame(now);
            }
        }
        let anchor = generation.anchor(&generation.mode.lock().unwrap());
        generation.doorbell.settling(anchor, typing.settle, now)
    }

    /// PRD #2905: whether a Codex generation waits out the hold after a
    /// dialog ([`crate::doorbell_generation::DialogQuiet`]): reads the
    /// generation's frame now, notes it, and says whether a box check, a
    /// ring or a typed press must wait. The doorbell's tick and the typed
    /// driver both ask. A frame that shows a dialog is left to admission,
    /// which refuses it. Every other agent, and a generation the deck won't
    /// type into, waits for nothing here.
    pub fn doorbell_after_dialog(&self, pane_id: &str, agent_id: &str, hook_route: bool) -> bool {
        self.doorbell_generation(pane_id, agent_id)
            .is_some_and(|generation| self.generation_after_dialog(&generation, hook_route))
    }

    /// [`Self::doorbell_after_dialog`] for a generation already looked up:
    /// the box check's admission asks it with the writer held.
    pub(crate) fn generation_after_dialog(
        &self,
        generation: &Generation,
        hook_route: bool,
    ) -> bool {
        if generation.agent != Some(AgentType::Codex) {
            return false;
        }
        let Ok(typing) = self.doorbell_typing(generation, hook_route) else {
            return false;
        };
        let state = generation.bus.state.lock().unwrap();
        generation.after_dialog(&state, &frame_of(&state, typing.profile, None))
    }

    /// Whether `agent_id`'s doorbell is suspended on an attempt.
    pub fn doorbell_suspended(&self, agent_id: &str) -> bool {
        self.generation_doorbell(agent_id)
            .is_some_and(|doorbell| doorbell.suspended())
    }

    /// Whether an attempt that gave up may still have part of its line in
    /// `agent_id`'s box.
    pub fn doorbell_left_in_box(&self, agent_id: &str) -> bool {
        self.generation_doorbell(agent_id)
            .is_some_and(|doorbell| doorbell.left_in_box().is_some())
    }

    /// What an attempt left in `generation`'s box, when it can be taken back
    /// now: the screen shows the start of the deck's line and nothing else, or
    /// an empty box, and no person's bytes were written since the attempt
    /// began. `None` too while a lock is contended, and it is asked again.
    fn removable_now(
        &self,
        generation: &Generation,
        hook_route: bool,
    ) -> Option<(
        crate::doorbell_generation::LeftInBox,
        Typing,
        txn::Frame,
        u64,
    )> {
        let held = generation.doorbell.left_in_box()?;
        if !held.due(Instant::now()) || !generation.open() {
            return None;
        }
        let typing = self.doorbell_typing_now(generation, hook_route)?.ok()?;
        let marks = generation.ledger.try_hold()?.marks();
        if marks.job_mark != held.left.j0() {
            // A person's bytes went in since: the box is theirs to clear.
            generation.doorbell.forget_left_in_box();
            return None;
        }
        let state = generation.bus.state.try_lock().ok()?;
        let frame = frame_of(&state, typing.profile, Some(held.left.line()));
        let after_dialog = generation.after_dialog(&state, &frame);
        drop(state);
        let nudged = self
            .repaint_nudges
            .try_lock()
            .ok()?
            .contains_key(&generation.agent_id);
        (marks.outstanding == 0 && !after_dialog && !nudged && held.left.removable(&frame))
            .then_some((held, typing, frame, marks.watermark))
    }

    /// Whether [`Self::take_back_left_line`] has something to do now.
    pub fn doorbell_take_back_due(&self, pane_id: &str, agent_id: &str, hook_route: bool) -> bool {
        self.doorbell_generation(pane_id, agent_id)
            .is_some_and(|generation| self.removable_now(&generation, hook_route).is_some())
    }

    /// Delete what an attempt that gave up left in the agent's box
    /// ([`txn::Txn::remove_leftover`]), and lift the suspension once the box shows
    /// empty, so the doorbell rings again on its schedule. `None` when there
    /// was nothing to do after all.
    pub async fn take_back_left_line(
        self: &Arc<Self>,
        pane_id: &str,
        agent_id: &str,
        hook_route: bool,
    ) -> Option<RingReport> {
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        let stall = self.pty_write_stall_bound();
        let guard = within_real_time(stall, Arc::clone(&generation.writer).lock_owned()).await?;
        if !guard.physical_boundary().line_may_start() {
            return None;
        }
        let registry = Arc::clone(self);
        // Supervised as a ring is: the task owns the writer.
        tokio::spawn(async move {
            let evidence = registry.subscribe_doorbell_evidence(&generation.pane_id);
            // Read again under the writer: a person's bytes may have gone in
            // while this waited for it.
            let (held, typing, frame, watermark) =
                registry.removable_now(&generation, hook_route)?;
            let txn = txn::Txn::remove_leftover(
                generation.doorbell.cell(),
                &held.left,
                &frame,
                watermark,
                Instant::now(),
            );
            tracing::info!(
                target: "doorbell",
                pane_id = %generation.pane_id,
                agent_id = %generation.agent_id,
                attempt = txn.attempt(),
                "taking back what an earlier doorbell attempt left in the box"
            );
            Some(
                registry
                    .drive_txn(
                        &generation,
                        guard,
                        txn,
                        typing.profile,
                        held.admitted_epoch,
                        evidence,
                        || async { true },
                    )
                    .await,
            )
        })
        .await
        .ok()
        .flatten()
    }

    /// Whether `agent_id`'s evidence state is waiting for the agent to redraw
    /// after a layout edge (Dirty), which only an agent's own redraw or a
    /// refresh nudge ends.
    pub fn doorbell_evidence_dirty(&self, agent_id: &str) -> bool {
        let bus = {
            let inner = self.inner.lock();
            inner.agents.get(agent_id).map(|a| Arc::clone(&a.bus))
        };
        bus.is_some_and(|bus| {
            matches!(
                bus.evidence().0,
                crate::evidence_state::EvidenceStatus::Dirty { .. }
                    | crate::evidence_state::EvidenceStatus::Pending { .. }
            )
        })
    }

    /// How many layout edges no repaint nudge made in `agent_id`'s
    /// generation, 0 for one that is gone: the doorbell's evidence-refresh
    /// nudge may fire again in an episode once this moves (issue #2940).
    pub fn doorbell_outside_edges(&self, agent_id: &str) -> u64 {
        let bus = {
            let inner = self.inner.lock();
            inner.agents.get(agent_id).map(|a| Arc::clone(&a.bus))
        };
        bus.map_or(0, |bus| bus.outside_edges())
    }

    /// PRD #1666 part 3 (Q35-18b, O1; A1 §4.3, A2 §6, A3 §6.4): whether
    /// `agent_id`'s evidence-refresh nudge may fire at `now`: its evidence
    /// is Dirty or Pending and `now` has reached its generation's query-wait
    /// estimate, or there is none
    /// ([`crate::composer_probe::query_wait::nudge_due`]). An agent that
    /// redraws by itself before then needs no nudge. Availability only: it
    /// decides nothing about safety, and once the size changes and queries
    /// stop, the estimate stops moving and the nudge comes due.
    pub fn doorbell_nudge_due(&self, agent_id: &str, now: Instant) -> bool {
        let bus = {
            let inner = self.inner.lock();
            inner.agents.get(agent_id).map(|a| Arc::clone(&a.bus))
        };
        bus.is_some_and(|bus| {
            let evidence = bus.evidence().0;
            crate::composer_probe::query_wait::nudge_due(
                &evidence,
                bus.input().query_wait_estimate(),
                now,
            )
        })
    }

    /// PRD #1666 part 3, round 5-wake (plan §1.1): ring the doorbell for
    /// message `message` in `pane_id`, whose live generation must be
    /// `agent_id`: one transaction, from admission to release, on the real
    /// writer. `still_admitted` is asked before admission and again while
    /// the transaction holds the writer; `hook_route` says whether the
    /// generation's own prompt hook reports its prompts. Never admits while
    /// the generation's doorbell is suspended.
    pub async fn ring_doorbell<F, Fut>(
        self: &Arc<Self>,
        pane_id: &str,
        agent_id: &str,
        message: crate::inbox::MessageId,
        hook_route: bool,
        still_admitted: F,
    ) -> RingReport
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send,
    {
        match self.writer_target_for_pane(pane_id) {
            Some(target)
                if target.agent_id == agent_id && !target.exited.load(Ordering::SeqCst) => {}
            _ => return RingReport::before_admission(RingOutcome::NotOwner),
        }
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return RingReport::before_admission(RingOutcome::NotOwner);
        };
        // The doorbell reads the cell for the generation it is about to
        // ring (plan §3.4′): a suspended one is not admitted.
        if generation.doorbell.suspended() {
            return RingReport::before_admission(RingOutcome::Suspended);
        }
        if let Err(clause) = generation.mode_read().await {
            return RingReport::before_admission(RingOutcome::Txn(txn::Outcome::NothingWritten(
                txn::NotTyped::CannotType(clause),
            )));
        }
        let stall = self.pty_write_stall_bound();
        // PRD #1666 part 3 (Q35-16, core §4.8): a deck line starts only where
        // the bytes the pane took leave its input in ground or after a lone
        // ESC, so a ring waits, before it takes the writer, for a paste or
        // escape sequence the user is part-way through to finish: the writer
        // stays free for the bytes that finish it. Bounded as taking the
        // writer is; still inside one then, nothing is written and the
        // doorbell tries later.
        if within_real_time(stall, generation.physical.until_line())
            .await
            .is_none()
        {
            return RingReport::before_admission(RingOutcome::Txn(txn::Outcome::NothingWritten(
                txn::NotTyped::OffGround,
            )));
        }
        // Issue #2956: the last thing before the writer. A binding changed
        // after this read and before the head is written isn't seen: the wait
        // for the writer and admission's reads are what lies between.
        if let Some(clause) = self.ring_keys_refuse(&generation, stall).await {
            return RingReport::before_admission(RingOutcome::Txn(txn::Outcome::NothingWritten(
                txn::NotTyped::CannotType(clause),
            )));
        }
        let Some(guard) =
            within_real_time(stall, Arc::clone(&generation.writer).lock_owned()).await
        else {
            return RingReport::before_admission(RingOutcome::NotReading);
        };
        // Bytes accepted between the wake and the writer can have left it
        // inside a sequence again: then this attempt writes nothing. The
        // writer checks again when it comes to each job (I-8).
        if !guard.physical_boundary().line_may_start() {
            return RingReport::before_admission(RingOutcome::Txn(txn::Outcome::NothingWritten(
                txn::NotTyped::OffGround,
            )));
        }
        // The one deadline of the whole hold (plan §2.3): `D` runs from the
        // moment the writer is the ring's, so admission's reads spend the same
        // budget as the transaction. The transaction moves its own copy while
        // the echo is late and nobody waits (`Txn::hold_longer`).
        let deadline = Instant::now() + txn::TXN_MAX;
        let registry = Arc::clone(self);
        // Supervised: the task owns the writer, so dropping the caller (a
        // doorbell tick, a shutdown path) detaches it and does not drop the
        // guard. It ends at a terminal state or at the deadline.
        let task = tokio::spawn(async move {
            registry
                .run_ring(
                    generation,
                    guard,
                    deadline,
                    message,
                    hook_route,
                    still_admitted,
                )
                .await
        });
        task.await
            .unwrap_or_else(|_| RingReport::before_admission(RingOutcome::NotReading))
    }

    async fn run_ring<F, Fut>(
        self: Arc<Self>,
        generation: Generation,
        guard: tokio::sync::OwnedMutexGuard<PaneWriter>,
        deadline: Instant,
        message: crate::inbox::MessageId,
        hook_route: bool,
        still_admitted: F,
    ) -> RingReport
    where
        F: Fn() -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
    {
        generation.doorbell.ring_took_writer();
        let pane = generation.pane_id.clone();
        let agent = generation.agent_id.clone();
        let left = || deadline.saturating_duration_since(Instant::now());
        let expired = |guard| {
            drop(guard);
            RingReport::before_admission(RingOutcome::Txn(txn::Outcome::NothingWritten(
                txn::NotTyped::Deadline,
            )))
        };
        // Read again under the writer: a ring queued behind one that
        // suspended the cell is not admitted either.
        if generation.doorbell.suspended() {
            drop(guard);
            return RingReport::before_admission(RingOutcome::Suspended);
        }
        let evidence = self.subscribe_doorbell_evidence(&pane);
        // Step 1: admission, with nothing written yet. The generation's
        // locks and the pane input state are read by `try_lock` and retried
        // until `D`, the admission check reads the hub the same way, and the
        // awaits wait at most for what is left of `D`. Leaf locks on the way
        // (the evidence channel map) are waited on, and `D` does not bound
        // that wait.
        let drained = within_real_time(Duration::from_millis(100).min(left()), guard.until_idle())
            .await
            .is_some();
        #[cfg(test)]
        self.admission_seam_run();
        let reads = loop {
            if let Some(reads) = self.admission_reads(&generation, hook_route) {
                break reads;
            }
            if left().is_zero() {
                return expired(guard);
            }
            real_sleep(txn::SEAM_RETRY.min(left())).await;
        };
        let AdmissionReads {
            typing,
            marks,
            frame,
            mode,
            paste_mode,
            anchor,
            nudge_in_flight,
            redraw_waiting,
            after_dialog,
            epoch: admitted_epoch,
            ready: _,
            shown: _,
        } = reads;
        // Idle is one snapshot with `W0` and `J0`: a human ticket outstanding
        // in it refuses the ring, and one admitted after it moves the
        // watermark the first seam checks (Q19).
        let ledger_idle = drained && marks.outstanding == 0;
        let now_ns = crate::input_mode::monotonic_ns().unwrap_or(0);
        if frame.empty_and_ready() && generation.doorbell.settles_from_screen() {
            generation.doorbell.note_ready_frame(now_ns);
        }
        let settle = typing.as_ref().map_or(Duration::ZERO, |t| t.settle);
        let settling = generation.doorbell.settling(anchor, settle, now_ns) || after_dialog;
        let Some(still) = within_real_time(left(), still_admitted()).await else {
            return expired(guard);
        };
        if left().is_zero() {
            return expired(guard);
        }
        let caps = typing.as_ref().map_or(
            txn::Caps {
                delete_key: false,
                placeholder: false,
                hook_route: false,
                transcript_route: false,
                staged_head: None,
            },
            |t| t.caps,
        );
        let admission = txn::Admission {
            activation: typing.as_ref().map(|_| ()).map_err(|clause| *clause),
            mode,
            paste_mode,
            ledger_idle,
            watermark: marks.watermark,
            job_mark: marks.job_mark,
            frame,
            nudge_in_flight,
            redraw_waiting,
            settling,
            submit_route: caps.hook_route || caps.transcript_route,
            still_admitted: still,
            command: doorbell_command(),
        };
        let draw = || {
            let mut byte = [0u8; 1];
            let _ = getrandom::fill(&mut byte);
            byte[0]
        };
        let admitted = txn::admit(
            &admission,
            generation.doorbell.counter(),
            generation.doorbell.ring(),
            generation.doorbell.cell(),
            draw,
            &message,
            caps,
            deadline - txn::TXN_MAX,
        );
        let mut txn = match admitted {
            Ok(txn) => txn,
            Err(why) => {
                tracing::debug!(
                    target: "doorbell",
                    pane_id = %pane,
                    agent_id = %agent,
                    message_id = %message.as_str(),
                    verdict = typing.as_ref().map_or_else(|c| c.to_string(), |t| t.verdict.clone()),
                    mode = ?admission.mode,
                    ledger_idle,
                    watermark = marks.watermark,
                    job_mark = marks.job_mark,
                    clean = admission.frame.clean,
                    layout_epoch = admission.frame.epoch,
                    settling,
                    nudge_in_flight,
                    redraw_waiting,
                    redraw_wait_ms = generation
                        .bus
                        .input()
                        .query_wait_estimate()
                        .map(|at| at.saturating_duration_since(Instant::now()).as_millis()),
                    still_admitted = still,
                    ?why,
                    "doorbell attempt: not admitted"
                );
                drop(guard);
                return RingReport::before_admission(RingOutcome::Txn(
                    txn::Outcome::NothingWritten(why),
                ));
            }
        };
        let typing = typing.expect("an admitted attempt has its typing");
        generation.doorbell.admitted();
        #[cfg(test)]
        if let Some(bound) = *self.late_echo_for_test.lock().unwrap() {
            txn.late_echo_for_test(Instant::now(), bound);
        }
        // PRD #211: Antigravity's composer was measured drawing the deck's
        // line, every byte of which it took, with a seven-column gap. Such an
        // echo is withdrawn and rung again once, never on the ring right
        // after one that did (`Txn::allow_gap_withdrawal`). The other agents'
        // echoes were never measured misrendered, so theirs stay suspended.
        if matches!(generation.agent, Some(AgentType::Antigravity))
            && generation.doorbell.gap_withdrawal_allowed()
        {
            txn.allow_gap_withdrawal();
        }
        // PRD #211: a withdrawal presses the agent's served keys at their
        // served pace (`Txn::serve_keys`).
        if let Some(keys) = generation
            .agent
            .as_ref()
            .and_then(|agent| crate::agent_registry::spec(agent).prompt_keys.as_ref())
        {
            txn.serve_keys(keys);
        }
        if generation.doorbell.counter().exhausted() {
            // That was the generation's last attempt number (Q18): from now
            // its typed doorbell is refused, which WAKE reports.
            self.request_reprojection(&pane, &agent);
        }
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            message_id = %message.as_str(),
            attempt = txn.attempt(),
            token = %txn.token().letters(),
            activation = %typing.verdict,
            release = typing.release.as_deref().unwrap_or("none"),
            release_source = if typing.release.is_some() { "header" } else { "none" },
            profile = typing.profile.id,
            w0 = marks.watermark,
            j0 = marks.job_mark,
            layout_epoch = admission.frame.epoch,
            staged = typing.caps.staged_head.is_some(),
            hook_route = typing.caps.hook_route,
            "doorbell attempt"
        );
        // E2E interleave seams (`inbox/doorbell/031`), on a generation's
        // later attempts: admitted, holding the writer, nothing written.
        #[cfg(feature = "e2e")]
        if txn.attempt() > 1 {
            crate::doorbell::pause_rering_for_test(&pane, "admitted").await;
        }
        self.drive_txn(
            &generation,
            guard,
            txn,
            typing.profile,
            admitted_epoch.epoch(),
            evidence,
            still_admitted,
        )
        .await
    }

    /// Run an admitted transaction, or one that takes back what an earlier
    /// attempt left, to its release.
    #[allow(clippy::too_many_arguments)]
    async fn drive_txn<F, Fut>(
        self: &Arc<Self>,
        generation: &Generation,
        guard: tokio::sync::OwnedMutexGuard<PaneWriter>,
        mut txn: txn::Txn<'_>,
        profile: &'static crate::doorbell_screen::ScreenProfile,
        admitted_epoch: u64,
        mut evidence: tokio::sync::broadcast::Receiver<crate::agent_pty::RingEvidence>,
        still_admitted: F,
    ) -> RingReport
    where
        F: Fn() -> Fut + Send + Sync,
        Fut: std::future::Future<Output = bool> + Send,
    {
        let pane = generation.pane_id.clone();
        let agent = generation.agent_id.clone();
        self.doorbell_txn_begin(&agent);
        let line = txn.line().to_string();
        #[cfg(feature = "e2e")]
        let mut paused_after_line = false;
        let mut job: Option<JobSlot> = None;
        let mut confirming: Option<Confirming> = None;
        let mut pending: std::collections::VecDeque<txn::Event> = std::collections::VecDeque::new();
        let mut lost = false;
        let mut asked_at = Instant::now();
        let mut mode_was_usable = true;
        let mut mode_step = ModeStep::default();
        let mut next: Option<txn::Event> = None;
        let reports = generation.doorbell.reports.open();
        let outcome = loop {
            let (wake, released) = self.ring_step(
                &mut txn,
                next.take(),
                generation,
                &mut mode_step,
                profile,
                &line,
                &guard,
                &mut job,
                &mut pending,
            );
            if let Some(outcome) = released {
                break outcome;
            }
            if let Some(event) = pending.pop_front() {
                next = Some(event);
                continue;
            }
            let now = Instant::now();
            let until = wake
                .unwrap_or(now + STEP)
                .min(now + STEP)
                .min(txn.deadline().max(now));
            let running = job
                .as_ref()
                .is_some_and(|slot| slot.started_at.is_some() || slot.job.started());
            let answered = match job.as_mut() {
                Some(slot) if running => {
                    tokio::select! {
                        biased;
                        done = slot.job.done() => Some(done.unwrap_or((0, false))),
                        got = evidence.recv() => {
                            note_evidence(got, &agent, &mut pending);
                            None
                        }
                        _ = real_sleep(until.saturating_duration_since(now)) => None,
                    }
                }
                _ => {
                    tokio::select! {
                        biased;
                        got = evidence.recv() => note_evidence(got, &agent, &mut pending),
                        _ = real_sleep(until.saturating_duration_since(now)) => {}
                    }
                    None
                }
            };
            if let Some((accepted, ok)) = answered {
                let queued = job.as_ref().and_then(|slot| slot.queued);
                job = None;
                // E2E interleave seam (`inbox/doorbell/031`): the first line
                // stage written, the writer held, before the transaction
                // hears that its job ended.
                #[cfg(feature = "e2e")]
                if !paused_after_line && !txn.cr_reached() && txn.attempt() > 1 {
                    paused_after_line = true;
                    crate::doorbell::pause_rering_for_test(&pane, "after-line").await;
                }
                job_answered(
                    &generation.job_terminal(),
                    accepted,
                    ok,
                    queued,
                    &mut confirming,
                    &mut pending,
                );
            }
            job_confirmed(&generation.job_terminal(), &mut confirming, &mut pending);
            // What the pane shows now, in the order the transaction needs it.
            if !generation.open() {
                pending.push_back(txn::Event::Retired);
            }
            // PRD #1666 part 3 (Q35-16): the writer refused to start the job
            // (I-8); none of it was written.
            if let Some(slot) = job.as_mut()
                && let Some(why) = slot.job.refused()
            {
                tracing::debug!(
                    target: "doorbell",
                    pane_id = %pane,
                    agent_id = %agent,
                    attempt = txn.attempt(),
                    ?why,
                    "doorbell job not started"
                );
                job = None;
                pending.push_back(txn::Event::JobNotStarted);
            }
            if let Some(slot) = job.as_mut() {
                if slot.started_at.is_none() && slot.job.started() {
                    slot.started_at = Some(Instant::now());
                    pending.push_back(txn::Event::JobStarted);
                }
                if let Some(at) = slot.started_at
                    && !slot.stalled
                    && at.elapsed() >= PHASE_WRITE_CAP
                {
                    if let Some((accepted, ok)) = slot.job.try_done() {
                        let queued = slot.queued;
                        job = None;
                        job_answered(
                            &generation.job_terminal(),
                            accepted,
                            ok,
                            queued,
                            &mut confirming,
                            &mut pending,
                        );
                    } else {
                        slot.stalled = true;
                        pending.push_back(txn::Event::JobStalled);
                    }
                }
            }
            let usable = generation
                .mode
                .try_lock()
                .ok()
                .map(|store| generation.mode_holds(&store));
            if let Some(usable) = usable {
                if !usable && mode_was_usable {
                    pending.push_back(txn::Event::ModeChanged);
                }
                mode_was_usable = usable;
            }
            if !lost && asked_at.elapsed() >= STILL_ADMITTED_EVERY {
                asked_at = Instant::now();
                // Bounded by what is left of `D`: an answer still out then is
                // no answer, and the deadline ends the transaction.
                let left = txn.deadline().saturating_duration_since(asked_at);
                if within_real_time(left, still_admitted()).await == Some(false) {
                    lost = true;
                    pending.push_back(txn::Event::AdmissionLost);
                }
            }
            if job.is_none()
                && pending.is_empty()
                && txn.takes_reports()
                && reports.serve(&guard, &pane)
            {
                txn.report_written(Instant::now());
            }
            let frame = generation
                .bus
                .state
                .try_lock()
                .ok()
                .map(|state| frame_of(&state, profile, Some(&line)));
            pending.push_back(frame.map_or(txn::Event::Tick, txn::Event::Frame));
            next = pending.pop_front();
        };
        drop(reports);
        if !matches!(outcome, txn::Outcome::NothingWritten(_)) {
            generation.doorbell.ring_wrote(txn.gap_withdrew());
        }
        generation
            .doorbell
            .note_left_in_box(txn.leftover(), admitted_epoch, Instant::now());
        // PRD #1666 part 3 (Q35-21, R3 §3.5): Submitted, with no human job
        // since admission: the deck's own verified submit makes the box
        // untouched again, under the writer, iff the ring's own op is the
        // last that entered it and nothing foreign came since admission.
        // The ledger by `try_lock`, and held across the epoch's update so no
        // person's op is admitted between the check and the update:
        // contended, a human operation is moving through it, and the box
        // stays touched, which a later ring's check reads rather than one
        // ring letting the next through.
        //
        // A withdrawal reconciles the same way: it ends only once the deck
        // deleted its own line and saw the agent's placeholder again, which
        // the agent draws only over an empty box (`Txn::confirm_withdrawn`).
        if matches!(outcome, txn::Outcome::Submitted | txn::Outcome::Withdrawn)
            && let Some(ledger) = generation.ledger.try_hold()
            && ledger.marks().job_mark == txn.j0()
        {
            let ring = crate::composer_probe::epoch::DeckJobId::ring(txn.attempt());
            let reconciled = generation.bus.input().reconcile_ring(ring, admitted_epoch);
            drop(ledger);
            tracing::debug!(
                target: "doorbell",
                pane_id = %pane,
                agent_id = %agent,
                attempt = txn.attempt(),
                reconciled,
                ?outcome,
                "doorbell resolved: input epoch"
            );
        }
        if let txn::Outcome::Unresolved(cause) = outcome {
            tracing::warn!(
                target: "doorbell",
                pane_id = %pane,
                agent_id = %agent,
                attempt = txn.attempt(),
                ?cause,
                cell = ?generation.doorbell.cell().load(),
                "doorbell unresolved"
            );
            let left = txn.deadline().saturating_duration_since(Instant::now());
            if !left.is_zero() {
                let waited = self.request_reprojection_and_wait(&pane, &agent);
                let _ = within_real_time(REPROJECT_WAIT.min(left), waited).await;
            }
        }
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            attempt = txn.attempt(),
            ?outcome,
            cr_reached = txn.cr_reached(),
            withdrawal = ?txn.withdrawal_cause(),
            gap_withdrawal = txn.gap_withdrew(),
            admission_lost = txn.admission_was_lost(),
            unresolved_at = ?txn.unresolved_at(),
            marks = ?generation.ledger.marks(),
            "doorbell attempt ended"
        );
        let report = RingReport {
            outcome: RingOutcome::Txn(outcome),
            attempt: Some(txn.attempt()),
            cr_reached: txn.cr_reached(),
        };
        // A job the writer is still running (stalled) runs on after the
        // release; one still queued was taken back by the transaction.
        drop(job);
        drop(guard);
        self.doorbell_txn_end(&agent);
        report
    }

    /// One step of a transaction, with no await in it (plan §2.4): `event`
    /// (none for its start) fed to the transaction through a fresh seam, and
    /// what it asked for done, its job enqueued while the seam's guards are
    /// still held; then the guards dropped, and a job the transaction took
    /// back accounted once. Answers when to look again and, once it ended,
    /// how.
    #[allow(clippy::too_many_arguments)]
    fn ring_step(
        &self,
        txn: &mut txn::Txn<'_>,
        event: Option<txn::Event>,
        generation: &Generation,
        mode_step: &mut ModeStep,
        profile: &'static crate::doorbell_screen::ScreenProfile,
        line: &str,
        guard: &tokio::sync::OwnedMutexGuard<PaneWriter>,
        job: &mut Option<JobSlot>,
        pending: &mut std::collections::VecDeque<txn::Event>,
    ) -> (Option<Instant>, Option<txn::Outcome>) {
        let mut seam = DaemonSeam {
            generation,
            step: mode_step,
            nudges: &self.repaint_nudges,
            profile,
            line: line.to_string(),
            held: None,
        };
        let now = Instant::now();
        let actions = match event {
            None => txn.start(&mut seam, now),
            Some(event) => txn.on(event, &mut seam, now),
        };
        let mut wake: Option<Instant> = None;
        let mut released = None;
        #[cfg(test)]
        let pasted = actions
            .iter()
            .any(|action| matches!(action, txn::Action::Enqueue(txn::Job::Paste(_), _)));
        for action in actions {
            match action {
                txn::Action::Enqueue(next, claim) => {
                    let bytes = next.bytes();
                    tracing::debug!(
                        target: "doorbell",
                        pane_id = %generation.pane_id,
                        agent_id = %generation.agent_id,
                        attempt = txn.attempt(),
                        bytes = bytes.len(),
                        checked = if job.is_none() && !txn.cr_reached() { "W0 or J0" } else { "J0" },
                        "doorbell seam"
                    );
                    let ring = crate::composer_probe::epoch::DeckJobId::ring(txn.attempt());
                    let queued_mark = generation
                        .doorbell
                        .remote()
                        .and_then(|remote| remote.input_mark());
                    generation.doorbell.ring_queues(&claim);
                    let queued = if matches!(next, txn::Job::Paste(_)) {
                        guard.queue_ring_paste(bytes, claim, ring)
                    } else {
                        guard.queue_ring_job(bytes, claim, ring)
                    };
                    match queued {
                        Some(queued) => {
                            *job = Some(JobSlot {
                                job: queued,
                                started_at: None,
                                stalled: false,
                                queued: queued_mark,
                            })
                        }
                        None => pending.push_back(txn::Event::JobEnded {
                            accepted: 0,
                            ok: false,
                        }),
                    }
                }
                txn::Action::WakeAt(at) => wake = Some(wake.map_or(at, |w: Instant| w.min(at))),
                txn::Action::Reproject => {
                    self.request_reprojection(&generation.pane_id, &generation.agent_id)
                }
                txn::Action::Release(outcome) => released = Some(outcome),
            }
        }
        seam.release();
        #[cfg(test)]
        if pasted && let Some(seam) = self.rest_seam.lock().unwrap().take() {
            seam();
        }
        if job
            .as_mut()
            .is_some_and(|slot| slot.job.reconcile_take_back())
        {
            *job = None;
        }
        (wake, released)
    }

    /// Ask the publisher to re-project `agent_id`'s generation in `pane_id`
    /// (plan §3.4′). Never blocks and takes no lock of the transaction's;
    /// nothing is done when no publisher runs.
    pub fn request_reprojection(&self, pane_id: &str, agent_id: &str) {
        if let Some(tx) = self.doorbell_publisher.get() {
            let _ = tx.send((pane_id.to_string(), agent_id.to_string(), None));
        }
    }

    /// [`Self::request_reprojection`], answering once it has run.
    fn request_reprojection_and_wait(
        &self,
        pane_id: &str,
        agent_id: &str,
    ) -> impl std::future::Future<Output = ()> + use<> {
        let (done, ran) = oneshot::channel();
        if let Some(tx) = self.doorbell_publisher.get() {
            let _ = tx.send((pane_id.to_string(), agent_id.to_string(), Some(done)));
        }
        async move {
            let _ = ran.await;
        }
    }

    /// Start the re-projection publisher (plan §3.4′): one task that runs
    /// requests one at a time, in order, a generation's pending ones
    /// coalesced. A second call starts nothing.
    pub fn spawn_doorbell_publisher(self: &Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        type Key = (String, String);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Reprojection>();
        self.doorbell_publisher.set(tx).ok()?;
        let registry = Arc::downgrade(self);
        Some(tokio::spawn(async move {
            // Each key once, with when it was first asked for: a request for a
            // key already queued joins it, and one for a key being run is
            // queued again behind it.
            let mut queue: std::collections::VecDeque<(Key, Instant)> =
                std::collections::VecDeque::new();
            let mut waiting: HashMap<Key, Vec<oneshot::Sender<()>>> = HashMap::new();
            let take =
                |request: Reprojection,
                 queue: &mut std::collections::VecDeque<(Key, Instant)>,
                 waiting: &mut HashMap<Key, Vec<oneshot::Sender<()>>>| {
                    let (pane, agent, done) = request;
                    let key = (pane, agent);
                    if let Some(done) = done {
                        waiting.entry(key.clone()).or_default().push(done);
                    }
                    if !queue.iter().any(|(queued, _)| *queued == key) {
                        queue.push_back((key, Instant::now()));
                    }
                };
            while let Some(request) = rx.recv().await {
                take(request, &mut queue, &mut waiting);
                while let Ok(request) = rx.try_recv() {
                    take(request, &mut queue, &mut waiting);
                }
                while let Some(((pane, agent), asked)) = queue.pop_front() {
                    let Some(registry) = registry.upgrade() else {
                        return;
                    };
                    #[cfg(test)]
                    registry.publisher_gate_wait().await;
                    let started = Instant::now();
                    // A run that panics is logged and the publisher goes on:
                    // it serves every generation in the daemon.
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        registry.reproject(&pane, &agent)
                    }));
                    if ran.is_err() {
                        tracing::error!(
                            target: "doorbell",
                            pane_id = %pane,
                            agent_id = %agent,
                            "doorbell reprojection panicked; the publisher goes on"
                        );
                    }
                    tracing::debug!(
                        target: "doorbell",
                        pane_id = %pane,
                        agent_id = %agent,
                        queued_us = started.duration_since(asked).as_micros() as u64,
                        took_us = started.elapsed().as_micros() as u64,
                        "doorbell reprojection"
                    );
                    for done in waiting.remove(&(pane, agent)).unwrap_or_default() {
                        let _ = done.send(());
                    }
                    drop(registry);
                    while let Ok(request) = rx.try_recv() {
                        take(request, &mut queue, &mut waiting);
                    }
                }
            }
        }))
    }

    /// One re-projection (plan §3.4′): nothing for a generation that no
    /// longer holds its pane; otherwise its cell as it is now onto its card,
    /// and whether the deck will type into it at all onto its WAKE (Q16,
    /// Q18). Installs nothing of its own.
    pub(super) fn reproject(&self, pane_id: &str, agent_id: &str) {
        let _serial = self
            .doorbell_publishing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.pane_current_agent_id(pane_id).as_deref() != Some(agent_id) {
            return;
        }
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return;
        };
        let shown = match txn::project(generation.doorbell.cell().load()) {
            Some(txn::Shown::UncertainInput) => {
                Some(crate::inbox_display::WakeHold::UncertainInput)
            }
            Some(txn::Shown::DialogDuringRing) => {
                Some(crate::inbox_display::WakeHold::DialogDuringRing)
            }
            None => None,
        };
        // Its activation verdict, then the clauses that hold it for the rest
        // of its life (Q18); transient ones stay out, so WAKE does not flap.
        let refused = self
            .doorbell_typing(&generation, true)
            .err()
            .or_else(|| {
                generation
                    .mode
                    .lock()
                    .unwrap()
                    .sticky()
                    .map(crate::input_mode::ModeClause::as_str)
            })
            .or_else(|| {
                generation
                    .doorbell
                    .counter()
                    .exhausted()
                    .then_some("attempt_exhausted")
            })
            .or_else(|| {
                let hold = generation.doorbell.ring_keys()?.hold()?;
                (generation.agent == Some(AgentType::Codex)
                    && matches!(
                        hold,
                        crate::composer_probe::ring_keys::RingKeysHold::Bound(_)
                    ))
                .then(|| hold.clause())
            });
        #[cfg(test)]
        self.publisher_write_gate_wait();
        // Written only while the generation is still the pane's live one,
        // asked under the hub's hold: an exit since the reads above leaves
        // nothing behind for the retired generation.
        let (_, refusal_changed) =
            self.inbox()
                .set_wake_projection(pane_id, agent_id, shown, refused, || {
                    self.pane_current_agent_id(pane_id).as_deref() == Some(agent_id)
                });
        if refusal_changed && let Some(clause) = refused {
            // The line troubleshooting points at: why the deck types nothing
            // into this generation.
            tracing::info!(
                target: "doorbell",
                pane_id,
                agent_id,
                agent = ?generation.agent,
                clause,
                "doorbell off: the deck does not type into this agent"
            );
        }
    }

    /// Test seam: while held, a re-projection that has read its inputs
    /// waits here, before its hub write, and says it got there.
    ///
    /// The wait is bounded by [`PUBLISHER_WRITE_GATE_CAP`]: it blocks the
    /// publisher's runtime worker, so a test that fails with the hold still
    /// set would otherwise leave a worker the runtime's shutdown never gets
    /// back, and hang until nextest kills it instead of failing.
    #[cfg(test)]
    fn publisher_write_gate_wait(&self) {
        let (held, reached) = &*self.publisher_write_gate;
        let held_now = held.lock().unwrap();
        if *held_now {
            reached.store(true, Ordering::SeqCst);
        }
        let (_held_now, waited) = self
            .publisher_write_released
            .wait_timeout_while(held_now, PUBLISHER_WRITE_GATE_CAP, |held| *held)
            .unwrap();
        if waited.timed_out() {
            eprintln!(
                "publisher write hold still set after {PUBLISHER_WRITE_GATE_CAP:?}; the run goes on"
            );
        }
    }

    /// Test seam: hold (`true`) re-projections between their reads and their
    /// hub write, or let them go. Answers whether one has reached the hold
    /// since it was set.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn hold_publisher_write(&self, held: bool) {
        let (gate, reached) = &*self.publisher_write_gate;
        let mut gate = gate.lock().unwrap();
        // Cleared under the gate's lock, before the hold is visible: a run
        // that reaches the hold once it is set records `reached` after this,
        // never before it. Cleared after the unlock, a run already queued
        // could reach the hold in between and have its `reached` wiped, and
        // the test would wait for a run that is already parked there.
        if held {
            reached.store(false, Ordering::SeqCst);
        }
        *gate = held;
        drop(gate);
        if !held {
            self.publisher_write_released.notify_all();
        }
    }

    /// Test seam: whether a re-projection waits at the write hold.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn publisher_write_reached(&self) -> bool {
        self.publisher_write_gate.1.load(Ordering::SeqCst)
    }

    /// Test seam: hold the publisher before its next run until released.
    #[cfg(test)]
    async fn publisher_gate_wait(&self) {
        let gate = self.publisher_gate.lock().unwrap().clone();
        if let Some(gate) = gate {
            let _ = gate.acquire().await;
        }
    }

    /// Test seam: run `seam` once, in the next ring, typed press or box
    /// check, with the writer held and right before its admission reads the
    /// ledger and the frame.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn set_admission_seam(&self, seam: impl FnOnce() + Send + 'static) {
        *self.admission_seam.lock().unwrap() = Some(Box::new(seam));
    }

    /// Test seam: read this registry's panes' input mode through `reader`, for
    /// the panes spawned after this.
    #[cfg(all(test, windows))]
    pub fn set_mode_reader_for_test(&self, reader: crate::console_mode::Reader) {
        *self.mode_reader.lock().unwrap() = reader;
    }

    /// Test seam: run `seam` once, right after the next seam that queues a
    /// staged line's paste, with none of its locks held: what opens on the
    /// agent's screen just after the deck read it.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn set_rest_seam(&self, seam: impl FnOnce() + Send + 'static) {
        *self.rest_seam.lock().unwrap() = Some(Box::new(seam));
    }

    #[cfg(test)]
    pub(super) fn admission_seam_run(&self) {
        let seam = self.admission_seam.lock().unwrap().take();
        if let Some(seam) = seam {
            seam();
        }
    }

    /// Test seam: give every typed generation the first-ring settle window
    /// `settle`, or its release's again with `None`.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn set_doorbell_settle_for_test(&self, settle: Option<Duration>) {
        *self.doorbell_settle_for_test.lock().unwrap() = settle;
    }

    /// Test seam: how long a ring waits for an echo of which nothing shows,
    /// instead of [`txn::LATE_ECHO_MAX`].
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn set_late_echo_for_test(&self, bound: Duration) {
        *self.late_echo_for_test.lock().unwrap() = Some(bound);
    }

    /// Test seam: close the publisher's gate (`true`) so its runs wait, or
    /// open it.
    #[cfg(test)]
    #[cfg(unix)]
    pub(crate) fn hold_publisher(&self, held: bool) {
        let mut gate = self.publisher_gate.lock().unwrap();
        match (held, gate.as_ref()) {
            (true, None) => *gate = Some(Arc::new(tokio::sync::Semaphore::new(0))),
            (false, Some(semaphore)) => {
                semaphore.add_permits(usize::MAX >> 4);
                *gate = None;
            }
            _ => {}
        }
    }
}

/// One re-projection request: the pane, the generation, and who waits for
/// it to have run.
pub(crate) type Reprojection = (String, String, Option<oneshot::Sender<()>>);

// ---------------------------------------------------------------------------
// Issue #2620: typing a press the user made into the agent's input box
// ---------------------------------------------------------------------------

/// The longest a typed press holds the pane's writer: the paste, its echo,
/// the Enter and the look for the box emptying after it. Human keys that
/// arrive meanwhile wait behind it and are written after it, in order.
pub(crate) const TYPE_MAX: Duration = Duration::from_secs(5);

/// How long after the paste the deck waits for the input box to show it.
const TYPE_ECHO_WAIT: Duration = Duration::from_millis(1500);

/// How long after its Enter the deck looks for the box to read empty again.
const TYPE_SUBMIT_WAIT: Duration = Duration::from_secs(2);

/// What one typed press did ([`AgentPtyRegistry::type_press`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeOutcome {
    /// Nothing was written; the press waits again, for this reason.
    NotTyped(crate::typed_delivery::WaitReason),
    /// The generation no longer holds the pane, or exited: nothing written.
    Gone,
    /// The text and one Enter were written, and the box read empty again
    /// after the Enter with no dialog: the agent took the turn.
    Submitted,
    /// The text and one Enter were written, and the box did not read empty
    /// again within the wait.
    Unconfirmed,
    /// The text was written and no Enter followed: a dialog opened, the box
    /// never showed it or a Codex's showed something else, bytes other than
    /// the deck's reached it, or the admission lapsed. It may still be in the
    /// agent's input box.
    LeftInInput,
    /// Issue #2620 (review R4): the press's admission (the agent idle as it
    /// was when the driver admitted it, the Fleet view it was pressed in)
    /// no longer held before its first byte: nothing was written, and the
    /// driver says why.
    AdmissionLost,
}

/// How one typed press job ended ([`AgentPtyRegistry::typed_job`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TypedJob {
    /// All of it written.
    Written,
    /// None of it written: refused at the writer, or taken back.
    NotWritten,
    /// None of it written: the press's admission no longer held when the
    /// writer came to it (review R4).
    AdmissionLost,
    /// None of it written: the writer could not read the press's admission
    /// without waiting on a lock (review R8); [`AgentPtyRegistry::typed_job`]
    /// asks again and queues it once more.
    Contended,
    /// None of it written: a person's input was admitted since the press's
    /// admission read (the watermark moved), or is still outstanding, at the
    /// check made with the ledger held right before the paste was queued
    /// (review R11: on a contended retry too).
    HumanInput,
    /// None of it written: the composer no longer shows what the probe's
    /// empty read that admitted the press was bound to ([`BoundComposer`]),
    /// when the paste was queued (issue #2620): the agent put something into
    /// its box with no input, a restored draft.
    BoxChanged,
    /// None of its text written: the PTY took nothing of the paste, or, with
    /// `begun`, only bytes of its start marker. The writer thread owes such a
    /// paste its end before it writes anything else (issue #2955), so the
    /// agent sees at most an empty one and the press can be typed again.
    NoText { begun: bool },
    /// A failed or unfinished write that may have put some of it in.
    Partial,
}

impl TypedJob {
    /// Whether none of the job's text was written.
    fn wrote_nothing(self) -> bool {
        !matches!(self, Self::Written | Self::Partial)
    }
}

/// Issue #2620: how far one typed press's writes may have gone, kept outside
/// the supervised task that makes them, so a task that ends without an
/// answer (a panic) is still answered by what it may have written
/// ([`TypedProgress::unanswered`]): never back to waiting, and so never
/// typed again, once any byte of it may be in the box.
#[derive(Debug, Default)]
pub(crate) struct TypedProgress(std::sync::atomic::AtomicU8);

/// The furthest write of a typed press that may have started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum TypedStage {
    /// No job of the press is queued, or every one queued wrote nothing.
    Nothing = 0,
    /// The paste is queued or written: some of the text may be in the box.
    Paste = 1,
    /// The Enter is queued or written: the text may have been submitted.
    Enter = 2,
}

impl TypedProgress {
    /// Record `stage` as the furthest write that may have started: set before
    /// a job is queued, and set back once that job is known to have written
    /// nothing.
    pub(crate) fn may_have_written(&self, stage: TypedStage) {
        self.0.store(stage as u8, Ordering::SeqCst);
    }

    /// The furthest write that may have started.
    pub(crate) fn stage(&self) -> TypedStage {
        match self.0.load(Ordering::SeqCst) {
            0 => TypedStage::Nothing,
            1 => TypedStage::Paste,
            _ => TypedStage::Enter,
        }
    }

    /// The outcome of a press whose task ended without one: unconfirmed once
    /// its Enter may have been written, left in the input once only its
    /// paste may have been, and not typed (waiting again) only while nothing
    /// may have been written.
    pub(crate) fn unanswered(&self) -> TypeOutcome {
        match self.stage() {
            TypedStage::Enter => TypeOutcome::Unconfirmed,
            TypedStage::Paste => TypeOutcome::LeftInInput,
            TypedStage::Nothing => {
                TypeOutcome::NotTyped(crate::typed_delivery::WaitReason::CannotType)
            }
        }
    }
}

/// Issue #2620: what [`AgentPtyRegistry::typed_writes`] reads besides its
/// writer and admission.
struct TypedWritesFacts<'a> {
    /// The text the composer showed at admission that a probe proved is not
    /// input ([`crate::composer_probe::epoch::InputEpoch::read_empty`]), if
    /// it showed any: the paste's echo has to differ from it.
    shown_at_admission: Option<String>,
    /// What the composer showed at admission, when the screen showed it
    /// empty or a probe's empty read, bound to that view, admitted the press
    /// ([`crate::composer_probe::epoch::InputEpoch::read_empty_showing`]):
    /// the paste's first byte needs the screen to show it still.
    bound: Option<crate::doorbell_screen::ComposerShown>,
    /// Where the writes record how far they may have gone.
    progress: &'a TypedProgress,
    /// The press's delivery id, whose Enter is recorded in the typed
    /// delivery store as it is queued.
    delivery: &'a str,
    /// For a Codex, what the Enter needs its box to show.
    codex: Option<CodexPaste>,
}

/// Ends a typed press's doorbell transaction ([`AgentPtyRegistry::doorbell_txn_end`])
/// when dropped, so one whose writes panicked still releases a nudge the
/// transaction deferred.
struct TypedTxnEnd {
    registry: Arc<AgentPtyRegistry>,
    agent: String,
}

impl Drop for TypedTxnEnd {
    fn drop(&mut self) {
        self.registry.doorbell_txn_end(&self.agent);
    }
}

/// Issue #2620: run a typed press's transaction `run` as its own task, as a
/// ring is supervised (the task owns the writer, so a dropped caller does not
/// release it mid-transaction), and answer for a task that ends without an
/// outcome by `progress` ([`TypedProgress::unanswered`]).
pub(crate) async fn supervise_typed<F>(progress: Arc<TypedProgress>, run: F) -> TypeOutcome
where
    F: std::future::Future<Output = TypeOutcome> + Send + 'static,
{
    match tokio::spawn(run).await {
        Ok(outcome) => outcome,
        Err(error) => {
            let outcome = progress.unanswered();
            tracing::warn!(
                target: "doorbell",
                stage = ?progress.stage(),
                panicked = error.is_panic(),
                ?outcome,
                "typed press task ended without an outcome"
            );
            outcome
        }
    }
}

/// Issue #2620 (audit A2, review R11): the pre-first-byte rule a press's
/// paste is queued under: no person's operation admitted since the
/// admission's reads (`watermark`), and none outstanding; and that the
/// composer still shows what it showed when the press was admitted
/// (`composer`): the empty box, or the text a probe's empty read was bound to,
/// checked when the paste is queued and again on the writer thread right
/// before its first byte. Not applied to the Enter: a person's input
/// admitted after the paste waits behind it, and the paste itself changes
/// what the box shows.
#[derive(Clone, Copy)]
pub(super) struct BeforeFirstByte<'g> {
    pub(super) ledger: &'g crate::ingress_ledger::IngressLedger,
    pub(super) watermark: u64,
    pub(super) composer: Option<BoundComposer<'g>>,
    /// Where the paste is noted as the press's first job (issue #2997).
    pub(super) doorbell: &'g crate::doorbell_generation::GenerationDoorbell,
}

/// Issue #2620: the view a probe's empty read was bound to, and where to
/// read the screen it has to still be on
/// ([`crate::composer_probe::epoch::InputEpoch::read_empty_showing`]).
#[derive(Clone, Copy)]
pub(super) struct BoundComposer<'g> {
    pub(super) bus: &'g Arc<AgentBus>,
    pub(super) agent: Option<&'g AgentType>,
    pub(super) shown: &'g crate::doorbell_screen::ComposerShown,
}

impl BoundComposer<'_> {
    /// Whether the composer shows the bound view now; `None` when the bus
    /// state is locked at this instant (read by `try_lock`, never waited on).
    fn holds(&self) -> Option<bool> {
        let state = self.bus.state.try_lock().ok()?;
        Some(composer_shown_now(&state, self.agent).as_ref() == Some(self.shown))
    }
}

/// Issue #2997: what a press pasted into a Codex, and where to read the box it
/// went into. The Enter needs the box to hold exactly that text
/// ([`crate::doorbell_screen::codex_box_against`]).
#[derive(Clone)]
struct CodexPaste {
    bus: Arc<AgentBus>,
    text: Arc<str>,
}

impl CodexPaste {
    /// What the box shows of the text now; `None` when the bus state is locked
    /// at this instant (read by `try_lock`, never waited on).
    fn read(&self) -> Option<PastedText> {
        let state = self.bus.state.try_lock().ok()?;
        Some(match state.evidence.clean_frame() {
            Some(grid) => crate::doorbell_screen::codex_box_against(&grid, &self.text),
            None => PastedText::Other,
        })
    }

    /// The press's admission for its Enter: `admitted`, and the box. One that
    /// moved only on output stands while the box holds exactly the text. One
    /// that didn't move also stands over a box that can't be read against it.
    fn enter_admission(self, admitted: &TypedAdmissionCheck) -> TypedAdmissionCheck {
        let admitted = Arc::clone(admitted);
        Arc::new(move || {
            let moved = match admitted() {
                TypedAdmission::Holds => false,
                TypedAdmission::MovedByOutput => true,
                other => return other,
            };
            match self.read() {
                Some(PastedText::Exact) => TypedAdmission::Holds,
                Some(PastedText::Unreadable) if !moved => TypedAdmission::Holds,
                Some(_) => TypedAdmission::Lapsed,
                None => TypedAdmission::Contended,
            }
        })
    }
}

/// `text` as a press types it: line breaks as LF
/// ([`crate::pane_input::normalize_line_breaks`]), trailing blanks trimmed as
/// the pane input's encoder trims them.
fn press_text(text: &str) -> String {
    let text = crate::pane_input::normalize_line_breaks(text);
    crate::submitted_prompt::normalize_for_match(&text).to_string()
}

/// `text` ([`press_text`]) as the one bracketed paste a press types: always
/// wrapped, so a single line that starts with a command character goes in as
/// pasted text and not as keys. `None` when the text holds a paste marker or
/// an escape byte.
pub fn press_paste(text: &str) -> Option<Vec<u8>> {
    let trimmed = press_text(text);
    if trimmed.is_empty() || trimmed.contains('\x1b') {
        return None;
    }
    let mut out = Vec::with_capacity(trimmed.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(trimmed.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    Some(out)
}

/// Whether `frame`'s composer shows text that is not the agent's measured
/// empty placeholder, or holds something it does not show.
fn shows_text(frame: &txn::Frame) -> bool {
    frame
        .composer
        .as_ref()
        .is_some_and(|c| !c.placeholder && (c.hidden || !c.text.is_empty()))
}

/// [`frame_of`], whether its clean grid is `profile`'s ready screen at a
/// width the profile reads, with no dialog: the structural reading the empty
/// composer's readiness takes, here for a composer that shows text; and what
/// that grid's composer shows for an agent of type `agent`, which a probe's
/// empty read is bound to ([`crate::doorbell_screen::ComposerShown`]).
fn frame_ready_shown(
    state: &AgentBusState,
    profile: &crate::doorbell_screen::ScreenProfile,
    agent: Option<&crate::event::AgentType>,
) -> (
    txn::Frame,
    bool,
    Option<crate::doorbell_screen::ComposerShown>,
) {
    let epoch = state.evidence.layout_epoch();
    match state.evidence.clean_frame() {
        Some(grid) => {
            let ready = grid.cols >= profile.min_cols
                && (profile.dialog)(&grid).is_none()
                && (profile.ready)(&grid);
            (
                crate::doorbell_screen::frame(profile, &grid, epoch, true, None),
                ready,
                crate::doorbell_screen::ComposerShown::of(agent, &grid),
            )
        }
        None => (
            txn::Frame {
                epoch,
                clean: false,
                ..txn::Frame::default()
            },
            false,
            None,
        ),
    }
}

/// What the composer of `agent`'s clean frame shows now
/// ([`crate::doorbell_screen::ComposerShown`]), `None` with no clean frame.
fn composer_shown_now(
    state: &AgentBusState,
    agent: Option<&crate::event::AgentType>,
) -> Option<crate::doorbell_screen::ComposerShown> {
    let grid = state.evidence.clean_frame()?;
    crate::doorbell_screen::ComposerShown::of(agent, &grid)
}

/// What the screen of a generation shows of its input box, through the
/// profile the doorbell reads it with ([`AgentPtyRegistry::typed_screen`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypedScreen {
    /// A Clean frame of the empty ready input box with no dialog.
    pub ready_empty: bool,
    /// The input box shows text (a draft), or holds something it does not
    /// show.
    pub shows_text: bool,
    /// A dialog is on screen.
    pub dialog: bool,
    /// Issue #2620: the agent's ready screen with its composer, whatever the
    /// composer shows, and no dialog: what a box a probe read empty
    /// ([`crate::composer_probe::epoch::InputEpoch::read_empty`]) also needs
    /// before a press is typed into it while the screen shows text there.
    pub ready: bool,
    /// Issue #2620: a probe read the box empty with nothing entered since,
    /// and its composer shows exactly what it showed on the frame that probe
    /// was admitted on
    /// ([`crate::composer_probe::epoch::InputEpoch::read_empty_showing`]).
    pub probe_read_empty: bool,
}

impl AgentPtyRegistry {
    /// Issues #2995, #2997: the doorbell of `agent_id`'s generation in
    /// `pane_id` when it is a wrapped Codex, whose status can be read off its
    /// output, so that the echo of what the deck typed moves its admission.
    pub(crate) fn wrapped_codex_doorbell(
        &self,
        pane_id: &str,
        agent_id: &str,
    ) -> Option<Arc<crate::doorbell_generation::GenerationDoorbell>> {
        self.doorbell_generation(pane_id, agent_id)
            .filter(|generation| {
                generation.agent == Some(AgentType::Codex) && generation.doorbell.wrapped()
            })
            .map(|generation| generation.doorbell)
    }

    /// Issue #2620: what `agent_id`'s screen in `pane_id` shows of its input
    /// box now, read as the doorbell reads it; `None` when the deck cannot
    /// read it (no profile for the agent, or the generation is gone). Whether
    /// the box was touched since it was last proved empty is the input
    /// hold's ([`AgentPtyRegistry::pane_input_hold`]), not this.
    pub fn typed_screen(
        &self,
        pane_id: &str,
        agent_id: &str,
        hook_route: bool,
    ) -> Option<TypedScreen> {
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        let typing = self.doorbell_typing(&generation, hook_route).ok()?;
        let (frame, ready, shown) = frame_ready_shown(
            &generation.bus.state.lock().unwrap(),
            typing.profile,
            generation.agent.as_ref(),
        );
        if !frame.clean {
            return None;
        }
        Some(TypedScreen {
            ready_empty: frame.empty_and_ready(),
            shows_text: shows_text(&frame),
            dialog: frame.dialog.is_some(),
            ready: ready && frame.composer.is_some() && frame.dialog.is_none(),
            probe_read_empty: generation.bus.input().read_empty_showing(shown.as_ref()),
        })
    }

    /// PRD #3014: whether `agent_id`'s input in `pane_id` is held now: a check
    /// of the box still holds the pane's fence, or input the deck took hasn't
    /// finished on its way to the agent. [`Self::type_press`] types nothing
    /// then, whatever the screen shows. A check's empty read applies before
    /// the check ends (see `tick_probe`), so the box can read empty meanwhile.
    pub(crate) fn typed_input_held(&self, pane_id: &str, agent_id: &str) -> bool {
        // Cloned out, so neither lock is taken under the registry's.
        let held = {
            let inner = self.inner.lock();
            inner
                .agents
                .get(agent_id)
                .filter(|agent| agent.pane_id_env.as_deref() == Some(pane_id))
                .map(|agent| (Arc::clone(&agent.gate), Arc::clone(&agent.ingress)))
        };
        held.is_some_and(|(gate, ledger)| gate.gate.status().fenced || ledger.any_outstanding())
    }

    /// PRD #3014: log what holds `agent_id`'s input, once a press has waited
    /// on it for as long as a press waits: the fence, the input still on its
    /// way, and the check's own stage. Numbers and states only, no text.
    pub(crate) fn log_typed_input_held(&self, pane_id: &str, agent_id: &str, delivery_id: &str) {
        let held = {
            let inner = self.inner.lock();
            inner
                .agents
                .get(agent_id)
                .filter(|agent| agent.pane_id_env.as_deref() == Some(pane_id))
                .map(|agent| {
                    (
                        Arc::clone(&agent.gate),
                        Arc::clone(&agent.ingress),
                        Arc::clone(&agent.bus),
                    )
                })
        };
        let Some((gate, ledger, bus)) = held else {
            return;
        };
        let status = gate.gate.status();
        tracing::warn!(
            target: "doorbell",
            pane_id = %pane_id,
            agent_id = %agent_id,
            delivery_id = %delivery_id,
            fenced = status.fenced,
            held_ops = status.held_ops,
            outstanding = ledger.marks().outstanding,
            segments = ?bus.input().segments_view(Instant::now()),
            "typed press: the agent's input stayed held; sending the press to its inbox"
        );
    }

    /// Issue #2385: whether `agent_id`'s latest clean frame shows a turn
    /// still running ([`crate::doorbell_screen::turn_running`]). `false` with
    /// no clean frame or no profile to read it with, where a ring is refused
    /// for want of a ready composer anyway.
    pub fn doorbell_turn_running_on_screen(&self, pane_id: &str, agent_id: &str) -> bool {
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return false;
        };
        let Ok(typing) = self.doorbell_typing(&generation, false) else {
            return false;
        };
        let state = generation.bus.state.lock().unwrap();
        state
            .evidence
            .clean_frame()
            .is_some_and(|grid| crate::doorbell_screen::turn_running(typing.profile, &grid))
    }

    /// Issue #2985: what Claude Code's input box in `pane_id` holds while its
    /// latest clean frame shows no turn running and no dialog, and the rows
    /// above it. `None`
    /// otherwise, for an empty box, and for any other agent. Not subject to
    /// whether the doorbell types into the agent: nothing is typed on it.
    pub fn claude_stopped_box(
        &self,
        pane_id: &str,
        agent_id: &str,
    ) -> Option<crate::doorbell_screen::StoppedBox> {
        let generation = self.doorbell_generation(pane_id, agent_id)?;
        if generation.agent != Some(crate::event::AgentType::ClaudeCode) {
            return None;
        }
        crate::doorbell_screen::claude_stopped_box(&generation.bus.clean_frame()?)
    }

    /// Issue #2620: type `text` into `agent_id`'s input box in `pane_id` as
    /// one bracketed paste and press Enter once, the way a person would, so
    /// the agent receives an ordinary user turn.
    ///
    /// It is the doorbell's ring on the real writer with a different
    /// payload: the same wait for the pane's input to be at a line start, the
    /// same hold of the writer for the whole transaction, the same admission
    /// reads (activation, input mode, the ingress ledger, a Clean frame of the
    /// empty ready composer that nothing touched since it was last proved
    /// empty), the same ring jobs on the writer thread (counted as the deck's
    /// own in the input epoch, with an attempt number from the generation's
    /// doorbell counter), and the same reconcile that makes the box untouched
    /// again once the agent took the turn. What differs is what proves the
    /// text arrived: the box no longer shows the empty placeholder (an agent
    /// may draw a long paste as a summary), and what proves the Enter took
    /// it: the box reads empty again with no dialog.
    ///
    /// `admitted` is the press's admission, asked before each of its two
    /// jobs (the paste, then the Enter): from this task, and again on the
    /// writer thread itself right before the job's first byte
    /// ([`PaneWriter::queue_typed_job`]). A job it says no to is not
    /// started: no paste ([`TypeOutcome::AdmissionLost`]), or no Enter after
    /// a paste ([`TypeOutcome::LeftInInput`]). A read it could not make
    /// without waiting on a lock is asked again from this task and the job
    /// queued again (review R8); the writer thread never waits for it.
    pub async fn type_press(
        self: &Arc<Self>,
        pane_id: &str,
        agent_id: &str,
        delivery_id: &str,
        text: &str,
        hook_route: bool,
        admitted: TypedAdmissionCheck,
    ) -> TypeOutcome {
        use crate::typed_delivery::WaitReason;
        match self.writer_target_for_pane(pane_id) {
            Some(target)
                if target.agent_id == agent_id && !target.exited.load(Ordering::SeqCst) => {}
            _ => return TypeOutcome::Gone,
        }
        let Some(generation) = self.doorbell_generation(pane_id, agent_id) else {
            return TypeOutcome::Gone;
        };
        if generation.doorbell.suspended() {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        }
        let Some(payload) = press_paste(text) else {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        };
        if generation.mode_read().await.is_err() {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        }
        let stall = self.pty_write_stall_bound();
        if within_real_time(stall, generation.physical.until_line())
            .await
            .is_none()
        {
            return TypeOutcome::NotTyped(WaitReason::PasteOpen);
        }
        let Some(guard) =
            within_real_time(stall, Arc::clone(&generation.writer).lock_owned()).await
        else {
            return TypeOutcome::NotTyped(WaitReason::AgentBusy);
        };
        if !guard.physical_boundary().line_may_start() {
            return TypeOutcome::NotTyped(WaitReason::PasteOpen);
        }
        let registry = Arc::clone(self);
        let text = text.to_string();
        let delivery = delivery_id.to_string();
        let progress = Arc::new(TypedProgress::default());
        let run = {
            let progress = Arc::clone(&progress);
            async move {
                registry
                    .run_typed(
                        generation, guard, payload, text, delivery, hook_route, admitted, progress,
                    )
                    .await
            }
        };
        supervise_typed(progress, run).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_typed(
        self: Arc<Self>,
        generation: Generation,
        guard: tokio::sync::OwnedMutexGuard<PaneWriter>,
        payload: Vec<u8>,
        text: String,
        delivery: String,
        hook_route: bool,
        admitted: TypedAdmissionCheck,
        progress: Arc<TypedProgress>,
    ) -> TypeOutcome {
        use crate::typed_delivery::WaitReason;
        let pane = generation.pane_id.clone();
        let agent = generation.agent_id.clone();
        let deadline = Instant::now() + TYPE_MAX;
        let left = || deadline.saturating_duration_since(Instant::now());
        if generation.doorbell.suspended() {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        }
        let drained = within_real_time(Duration::from_millis(100).min(left()), guard.until_idle())
            .await
            .is_some();
        #[cfg(test)]
        self.admission_seam_run();
        let reads = loop {
            if let Some(reads) = self.admission_reads(&generation, hook_route) {
                break reads;
            }
            if left().is_zero() {
                return TypeOutcome::NotTyped(WaitReason::AgentBusy);
            }
            real_sleep(txn::SEAM_RETRY.min(left())).await;
        };
        let AdmissionReads {
            typing,
            marks,
            frame,
            ready,
            shown,
            mode,
            anchor,
            after_dialog,
            epoch: admitted_epoch,
            redraw_waiting,
            nudge_in_flight,
            ..
        } = reads;
        let typing = match typing {
            Ok(typing) => typing,
            Err(_) => return TypeOutcome::NotTyped(WaitReason::CannotType),
        };
        if mode.is_err() {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        }
        if !(drained && marks.outstanding == 0) {
            return TypeOutcome::NotTyped(WaitReason::InputNotEmpty);
        }
        // Issue #2940: while the agent may still be blocked on a query its
        // profile says it waits on after a size change, a press is held as a
        // ring is (`txn::Admission::redraw_waiting`).
        if !frame.clean || frame.dialog.is_some() || redraw_waiting {
            return TypeOutcome::NotTyped(WaitReason::AgentNotReady);
        }
        // PR #2918: as the ring refuses (`doorbell_txn::admit`): a redraw
        // nudge holds the pane one column narrower, and the width coming back
        // would make the screen unread around the check before Enter. The
        // press waits as for a busy agent: nothing the person must answer.
        if nudge_in_flight {
            return TypeOutcome::NotTyped(WaitReason::AgentBusy);
        }
        // What the composer showed when the press was admitted, when that was
        // text a probe proved is not input (Claude Code's dim next-prompt
        // suggestion): the paste's echo is the box showing something else.
        // The probe's read proves that only while the composer shows exactly
        // what it showed on the frame the probe was admitted on: an agent can
        // restore a draft into its own box with no input, which moves no
        // epoch but changes what the box shows. The same view is asked again
        // right before the paste's first byte (`BeforeFirstByte::composer`).
        //
        // PR #2639 review (Greptile): a box the screen showed empty at
        // admission is bound to that view too. An agent can restore a draft
        // into an empty box after this read and before the paste, with no
        // input the deck would see; without the binding the paste would join
        // the draft, and the Enter check, which asks only for a box that
        // shows text, would submit both.
        let mut shown_at_admission = None;
        let bound;
        if frame.empty_and_ready() {
            bound = shown;
        } else {
            let text = shows_text(&frame);
            if text && ready && admitted_epoch.read_empty_showing(shown.as_ref()) {
                shown_at_admission = frame.composer.as_ref().map(|c| c.text.clone());
                bound = shown;
            } else {
                return TypeOutcome::NotTyped(if frame.touched || text {
                    WaitReason::InputNotEmpty
                } else {
                    WaitReason::AgentNotReady
                });
            }
        }
        let now_ns = crate::input_mode::monotonic_ns().unwrap_or(0);
        if generation.doorbell.settles_from_screen() {
            generation.doorbell.note_ready_frame(now_ns);
        }
        if generation.doorbell.settling(anchor, typing.settle, now_ns) || after_dialog {
            return TypeOutcome::NotTyped(WaitReason::AgentNotReady);
        }
        // The paste is only a paste to an agent that turned bracketed paste
        // on: otherwise each line break would be an Enter.
        let paste_on = generation
            .bus
            .state
            .try_lock()
            .ok()
            .map(|state| state.output_hook.paste_mode().on());
        if paste_on != Some(true) {
            return TypeOutcome::NotTyped(if paste_on.is_none() {
                WaitReason::AgentBusy
            } else {
                WaitReason::CannotType
            });
        }
        // Review R4: the press's admission, read again under the writer
        // before anything is written (the writer thread asks once more right
        // before the first byte). Review R8: a contended read is asked again
        // here, asynchronously, not on the writer thread.
        if !admission_now(&admitted).await {
            return TypeOutcome::AdmissionLost;
        }
        // A check of the input box holds the pane's input: a line queued now
        // would be refused at the writer, and its queueing would mark the
        // box touched for nothing.
        // The box isn't known to hold anything, so the reason isn't its text
        // (`typed_input_held`, which the driver asks before it types, catches
        // a check that was already running).
        if guard.fenced() {
            return TypeOutcome::NotTyped(WaitReason::CannotCheckInput);
        }
        // E2E interleave seam (`fleet-view/typed/021`): admitted on the
        // screen's view of the box, the writer held, nothing written, so a
        // test can change what the box shows before the paste.
        #[cfg(feature = "e2e")]
        crate::doorbell::pause_rering_for_test(&pane, "typed-admitted").await;
        self.doorbell_txn_begin(&agent);
        // Ends the transaction however `typed_writes` ends, a panic included,
        // before the writer is released.
        let txn_end = TypedTxnEnd {
            registry: Arc::clone(&self),
            agent: agent.clone(),
        };
        // PR #2918 re-check: a nudge from here on waits for the transaction
        // (`nudge_repaint`), but one that started after the admission read
        // (a tick's earlier decision, an integration's request) is in flight
        // now. Nothing is written yet: the press waits for it to end.
        if self.repaint_nudge_in_flight(&agent) {
            tracing::info!(
                target: "doorbell",
                pane_id = %pane,
                agent_id = %agent,
                "typed press: a redraw nudge started before the writer was held"
            );
            drop(txn_end);
            drop(guard);
            return TypeOutcome::NotTyped(WaitReason::AgentBusy);
        }
        // The attempt number is taken, and the press logged as admitted, only
        // once nothing more can turn it away before the paste.
        let Some(attempt) = generation.doorbell.counter().allocate() else {
            drop(txn_end);
            drop(guard);
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        };
        let ring = crate::composer_probe::epoch::DeckJobId::ring(attempt);
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            attempt,
            bytes = payload.len(),
            profile = typing.profile.id,
            "typed press: admitted"
        );
        let outcome = self
            .typed_writes(
                &generation,
                &guard,
                typing.profile,
                payload,
                ring,
                (marks.watermark, marks.job_mark),
                &admitted,
                deadline,
                TypedWritesFacts {
                    shown_at_admission,
                    bound,
                    progress: &progress,
                    delivery: &delivery,
                    codex: (generation.agent == Some(AgentType::Codex)).then(|| CodexPaste {
                        bus: Arc::clone(&generation.bus),
                        text: press_text(&text).into(),
                    }),
                },
            )
            .await;
        // The deck's own verified submit leaves the box untouched again, as
        // a ring's does. So does a job of this press that wrote nothing
        // (refused at the writer, its admission lost, or taken back): its
        // queueing moved the input epoch, and the box is still what it was
        // when admission proved it empty. Either way only while this press's
        // op is the last one and nothing foreign came since admission
        // (`reconcile_ring`), with the ledger held so no person's op is
        // admitted between the check and the update. Without it, a press
        // that wrote nothing would leave the box to the composer probe,
        // whose check fences the pane, which refuses the next attempt.
        let wrote_nothing = matches!(
            outcome,
            TypeOutcome::NotTyped(_) | TypeOutcome::AdmissionLost
        );
        if (outcome == TypeOutcome::Submitted || wrote_nothing)
            && let Some(ledger) = generation.ledger.try_hold()
            && ledger.marks().job_mark == marks.job_mark
        {
            let reconciled = generation
                .bus
                .input()
                .reconcile_ring(ring, admitted_epoch.epoch());
            drop(ledger);
            tracing::debug!(
                target: "doorbell",
                pane_id = %pane,
                agent_id = %agent,
                attempt,
                reconciled,
                "typed press resolved: input epoch"
            );
        }
        tracing::info!(
            target: "doorbell",
            pane_id = %pane,
            agent_id = %agent,
            attempt,
            ?outcome,
            chars = text.chars().count(),
            "typed press ended"
        );
        drop(txn_end);
        drop(guard);
        outcome
    }

    /// Write one typed press job and wait for the writer's answer, until
    /// `deadline`. A job the writer refused because the press's admission
    /// read contended there (review R8: the writer thread does not wait on
    /// a lock) wrote nothing: it is queued again once the admission reads as
    /// holding from here, and is [`TypedJob::AdmissionLost`] otherwise. With
    /// `first_byte` (the paste), each queueing, a retry's included, is made
    /// only while that rule holds (review R11).
    pub(super) async fn typed_job(
        &self,
        guard: &tokio::sync::OwnedMutexGuard<PaneWriter>,
        bytes: Vec<u8>,
        ring: crate::composer_probe::epoch::DeckJobId,
        admitted: &TypedAdmissionCheck,
        first_byte: Option<BeforeFirstByte<'_>>,
        deadline: Instant,
    ) -> TypedJob {
        loop {
            match self
                .typed_job_once(guard, bytes.clone(), ring, admitted, first_byte, deadline)
                .await
            {
                TypedJob::Contended => {
                    if Instant::now() >= deadline || !admission_now(admitted).await {
                        return TypedJob::AdmissionLost;
                    }
                    tracing::debug!(
                        target: "doorbell",
                        "typed press job: admission read contended at the writer, queued again"
                    );
                }
                done => return done,
            }
        }
    }

    /// One try of [`Self::typed_job`].
    async fn typed_job_once(
        &self,
        guard: &tokio::sync::OwnedMutexGuard<PaneWriter>,
        bytes: Vec<u8>,
        ring: crate::composer_probe::epoch::DeckJobId,
        admitted: &TypedAdmissionCheck,
        first_byte: Option<BeforeFirstByte<'_>>,
        deadline: Instant,
    ) -> TypedJob {
        // Review R11, the doorbell's final seam: the ledger is held from the
        // check until the job is queued, so no person's operation is admitted
        // between them. A ledger busy right now is asked again, as a
        // contended admission read is.
        let hold = match first_byte {
            Some(rule) => {
                let Some(hold) = rule.ledger.try_hold() else {
                    return TypedJob::Contended;
                };
                let marks = hold.marks();
                if marks.watermark != rule.watermark || marks.outstanding != 0 {
                    return TypedJob::HumanInput;
                }
                match rule.composer.map(|composer| composer.holds()) {
                    None | Some(Some(true)) => {}
                    Some(None) => return TypedJob::Contended,
                    Some(Some(false)) => {
                        tracing::debug!(
                            target: "doorbell",
                            "typed press paste not queued: the box no longer shows what it showed when the press was admitted"
                        );
                        return TypedJob::BoxChanged;
                    }
                }
                Some(hold)
            }
            None => None,
        };
        // Issue #2620: the writer thread asks the bound view again right
        // before the paste's first byte, with the press's admission; a box
        // that changed since reads as the admission lost, and nothing is
        // written.
        let admitted: TypedAdmissionCheck = match first_byte.and_then(|rule| rule.composer) {
            Some(composer) => {
                let inner = Arc::clone(admitted);
                let bus = Arc::clone(composer.bus);
                let agent = composer.agent.cloned();
                let shown = composer.shown.clone();
                Arc::new(move || match inner() {
                    TypedAdmission::Holds => {
                        let bound = BoundComposer {
                            bus: &bus,
                            agent: agent.as_ref(),
                            shown: &shown,
                        };
                        match bound.holds() {
                            Some(true) => TypedAdmission::Holds,
                            Some(false) => TypedAdmission::Lapsed,
                            None => TypedAdmission::Contended,
                        }
                    }
                    other => other,
                })
            }
            None => Arc::clone(admitted),
        };
        let claim = Arc::new(txn::JobClaim::default());
        // The first job of a press is its paste; the other is its Enter.
        let is_paste = first_byte.is_some();
        // What a write that failed after `accepted` bytes left behind.
        let cut = |accepted: usize| {
            if is_paste && accepted <= txn::PASTE_START.len() {
                TypedJob::NoText {
                    begun: accepted > 0,
                }
            } else {
                TypedJob::Partial
            }
        };
        let queued = if is_paste {
            if let Some(rule) = first_byte {
                rule.doorbell.press_pastes(Some(&claim));
            }
            guard.queue_typed_paste(bytes, Arc::clone(&claim), ring, admitted)
        } else {
            guard.queue_typed_job(bytes, Arc::clone(&claim), ring, admitted)
        };
        drop(hold);
        let Some(mut job) = queued else {
            tracing::debug!(target: "doorbell", "typed press job not queued");
            return TypedJob::NotWritten;
        };
        let refusal = |job: &mut DeckJob| {
            let why = job.refused()?;
            tracing::debug!(target: "doorbell", ?why, "typed press job not started");
            Some(match why {
                DeckLineRefusal::AdmissionLost => TypedJob::AdmissionLost,
                DeckLineRefusal::AdmissionContended => TypedJob::Contended,
                _ => TypedJob::NotWritten,
            })
        };
        loop {
            if let Some(refused) = refusal(&mut job) {
                return refused;
            }
            let now = Instant::now();
            if now >= deadline {
                if claim.withdraw() {
                    job.reconcile_take_back();
                    return TypedJob::NotWritten;
                }
                return match job.try_done() {
                    Some((_, true)) => TypedJob::Written,
                    Some((accepted, false)) => cut(accepted),
                    None => TypedJob::Partial,
                };
            }
            tokio::select! {
                biased;
                done = job.done() => {
                    return match done {
                        Some((_, true)) => TypedJob::Written,
                        Some((accepted, false)) => cut(accepted),
                        // No answer: the writer refused the job at its start
                        // check (a closed fence, input off a line start, the
                        // admission lost) or it was taken back, and none of
                        // it was written.
                        None if matches!(
                            claim.state(),
                            txn::ClaimState::Refused | txn::ClaimState::Withdrawn
                        ) => {
                            let lost = refusal(&mut job);
                            job.reconcile_take_back();
                            lost.unwrap_or(TypedJob::NotWritten)
                        }
                        None => TypedJob::Partial,
                    };
                }
                _ = real_sleep(STEP.min(deadline.saturating_duration_since(now))) => {}
            }
        }
    }

    /// The writes of one typed press, under the writer the caller holds:
    /// the paste, its echo, one Enter after the submit delay and a re-check,
    /// then the look for the box emptying.
    #[allow(clippy::too_many_arguments)]
    async fn typed_writes(
        &self,
        generation: &Generation,
        guard: &tokio::sync::OwnedMutexGuard<PaneWriter>,
        profile: &'static crate::doorbell_screen::ScreenProfile,
        payload: Vec<u8>,
        ring: crate::composer_probe::epoch::DeckJobId,
        (watermark, job_mark): (u64, u64),
        admitted: &TypedAdmissionCheck,
        deadline: Instant,
        TypedWritesFacts {
            shown_at_admission,
            bound,
            progress,
            delivery,
            codex,
        }: TypedWritesFacts<'_>,
    ) -> TypeOutcome {
        use crate::typed_delivery::WaitReason;
        let frame_now = || {
            generation
                .bus
                .state
                .try_lock()
                .ok()
                .map(|state| frame_of(&state, profile, None))
        };
        // The admission read the input mode, and time has passed since: the
        // agent may have gone back to line editing, or ended and left the
        // pane to a shell. Read again for the paste, and for the Enter below.
        if !mode_for_step(generation, deadline).await {
            return TypeOutcome::NotTyped(WaitReason::CannotType);
        }
        // Audit A2, the doorbell's rule (`doorbell_txn`'s final seam): before
        // the first byte, no person's operation may have been admitted since
        // the admission's reads (the watermark); after it, none may have
        // been written (the job mark). An operation admitted after the paste
        // waits behind this hold of the writer and is written after the
        // Enter, as its own input, rather than ending the press with the text
        // left in the box for the person's keys to join.
        if generation.ledger.marks().watermark != watermark {
            return TypeOutcome::NotTyped(WaitReason::InputNotEmpty);
        }
        let written_since = || generation.ledger.marks().job_mark != job_mark;
        let first_byte = BeforeFirstByte {
            ledger: &generation.ledger,
            watermark,
            composer: bound.as_ref().map(|shown| BoundComposer {
                bus: &generation.bus,
                agent: generation.agent.as_ref(),
                shown,
            }),
            doorbell: &generation.doorbell,
        };
        progress.may_have_written(TypedStage::Paste);
        generation.doorbell.press_pastes(None);
        let paste = self
            .typed_job(guard, payload, ring, admitted, Some(first_byte), deadline)
            .await;
        if paste.wrote_nothing() {
            progress.may_have_written(TypedStage::Nothing);
        }
        match paste {
            TypedJob::Written => {}
            TypedJob::HumanInput | TypedJob::BoxChanged => {
                return TypeOutcome::NotTyped(WaitReason::InputNotEmpty);
            }
            TypedJob::NotWritten | TypedJob::NoText { begun: false } => {
                return TypeOutcome::NotTyped(WaitReason::AgentBusy);
            }
            TypedJob::NoText { begun: true } => {
                return TypeOutcome::NotTyped(WaitReason::PasteOpen);
            }
            TypedJob::AdmissionLost | TypedJob::Contended => return TypeOutcome::AdmissionLost,
            TypedJob::Partial => return TypeOutcome::LeftInInput,
        }
        // The echo: the box no longer shows its empty placeholder, nor the
        // text a probe proved was not input when the press was admitted, and
        // no dialog opened over it. A Codex's box holds exactly the text, or
        // can't be read against it (issue #2997).
        let echo_until = (Instant::now() + TYPE_ECHO_WAIT).min(deadline);
        loop {
            if !generation.open() {
                return TypeOutcome::LeftInInput;
            }
            if let Some(frame) = frame_now()
                && frame.clean
            {
                if frame.dialog.is_some() {
                    return TypeOutcome::LeftInInput;
                }
                let codex_reads = codex.as_ref().map(|paste| paste.read());
                if codex_reads == Some(Some(PastedText::Exact)) {
                    break;
                }
                if matches!(codex_reads, None | Some(Some(PastedText::Unreadable)))
                    && shows_text(&frame)
                    && shown_at_admission.as_deref().is_none_or(|shown| {
                        frame
                            .composer
                            .as_ref()
                            .is_some_and(|c| c.hidden || c.text != shown)
                    })
                {
                    break;
                }
            }
            if Instant::now() >= echo_until {
                return TypeOutcome::LeftInInput;
            }
            real_sleep(STEP).await;
        }
        real_sleep(txn::SUBMIT_DELAY.min(deadline.saturating_duration_since(Instant::now()))).await;
        // The re-check before the Enter: still admitted (review R4; review
        // R8: a contended read is asked again here, not on the writer
        // thread), the pane still reading single keys, then, synchronously,
        // still open, no dialog, and nobody else's bytes went in after the
        // text.
        let enter_admitted = match &codex {
            Some(paste) => paste.clone().enter_admission(admitted),
            None => Arc::clone(admitted),
        };
        let still_admitted = admission_now(&enter_admitted).await;
        let still_single_keys = mode_for_step(generation, deadline).await;
        let fit = still_admitted
            && still_single_keys
            && generation.open()
            && !written_since()
            && frame_now().is_some_and(|frame| {
                // The profile's composer leaves out a numbered list, which
                // `codex` reads.
                let exact = |paste: &CodexPaste| paste.read() == Some(PastedText::Exact);
                frame.clean
                    && frame.dialog.is_none()
                    && (shows_text(&frame) || codex.as_ref().is_some_and(exact))
            });
        if !fit {
            return TypeOutcome::LeftInInput;
        }
        progress.may_have_written(TypedStage::Enter);
        // PR #2639 review: from here a prompt hook may be this press's own;
        // one read before this cannot be (`TypedDeliveryStore::note_prompt`).
        self.typed_deliveries().enter_queued(delivery);
        let enter = self
            .typed_job(guard, b"\r".to_vec(), ring, &enter_admitted, None, deadline)
            .await;
        if enter.wrote_nothing() {
            progress.may_have_written(TypedStage::Paste);
            self.typed_deliveries().enter_withdrawn(delivery);
        }
        match enter {
            TypedJob::Written => {}
            // The Enter may have reached the agent: the text may have been
            // submitted, so the press is not reported as left in the box.
            TypedJob::Partial => return TypeOutcome::Unconfirmed,
            _ => return TypeOutcome::LeftInInput,
        }
        let submit_until = (Instant::now() + TYPE_SUBMIT_WAIT).min(deadline);
        loop {
            if frame_now().is_some_and(|frame| frame.submitted_empty()) {
                return TypeOutcome::Submitted;
            }
            if Instant::now() >= submit_until || !generation.open() {
                return TypeOutcome::Unconfirmed;
            }
            real_sleep(STEP).await;
        }
    }
}

#[cfg(test)]
mod typed_supervision_tests {
    use super::*;
    use crate::typed_delivery::WaitReason;
    use spec::spec;

    /// A fault injected into a typed press's task.
    fn injected() -> TypeOutcome {
        panic!("injected fault in a typed press's task")
    }

    /// Run a task that records `stages` as its writes would, in order, and
    /// then panics; what the supervisor answers for it.
    async fn panics_after(stages: &[TypedStage]) -> TypeOutcome {
        let progress = Arc::new(TypedProgress::default());
        let stages = stages.to_vec();
        let task = Arc::clone(&progress);
        supervise_typed(progress, async move {
            for stage in stages {
                task.may_have_written(stage);
            }
            injected()
        })
        .await
    }

    /// Scenario: Run a typed press's supervised task that records its paste as written and then panics, and one that records its Enter as written and then panics. The first ends left in the input and the second unconfirmed: neither goes back to waiting, so neither can be typed again.
    #[spec("fleet-view/typed/022")]
    #[tokio::test]
    async fn typed_022_a_task_that_fails_after_a_write_never_waits_again() {
        assert_eq!(
            panics_after(&[TypedStage::Paste]).await,
            TypeOutcome::LeftInInput
        );
        assert_eq!(
            panics_after(&[TypedStage::Paste, TypedStage::Enter]).await,
            TypeOutcome::Unconfirmed
        );
        // An Enter the writer refused (nothing of it written) after a
        // written paste: the text may still be in the box.
        assert_eq!(
            panics_after(&[TypedStage::Paste, TypedStage::Enter, TypedStage::Paste]).await,
            TypeOutcome::LeftInInput
        );
    }

    /// Scenario: Run a typed press's supervised task that panics before queueing anything, and one whose paste the writer refused (nothing written) before it panics. Both go back to waiting, since nothing of the press reached the box; a task that answers is answered as it said.
    #[spec("fleet-view/typed/022")]
    #[tokio::test]
    async fn typed_022_a_task_that_fails_before_any_write_waits_again() {
        let waits = TypeOutcome::NotTyped(WaitReason::CannotType);
        assert_eq!(panics_after(&[]).await, waits);
        assert_eq!(
            panics_after(&[TypedStage::Paste, TypedStage::Nothing]).await,
            waits
        );
        let progress = Arc::new(TypedProgress::default());
        progress.may_have_written(TypedStage::Enter);
        assert_eq!(
            supervise_typed(progress, async { TypeOutcome::Submitted }).await,
            TypeOutcome::Submitted
        );
    }
}

#[cfg(test)]
pub(crate) mod remote_job_tests {
    use super::*;
    use crate::doorbell_generation::{InputMark, InputSettled, RemoteTerminal};
    use spec::spec;
    use std::sync::atomic::AtomicU64;

    /// An agent host's terminal as the daemon reads it: the keystrokes sent
    /// to it, and the host's counts of those it reported done and of those
    /// it discarded with a generation that ended, on one connection.
    #[derive(Default)]
    pub(crate) struct HostCounts {
        sent: AtomicU64,
        done: AtomicU64,
        discarded: AtomicU64,
        /// Its answer about its Codex's key bindings.
        pub(crate) keys: Mutex<Option<crate::agent_link::frame::RingKeys>>,
    }

    impl RemoteTerminal for HostCounts {
        fn ring_keys(&self) -> Option<crate::agent_link::frame::RingKeys> {
            self.keys.lock().unwrap().clone()
        }
        fn mode_now(&self) -> Result<(), crate::input_mode::ModeClause> {
            Ok(())
        }
        fn canonical(&self) -> Option<bool> {
            Some(false)
        }
        fn input_mark(&self) -> Option<InputMark> {
            Some(InputMark {
                sent: self.sent.load(Ordering::SeqCst),
                connection: 1,
                discarded: self.discarded.load(Ordering::SeqCst),
            })
        }
        // As `LinkEnd::peer_input_through` reads the host's counts.
        fn input_settled(&self, mark: InputMark) -> InputSettled {
            if self.discarded.load(Ordering::SeqCst) > mark.discarded {
                InputSettled::Cut
            } else if self.done.load(Ordering::SeqCst) >= mark.sent {
                InputSettled::Done
            } else {
                InputSettled::Pending
            }
        }
    }

    /// Queue a ring job of `bytes` on `host`, let `host` do `meanwhile`
    /// with them before the writer's answer is read, and say how the job
    /// ended.
    fn ring(host: &HostCounts, bytes: u64, meanwhile: impl FnOnce(&HostCounts)) -> (usize, bool) {
        let terminal = JobTerminal {
            remote: Some(host),
            pane_id: "pane",
            agent_id: "agent",
        };
        let queued = host.input_mark();
        host.sent.fetch_add(bytes, Ordering::SeqCst);
        meanwhile(host);
        let mut confirming = None;
        let mut pending = std::collections::VecDeque::new();
        job_answered(
            &terminal,
            bytes as usize,
            true,
            queued,
            &mut confirming,
            &mut pending,
        );
        job_confirmed(&terminal, &mut confirming, &mut pending);
        match pending.pop_front() {
            Some(txn::Event::JobEnded { accepted, ok }) => (accepted, ok),
            other => panic!("the job did not end: {other:?}"),
        }
    }

    /// Scenario: The doorbell types into an agent in Substrate whose generation has just ended: its host drops the keystrokes and says so, and both reports reach the deck before the deck reads the writer's answer. The ring ends as not written whole, rather than counted as typed; a later ring the host writes ends whole.
    #[spec("substrate/doorbell/005")]
    #[test]
    fn doorbell_005_a_discard_reported_before_the_answer_is_not_typing() {
        let host = HostCounts::default();
        let dropped = ring(&host, 5, |host| {
            host.discarded.fetch_add(5, Ordering::SeqCst);
            host.done.fetch_add(5, Ordering::SeqCst);
        });
        assert_eq!(
            dropped,
            (5, false),
            "keystrokes the host dropped are not typed"
        );
        let written = ring(&host, 3, |host| {
            host.done.fetch_add(3, Ordering::SeqCst);
        });
        assert_eq!(written, (3, true), "keystrokes the host wrote are typed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A switch that is off is the reason a person can do something about, so
    /// it is given before the release of an old Codex.
    #[test]
    fn an_old_codex_with_its_doorbell_off_is_turned_off() {
        let registry = AgentPtyRegistry::new();
        let clause = |codex, minor| {
            let switch = crate::doorbell_switch::DoorbellSwitch {
                codex,
                ..Default::default()
            };
            let release = semver::Version::new(0, minor, 0);
            let latch = crate::doorbell_activation::LatchedRelease::Known(release);
            registry
                .typing_for(false, Some(AgentType::Codex), latch, None, &switch)
                .err()
        };
        assert_eq!(clause(false, 170), Some("turned_off"));
        // With no screen read yet, the profile is what holds one that may run.
        let old = if cfg!(windows) {
            "paste_as_keys"
        } else {
            "unknown_agent"
        };
        assert_eq!(clause(true, 170), Some(old));
        assert_eq!(clause(true, 178), Some("unknown_agent"));
    }
}
