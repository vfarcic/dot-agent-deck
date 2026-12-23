//! PRD #1666 part 3 (Q35-19; R5 §4.2, R2 §6.7–§6.8, A4 §4, A5 §1.5): the
//! probe job's start on the writer thread ([`start`]) and when the deck tries
//! a probe again ([`Schedule`]). Pure: Q35-20 wires both into the tick and
//! the pane writer.
//!
//! **The start.** A probe's `0x07` is queued as a job with a claim
//! (`crate::doorbell_txn::JobClaim`). When the writer thread comes to it, it
//! asks the job's start condition through `JobClaim::start_if`, and the
//! condition is the arm section: admission asked again, then the liability
//! and `seg_seq` published (`super::observe::Seam::arm`), with anything
//! Q35-20 adds to the section (the fence) after that `Ok`. So the arm word
//! moves only for a job the writer is about to write, and a refusal writes
//! no byte, moves no arm word and closes no fence: the job ends refused.
//!
//! **The take-back (R5 §4.2).** A person's op accepted while the probe's job
//! is still queued takes it back by the claim's compare-and-swap. Before the
//! section runs, that leaves nothing to undo: nothing was published. A
//! withdrawal that wins while the section runs (the claim's swap from
//! queued fails after the section published the arm) gets the section's
//! work undone by `disarm`, so the liability leaves with the job. A
//! condition the claim doesn't ask (taken back or started already) arms
//! nothing.
//!
//! **The schedule (R2 §6.8).** The first attempt is the caller's to make when
//! it wants one; after a read that found the box non-empty, the next waits
//! until the epoch moves or [`NON_EMPTY_RECHECK`] passes; after a failure
//! (a refusal, an uncertain or lapsed check, one whose helper the daemon
//! never answered) the next waits [`BACKOFF`]'s step, then every
//! [`BACKOFF_LAST`]; after one nobody answered, an edit of the box ends that
//! wait too ([`Schedule::until_edited`]). A refusal at the writer only because
//! the screen moved since scheduling counts as a failure only once
//! [`MOVED_PER_FAILURE`] of them come in a row ([`Schedule::moved`]). A
//! refusal when scheduled only because the frame didn't show the composer
//! (admission's `Surface`, every earlier conjunct having passed) makes the
//! next attempt due after [`SURFACE_RECHECK`], and counts as a failure only
//! once [`SURFACE_PER_FAILURE`] of them come in a row ([`Schedule::surface`],
//! #2147): the agent is usually still drawing after a person's key, and a
//! full backoff step there delayed the check by 30 s and made a later lapse
//! the second failure. The wait such a failure starts ends early once the
//! screen shows the composer again ([`Schedule::screen_returned`], PRD
//! #2737), at most [`EARLY_PER_PAUSE`] times a wait: a press or a message
//! waiting on the check then waits for the screen, not for the rest of the
//! step. A refusal when scheduled only because the
//! agent's query waits may not have run out (admission's O5 `Estimate`,
//! every other conjunct having passed, the screen included) makes the next
//! attempt due when the estimate says they have, and counts as a failure
//! only once [`ESTIMATE_PER_FAILURE`] of them come in a row
//! ([`Schedule::estimate`], #2129): a few quick resizes of a Codex pane no
//! client answers cursor queries for chain its waits, the deck's own
//! refresh nudge moves the estimate again while the attempt waits for it,
//! and a full backoff step there delayed the check by 30 s. After
//! [`BROKEN_AFTER`] failures in a
//! row the generation's observer is broken, which its caller shows and logs;
//! the waits go on as above, and a person's op makes one fresh attempt due
//! at once, so a repaired daemon or a transient failure recovers. R2 §6.8's
//! rule that three failures make the observer broken until a person retries
//! is superseded by R5's continuing retries (R5's reconciliation table), and
//! the waits here continue. The `broken` bit is kept only as presentation:
//! shown and logged, read by no wait and by no admission conjunct. Q35-20
//! must not feed it back as an "observer isn't broken" admission condition,
//! which would stop the continuing retries at the third failure. A due
//! attempt is still only an attempt: admission decides. Arithmetic past
//! `Instant`'s range leaves the attempt undue, failing toward fewer probes.

use std::time::{Duration, Instant};

use crate::doorbell_txn::{JobClaim, Start, StartCtx};

/// The writer thread's start of a probe's job: `arm` is the section, asked
/// only while the job is queued; `disarm` undoes it when a withdrawal won
/// the claim after `arm` succeeded. See the module documentation.
pub fn start<R>(
    claim: &JobClaim,
    ctx: &StartCtx,
    arm: impl FnOnce(&StartCtx) -> Result<(), R>,
    disarm: impl FnOnce(),
) -> Start<R> {
    let mut armed = false;
    let started = claim.start_if(ctx, |ctx| {
        arm(ctx)?;
        armed = true;
        Ok(())
    });
    if armed && matches!(started, Start::NotQueued) {
        disarm();
    }
    started
}

/// After a read that found the box non-empty, the next attempt waits for the
/// epoch to move or for this long with mail waiting.
pub const NON_EMPTY_RECHECK: Duration = Duration::from_secs(30 * 60);

/// The waits after the first failures in a row.
pub const BACKOFF: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(2 * 60),
    Duration::from_secs(10 * 60),
];

/// The wait after every later failure.
pub const BACKOFF_LAST: Duration = Duration::from_secs(30 * 60);

/// Failures in a row after which the observer is broken.
pub const BROKEN_AFTER: u32 = 3;

/// How many probes in a row the writer may refuse only because the screen
/// moved between their scheduling and their arm section before one counts
/// as a failure ([`Schedule::moved`], the revd21 review's U3-1). One such
/// refusal says the agent drew in between, so it counts nothing and the
/// next request schedules from a newer frame (A-20d-11); this many in a row
/// says it draws inside every window it was given, so the last of them
/// backs the schedule off as any failure does, rather than leaving such an
/// agent asked at every doorbell tick for as long as it draws.
pub const MOVED_PER_FAILURE: u32 = 4;

/// How long after a refusal when scheduled for the screen alone
/// ([`Schedule::surface`]) the next attempt is due. Inside the doorbell's
/// first re-ring (15 s) with room for the [`SURFACE_PER_FAILURE`] rechecks,
/// and ten doorbell ticks, so while nobody types a screen that stays refused
/// is asked no more often than every 2 s. Once the observer is broken, a
/// person's key makes the next attempt due at once ([`Schedule::person`]),
/// so while someone types a check can be asked at every doorbell tick
/// (200 ms), as it could before #2147.
pub const SURFACE_RECHECK: Duration = Duration::from_secs(2);

/// How many refusals in a row when scheduled for the screen alone count as
/// one failure ([`Schedule::surface`]): the last of them backs the schedule
/// off as any failure does, so a screen that never shows the composer (a
/// dialog left open, a kept draft) still walks the backoff steps, each
/// after `SURFACE_PER_FAILURE - 1` rechecks that write nothing.
pub const SURFACE_PER_FAILURE: u32 = 4;

/// How many checks one wait after [`SURFACE_PER_FAILURE`] screen refusals may
/// make early, because the screen shows the composer again
/// ([`Schedule::screen_returned`]), each at least [`SURFACE_RECHECK`] after
/// the last check. This bounds what a screen that keeps changing costs: an
/// early check that is refused leaves the wait its end, so each step of
/// [`BACKOFF`] adds at most this many, and the steps still grow. One that is
/// written and fails starts the next step, as any check does.
pub const EARLY_PER_PAUSE: u32 = 4;

/// How many refusals in a row when scheduled for the query-wait estimate
/// alone count as one failure ([`Schedule::estimate`], #2129): the last of
/// them backs the schedule off as any failure does, so an agent whose
/// estimate keeps moving (a resize storm, or a query it keeps asking
/// unanswered) still walks the backoff steps, each after
/// `ESTIMATE_PER_FAILURE - 1` attempts that write nothing, none sooner than
/// the estimate it was refused for.
pub const ESTIMATE_PER_FAILURE: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    /// Due now.
    None,
    /// Not before this instant.
    Until(Instant),
    /// Not before `until`, unless the screen shows the composer again: the
    /// wait after a failure for the screen alone.
    Screen { until: Instant, early: Early },
    /// Until the epoch moves from this value, or this instant.
    Epoch { from: u64, until: Instant },
    /// Never by itself: an instant past the clock's range.
    Never,
}

/// The early checks of one [`Wait::Screen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Early {
    /// The screen showed the composer, so a check is due now.
    due: bool,
    /// No early check before this instant.
    from: Instant,
    /// How many more this wait may make.
    left: u32,
}

/// One generation's probe schedule. See the module documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schedule {
    wait: Wait,
    failures: u32,
    broken: bool,
    /// Writer refusals for the screen alone since the last failure or read
    /// ([`Self::moved`]).
    moved: u32,
    /// Refusals when scheduled for the screen alone since the last failure
    /// or read ([`Self::surface`]).
    surface: u32,
    /// Refusals for the query-wait estimate alone since the last failure or
    /// read ([`Self::estimate`]).
    estimate: u32,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            wait: Wait::None,
            failures: 0,
            broken: false,
            moved: 0,
            surface: 0,
            estimate: 0,
        }
    }
}

impl Schedule {
    /// Whether an attempt is due at `now` with the epoch at `epoch`.
    pub fn due(&self, now: Instant, epoch: u64) -> bool {
        match self.wait {
            Wait::None => true,
            Wait::Until(at) => now >= at,
            Wait::Screen { until, early } => early.due || now >= until,
            Wait::Epoch { from, until } => epoch != from || now >= until,
            Wait::Never => false,
        }
    }

    /// Whether the attempt is waiting out a failure for the screen alone and
    /// may be made early at `now`, if the screen shows the composer: what its
    /// caller asks before it reads the screen.
    pub fn waits_for_screen(&self, now: Instant) -> bool {
        matches!(self.wait, Wait::Screen { until, early }
            if !early.due && early.left > 0 && now >= early.from && now < until)
    }

    /// The screen shows the composer again at `now`: the attempt is due at
    /// once, if this wait may still make one early
    /// ([`Self::waits_for_screen`]). It is asked of admission as any other.
    pub fn screen_returned(&mut self, now: Instant) {
        if self.waits_for_screen(now)
            && let Wait::Screen { early, .. } = &mut self.wait
        {
            early.due = true;
            early.left -= 1;
        }
    }

    /// An attempt made early ([`Self::screen_returned`]) was refused at `now`
    /// for something that says nothing about the box: the wait it cut short
    /// goes on to the end it had, with the next early attempt no sooner than
    /// `from`, and nothing counts. Whether it was one.
    fn early_refused(&mut self, now: Instant, from: Option<Instant>) -> bool {
        let Wait::Screen { until, early } = &mut self.wait else {
            return false;
        };
        if !early.due || now >= *until {
            return false;
        }
        early.due = false;
        let soonest = now.checked_add(SURFACE_RECHECK).unwrap_or(*until);
        early.from = from.map_or(soonest, |at| at.max(soonest));
        true
    }

    /// Whether the observer is broken.
    pub fn broken(&self) -> bool {
        self.broken
    }

    /// The failures in a row so far.
    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Whether the last attempt failed or was refused for the screen or the
    /// query-wait estimate, so the box can't be checked until the next: what
    /// the card shows.
    pub fn failing(&self) -> bool {
        self.failures > 0 || self.surface > 0 || self.estimate > 0
    }

    /// Admission refused an attempt at `now` only because the query-wait
    /// estimate `until` is still ahead (O5, #2129): every other conjunct,
    /// the screen included, passed. The next attempt is due at `until`, no
    /// sooner than `now` (admission refuses every attempt before it, since
    /// the estimate only moves later until an update overflows it), and
    /// nothing counts, unless it is the [`ESTIMATE_PER_FAILURE`]th such
    /// refusal since the last failure or read, which counts as one
    /// ([`Self::failed`]) and waits the later of its backoff step and
    /// `until` (an estimate can run up to its profile's cap ahead, past the
    /// first step). Whether it counted. Only the wait moves: the attempt it
    /// makes due is asked of admission again, every conjunct included.
    ///
    /// An early attempt's ([`Self::screen_returned`]) counts nothing.
    pub fn estimate(&mut self, now: Instant, until: Instant) -> bool {
        if self.early_refused(now, Some(until)) {
            return false;
        }
        self.estimate = self.estimate.saturating_add(1);
        if self.estimate >= ESTIMATE_PER_FAILURE {
            self.failed(now);
            if let Wait::Until(at) = self.wait {
                self.wait = Wait::Until(at.max(until));
            }
            return true;
        }
        self.wait = Wait::Until(until.max(now));
        false
    }

    /// Admission refused an attempt at `now` when it was scheduled only
    /// because the frame didn't show the composer (#2147): the next attempt
    /// is due after [`SURFACE_RECHECK`] and nothing counts, unless it is the
    /// [`SURFACE_PER_FAILURE`]th such refusal since the last failure or
    /// read, which counts as one ([`Self::failed`]). Whether it counted.
    /// Only the wait moves: the attempt it makes due is asked of admission
    /// again, screen included. The wait after one that counted ends early
    /// once the screen shows the composer ([`Self::screen_returned`]); an
    /// early attempt refused here counts nothing.
    pub fn surface(&mut self, now: Instant) -> bool {
        if self.early_refused(now, None) {
            return false;
        }
        self.surface = self.surface.saturating_add(1);
        if self.surface >= SURFACE_PER_FAILURE {
            self.failed(now);
            if let Wait::Until(until) = self.wait {
                self.wait = Wait::Screen {
                    until,
                    early: Early {
                        due: false,
                        from: now.checked_add(SURFACE_RECHECK).unwrap_or(until),
                        left: EARLY_PER_PAUSE,
                    },
                };
            }
            return true;
        }
        self.wait = now
            .checked_add(SURFACE_RECHECK)
            .map_or(Wait::Never, Wait::Until);
        false
    }

    /// The writer refused an attempt at `now` only because the screen moved
    /// since its scheduling (A-20d-11): nothing counts, and the schedule
    /// stays as it was, unless it is the [`MOVED_PER_FAILURE`]th such
    /// refusal since the last failure or read, which counts as one
    /// ([`Self::failed`]). Whether it counted. An early attempt's
    /// ([`Self::screen_returned`]) counts nothing.
    pub fn moved(&mut self, now: Instant) -> bool {
        if self.early_refused(now, None) {
            return false;
        }
        self.moved = self.moved.saturating_add(1);
        if self.moved < MOVED_PER_FAILURE {
            return false;
        }
        self.failed(now);
        true
    }

    /// Admission refused an attempt at `now` when it was scheduled: for the
    /// screen alone ([`Self::surface`]), for the query-wait estimate alone
    /// ([`Self::estimate`]), or for anything else ([`Self::refused`]).
    pub fn scheduling_refused(&mut self, refusal: super::admission::Refusal, now: Instant) {
        match refusal {
            super::admission::Refusal::Surface => {
                self.surface(now);
            }
            super::admission::Refusal::Estimate(until) => {
                self.estimate(now, until);
            }
            _ => self.refused(now),
        }
    }

    /// An attempt was refused at `now`, with nothing written, for something
    /// that counts: a failure ([`Self::failed`]). An early attempt's
    /// ([`Self::screen_returned`]) counts nothing, as a key still on its way
    /// to the pane says nothing about the box: failing it would put the next
    /// attempt a whole backoff step later than with no early one.
    pub fn refused(&mut self, now: Instant) {
        if !self.early_refused(now, None) {
            self.failed(now);
        }
    }

    /// An attempt failed at `now`: refused, uncertain, or lapsed.
    pub fn failed(&mut self, now: Instant) {
        self.moved = 0;
        self.surface = 0;
        self.estimate = 0;
        self.failures = self.failures.saturating_add(1);
        if self.failures >= BROKEN_AFTER {
            self.broken = true;
        }
        let step = usize::try_from(self.failures - 1)
            .ok()
            .and_then(|i| BACKOFF.get(i))
            .copied()
            .unwrap_or(BACKOFF_LAST);
        self.wait = now.checked_add(step).map_or(Wait::Never, Wait::Until);
    }

    /// The wait after a failure also ends once the epoch moves from `from`:
    /// for a check nobody answered (PRD #2737), which waited for that alone,
    /// or for [`NON_EMPTY_RECHECK`], while it counted as a box read
    /// non-empty. A key so still brings the next check at once, and with no
    /// key the failures' waits hold.
    pub fn until_edited(&mut self, from: u64) {
        if let Wait::Until(until) = self.wait {
            self.wait = Wait::Epoch { from, until };
        }
    }

    /// A probe read the box non-empty at `now`, with the epoch at `epoch`.
    pub fn non_empty(&mut self, now: Instant, epoch: u64) {
        self.moved = 0;
        self.surface = 0;
        self.estimate = 0;
        self.failures = 0;
        self.broken = false;
        self.wait = now
            .checked_add(NON_EMPTY_RECHECK)
            .map_or(Wait::Never, |until| Wait::Epoch { from: epoch, until });
    }

    /// A probe read the box empty: the next attempt is the caller's to want.
    pub fn empty(&mut self) {
        *self = Self::default();
    }

    /// The test and `e2e` builds' clock offset (Q105b.2): the pending wait
    /// ends `by` earlier, as if `by` had passed. Nothing else moves: the
    /// failures, `broken` and an epoch wait's epoch stay as they are.
    #[cfg(any(test, feature = "e2e"))]
    pub fn advance(&mut self, by: std::time::Duration) {
        let earlier = |at: Instant| at.checked_sub(by).unwrap_or_else(Instant::now);
        self.wait = match self.wait {
            Wait::Until(at) => Wait::Until(earlier(at)),
            Wait::Screen { until, early } => Wait::Screen {
                until: earlier(until),
                early: Early {
                    from: earlier(early.from),
                    ..early
                },
            },
            Wait::Epoch { from, until } => Wait::Epoch {
                from,
                until: earlier(until),
            },
            other => other,
        };
    }

    /// A person's op: a broken observer gets one fresh attempt, due at once.
    /// It stays broken until an attempt reads the box. Each op makes it due
    /// again: while a person types and the observer stays broken, the tick
    /// asks at most one attempt per tick.
    pub fn person(&mut self) {
        if self.broken {
            self.wait = Wait::None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer_probe::Permission;
    use crate::composer_probe::admission::{Attempt, Fence, Outside, Refusal};
    use crate::composer_probe::epoch::GenerationInput;
    use crate::composer_probe::gate::Gate;
    use crate::composer_probe::observe::{ControlOp, Page, Seam};
    use crate::composer_probe::planner::Boundary;
    use crate::composer_probe::query_ledger::CprWaitEnd;
    use crate::composer_probe::record::{
        Attribution, Channel, Decision, EcPolicy, Hold, NotOwned, Observation, RecordKey, Records,
        ScopeState,
    };
    use spec::spec;
    use std::sync::{Arc, Mutex};

    const G: u64 = 7;

    /// A page that keeps every publication, as `(count, seg_seq)`; a plain
    /// count publication keeps the segment number it last showed.
    #[derive(Debug, Default, Clone)]
    struct Book(Arc<Mutex<Vec<(u32, u64)>>>);

    impl Book {
        fn seen(&self) -> Vec<(u32, u64)> {
            self.0.lock().unwrap().clone()
        }
    }

    impl Page for Book {
        fn publish(&mut self, count: u32) {
            let mut book = self.0.lock().unwrap();
            let seg = book.last().map_or(0, |&(_, seg)| seg);
            book.push((count, seg));
        }

        fn publish_probe(&mut self, count: u32, seg_seq: u64) {
            self.0.lock().unwrap().push((count, seg_seq));
        }
    }

    fn fresh() -> (Seam<Book>, Book) {
        let input = Arc::new(GenerationInput::new(CprWaitEnd::Counted));
        assert!(input.attach_records(Records::new(G, EcPolicy::Hold, Instant::now())));
        let book = Book::default();
        let mut seam = Seam::new(G, input, book.clone());
        seam.set_permission(Permission::Armable);
        (seam, book)
    }

    fn outside() -> Outside {
        Outside {
            attempt: Attempt::First,
            // The seam's own permission replaces this.
            permission: Permission::Pending,
            fence: Fence::Open,
            human_ticket: false,
            boundary: Boundary::Ground,
            keymap: Ok(()),
            surface: true,
        }
    }

    fn ctx(now: Instant) -> StartCtx {
        StartCtx {
            boundary: Boundary::Ground,
            escape_since: None,
            retired: false,
            now,
        }
    }

    /// The writer thread's outside facts for the job: its own boundary.
    fn at_writer(ctx: &StartCtx) -> Outside {
        Outside {
            // As production's `writer_outside` reads it (issue #2385).
            boundary: ctx.boundary.for_probe(ctx.escape_since, ctx.now),
            ..outside()
        }
    }

    fn tool_helper(seam: &mut Seam<Book>, now: Instant) {
        seam.observe(
            &Observation {
                generation: G,
                key: RecordKey { pid: 41, start: 1 },
                channel: Channel::Ipc,
                attribution: Attribution::NotOwned(NotOwned::Tool),
                claim: None,
                decision: Some(Decision::Tool),
                seg_seen: None,
                native_seen: None,
                birth_floor: now,
            },
            now,
        )
        .unwrap();
    }

    /// Scenario: Queue a probe's job and let the writer thread come to it with every conjunct met: the section asks admission again, publishes count 1 with the probe's segment number in one publication and records the raise, and the job starts. A second probe with segment number 2 raises the count to 2, and a third is refused at the cap, publishing nothing.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_an_admitted_probe_publishes_its_liability_and_number_then_starts() {
        let now = Instant::now();
        let (mut seam, book) = fresh();
        assert_eq!(seam.admits(&outside(), now), Ok(()));
        let claim = JobClaim::default();
        let started = start(
            &claim,
            &ctx(now),
            |ctx| seam.arm(1, &at_writer(ctx), ctx.now).map(drop),
            || unreachable!("nothing withdrew it"),
        );
        assert_eq!(started, Start::Started);
        assert_eq!(book.seen(), [(1, 1)]);
        assert_eq!(seam.input().liability_count(), Some(1));

        assert_eq!(seam.arm(2, &outside(), now), Ok(2));
        assert_eq!(book.seen(), [(1, 1), (2, 2)]);
        assert_eq!(
            seam.arm(3, &outside(), now),
            Err(Refusal::LiabilityCap),
            "never a third"
        );
        assert_eq!(book.seen(), [(1, 1), (2, 2)]);
        assert_eq!(seam.input().liability_count(), Some(2));
    }

    /// Scenario: Admit a probe when it is scheduled, then, before the writer thread comes to its job, let a tool's helper open the writer scope; the writer comes to the job with a fence gate composed after the arm. The job is refused for the scope, no arm word is published, the count stays 0, no fence closes and the writer writes nothing; the same holds for a job that finds the stream off ground at the writer (a lone Escape pressed just now) after a ground check when scheduled.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_the_writer_thread_revalidates_and_a_refusal_writes_nothing() {
        let now = Instant::now();
        let gate: Gate<()> = Gate::default();
        let (mut seam, book) = fresh();
        assert_eq!(seam.admits(&outside(), now), Ok(()), "scheduled");
        tool_helper(&mut seam, now);
        let claim = JobClaim::default();
        let started = start(
            &claim,
            &ctx(now),
            |ctx| {
                seam.arm(1, &at_writer(ctx), ctx.now)?;
                gate.fence(0);
                Ok(())
            },
            || unreachable!(),
        );
        let scope = seam.input().writer_scope().unwrap().state();
        assert!(matches!(scope, ScopeState::Open(_)));
        assert_eq!(
            started,
            Start::Refused(Refusal::Records(Hold::Scope(scope)))
        );
        assert_eq!(
            claim.state(),
            crate::doorbell_txn::ClaimState::Refused,
            "the writer drops it unwritten"
        );
        assert!(book.seen().is_empty(), "no arm word");
        assert_eq!(seam.input().liability_count(), Some(0));
        assert!(!gate.status().fenced, "no fence");

        let (mut seam, book) = fresh();
        assert_eq!(seam.admits(&outside(), now), Ok(()), "scheduled at ground");
        let claim = JobClaim::default();
        // A lone ESC pressed just now, which could still start a sequence.
        let escape = StartCtx {
            boundary: Boundary::Escape,
            escape_since: Some(now),
            ..ctx(now)
        };
        let started = start(
            &claim,
            &escape,
            |ctx| seam.arm(1, &at_writer(ctx), ctx.now).map(drop),
            || unreachable!(),
        );
        assert_eq!(
            started,
            Start::Refused(Refusal::OffGround(Boundary::Escape))
        );
        assert!(book.seen().is_empty());
        assert_eq!(seam.input().liability_count(), Some(0));
    }

    /// Scenario: Take a probe's job back before the writer comes to it; then race a take-back against the section, landing after the section published the arm and before the claim's swap. The first never asks the section and publishes nothing; the second loses the job, and the liability leaves with it: the count returns to 0 and the page shows 0 again with the probe's number.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_a_take_back_takes_the_liability_with_the_job() {
        let now = Instant::now();
        let (mut seam, book) = fresh();
        let claim = JobClaim::default();
        assert!(claim.withdraw());
        let started = start(
            &claim,
            &ctx(now),
            |_| -> Result<(), Refusal> { unreachable!("not asked once taken back") },
            || unreachable!(),
        );
        assert_eq!(started, Start::NotQueued);
        assert!(book.seen().is_empty());

        let claim = JobClaim::default();
        let seam = Mutex::new(&mut seam);
        let mut disarmed = None;
        let started = start(
            &claim,
            &ctx(now),
            |ctx| -> Result<(), Refusal> {
                seam.lock().unwrap().arm(5, &at_writer(ctx), ctx.now)?;
                assert!(claim.withdraw(), "the take-back lands mid-section");
                Ok(())
            },
            || disarmed = Some(seam.lock().unwrap().disarm()),
        );
        assert_eq!(started, Start::NotQueued);
        assert_eq!(disarmed, Some(Ok(0)));
        assert_eq!(book.seen(), [(1, 5), (0, 5)]);
        assert_eq!(seam.lock().unwrap().input().liability_count(), Some(0));
    }

    /// Scenario: Read the crate's production sources. The records' raise is recorded in exactly one place, the input's locked raise, which only the arm and the `e2e` control verb's raise reach; the arm asks admission first in the same hold of the input lock, and the raise without a publication has no production caller. Admission's predicate is called only by the generation's locked read of it, which the admission check and the arm share.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_the_arm_increment_has_one_call_site() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut dirs = vec![src];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.to_string_lossy().ends_with("_tests.rs")
                {
                    files.push(path);
                }
            }
        }
        // (file, line) of each production line naming `needle`, a module's
        // `#[cfg(test)] mod tests` and everything after it left out.
        let sites = |needle: &str| -> Vec<(String, String)> {
            let mut found = Vec::new();
            for path in &files {
                let text = std::fs::read_to_string(path).unwrap();
                let production = text.split("#[cfg(test)]\nmod tests").next().unwrap();
                for line in production.lines() {
                    let code = line.trim_start();
                    if code.starts_with("//") {
                        continue;
                    }
                    if code.contains(needle) {
                        let name = path.file_name().unwrap().to_string_lossy().into_owned();
                        found.push((name, code.to_owned()));
                    }
                }
            }
            found.sort();
            found
        };
        let names = |found: Vec<(String, String)>| -> Vec<String> {
            found.into_iter().map(|(file, _)| file).collect()
        };

        assert_eq!(
            names(sites(".liability_raise(")),
            Vec::<String>::new(),
            "the raise without a publication has no production caller"
        );
        assert_eq!(
            names(sites("records.raise(")),
            ["epoch.rs"],
            "the records' raise is recorded in one place, the locked raise"
        );
        assert_eq!(
            names(sites("Self::raise_locked(")),
            ["epoch.rs", "epoch.rs"],
            "the locked raise: the arm and the control verb's raise"
        );
        assert_eq!(names(sites(".arm_probe(")), ["observe.rs"]);
        assert_eq!(names(sites(".raise_published(")), ["observe.rs"]);
        assert_eq!(
            names(sites("self.raise(")),
            ["observe.rs"],
            "the seam's raise: the control verb"
        );
        assert_eq!(names(sites("admission::admit(")), ["epoch.rs"]);
        assert_eq!(
            names(sites("Self::admit_locked(")),
            ["epoch.rs", "epoch.rs"],
            "admission: the check alone and the arm"
        );
        assert_eq!(names(sites(".admit_probe(")), ["observe.rs"]);

        let read = |file: &str| {
            std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("src/composer_probe")
                    .join(file),
            )
            .unwrap()
        };
        let section = |text: &str, head: &str| -> String {
            text.split(head)
                .nth(1)
                .and_then(|rest| rest.split("\n    }\n").next())
                .unwrap_or_else(|| panic!("{head}"))
                .to_owned()
        };
        let arm = section(&read("epoch.rs"), "pub fn arm_probe(");
        let asked = arm
            .find("Self::admit_locked(")
            .expect("the arm asks admission");
        let raised = arm.find("Self::raise_locked(").expect("the arm raises");
        assert!(asked < raised, "admission is asked before the raise");
        let lock = arm.find("lock_recovering()").expect("one hold of the lock");
        assert!(lock < asked, "in the same hold");
        assert!(
            section(&read("observe.rs"), "pub fn arm(").contains(".arm_probe("),
            "the seam's arm is that section"
        );
        assert!(
            section(&read("observe.rs"), "pub fn control(").contains("self.raise("),
            "the other raise"
        );
    }

    /// Scenario: Publish and withdraw the control verb's test liability after a probe published segment number 9. The count goes 1 and back to 0 through the same raise, and the page keeps showing 9.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_the_control_verb_keeps_the_segment_number() {
        let now = Instant::now();
        let (mut seam, book) = fresh();
        assert_eq!(seam.arm(9, &outside(), now), Ok(1));
        assert_eq!(seam.disarm(), Ok(0));
        assert_eq!(seam.control(G, ControlOp::Publish), Ok(1));
        assert_eq!(seam.control(G, ControlOp::Withdraw), Ok(0));
        assert!(
            book.seen().iter().all(|&(_, seg)| seg == 9),
            "{:?}",
            book.seen()
        );
    }

    /// Scenario: Drive a probe schedule through failures, a non-empty read, a person's op and an empty read. The waits are R2 §6.8's values. Failures wait 30 s, 2 min and 10 min, then 30 min each, and the third in a row marks the observer broken without stopping the waits; a person's op makes a broken observer's next attempt due at once; a non-empty read waits for the epoch to move or 30 minutes; an empty read clears everything; and a wait past the clock's range is never due.
    #[spec("inbox/probe/078")]
    #[test]
    fn probe_078_the_retry_schedule() {
        assert_eq!(
            BACKOFF.map(|d| d.as_secs()),
            [30, 120, 600],
            "R2 §6.8's first three waits"
        );
        assert_eq!(BACKOFF_LAST.as_secs(), 30 * 60);
        assert_eq!(NON_EMPTY_RECHECK.as_secs(), 30 * 60);
        assert_eq!(BROKEN_AFTER, 3);
        let t = Instant::now();
        let mut s = Schedule::default();
        assert!(s.due(t, 0), "the first attempt is the caller's");
        let mut at = t;
        for (n, wait) in [
            BACKOFF[0],
            BACKOFF[1],
            BACKOFF[2],
            BACKOFF_LAST,
            BACKOFF_LAST,
        ]
        .into_iter()
        .enumerate()
        {
            s.failed(at);
            assert!(
                !s.due(at + wait - Duration::from_millis(1), 0),
                "failure {n}"
            );
            assert!(s.due(at + wait, 0), "failure {n}");
            assert_eq!(s.broken(), n + 1 >= BROKEN_AFTER as usize, "failure {n}");
            at += wait;
        }
        s.failed(at);
        assert!(!s.due(at, 0));
        s.person();
        assert!(s.due(at, 0), "one fresh attempt, at once");
        assert!(s.broken(), "still broken until a read");

        s.non_empty(at, 4);
        assert!(!s.broken());
        assert!(!s.due(at + NON_EMPTY_RECHECK - Duration::from_millis(1), 4));
        assert!(s.due(at, 5), "the epoch moved");
        assert!(s.due(at + NON_EMPTY_RECHECK, 4));
        s.person();
        assert!(
            !s.due(at, 4),
            "a person's op hurries only a broken observer"
        );

        s.failed(at);
        s.empty();
        assert_eq!(s, Schedule::default());

        let mut far = Schedule::default();
        let mut end = t;
        while let Some(next) = end.checked_add(Duration::from_secs(1 << 40)) {
            end = next;
        }
        far.failed(end);
        assert!(!far.due(end, 0), "past the clock's range");
    }

    /// Scenario: Refuse a schedule's attempts for the screen alone. The first three make the next attempt due two seconds later, count no failure and leave the card saying the box can't be checked; the fourth counts one failure with the first backoff step, and after it the count starts again. A failure clears the run, and so does a read, empty or non-empty, which also stops the card saying the box can't be checked (#2147).
    #[spec("inbox/probe/101")]
    #[test]
    fn probe_101_screen_refusals_recheck_soon_and_count_every_fourth() {
        assert_eq!(SURFACE_RECHECK.as_secs(), 2);
        assert_eq!(SURFACE_PER_FAILURE, 4);
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut s = Schedule::default();
        let mut at = t;
        for n in 1..SURFACE_PER_FAILURE {
            assert!(!s.surface(at), "refusal {n} counts nothing");
            assert_eq!(s.failures(), 0, "refusal {n}");
            assert!(s.failing(), "refusal {n}: the card holds");
            assert!(!s.due(at + SURFACE_RECHECK - ms(1), 0), "refusal {n}");
            assert!(s.due(at + SURFACE_RECHECK, 0), "refusal {n}");
            at += SURFACE_RECHECK;
        }
        assert!(s.surface(at), "the fourth in a row counts");
        assert_eq!(s.failures(), 1);
        assert!(!s.due(at + BACKOFF[0] - ms(1), 0));
        assert!(s.due(at + BACKOFF[0], 0));
        at += BACKOFF[0];
        assert!(!s.surface(at), "a failure starts the run again");
        assert_eq!(s.failures(), 1, "and keeps the failures");

        // A failure of another kind clears the run too.
        let mut s = Schedule::default();
        for _ in 1..SURFACE_PER_FAILURE {
            s.surface(t);
        }
        s.failed(t);
        assert!(!s.surface(t + BACKOFF[0]), "the run started again");

        // A read clears it, and the card with it.
        let mut s = Schedule::default();
        s.surface(t);
        s.non_empty(t, 3);
        assert!(!s.failing(), "a non-empty read: the card says a draft");
        for _ in 1..SURFACE_PER_FAILURE {
            assert!(!s.surface(t), "the run started again after the read");
        }
        s.empty();
        assert!(!s.failing());
        assert_eq!(s, Schedule::default());
    }

    /// A schedule whose attempts at `t` were refused for the screen until one
    /// counted, so it waits its first backoff step.
    fn waiting_for_the_screen(t: Instant) -> Schedule {
        let mut s = Schedule::default();
        for _ in 0..SURFACE_PER_FAILURE {
            s.surface(t);
        }
        assert_eq!((s.failures(), s.due(t, 0)), (1, false));
        s
    }

    /// Scenario: Four refusals for the screen put a schedule into its first backoff step, and the screen then shows the composer again. The next check is due at once rather than after the step, though never within two seconds of the last one; a check that reads the box then clears everything. While a schedule waits after a failure of another kind, or after a read, the screen makes nothing due (PRD #2737).
    #[spec("inbox/probe/101")]
    #[test]
    fn probe_101_a_screen_that_shows_the_box_again_ends_the_wait() {
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut s = waiting_for_the_screen(t);
        let soon = t + SURFACE_RECHECK;
        assert!(!s.waits_for_screen(soon - ms(1)), "too soon after the last");
        s.screen_returned(soon - ms(1));
        assert!(!s.due(soon - ms(1), 0));
        assert!(s.waits_for_screen(soon));
        s.screen_returned(soon);
        assert!(s.due(soon, 0), "the check is due once the box shows");
        s.empty();
        assert_eq!(s, Schedule::default());

        let mut failed = Schedule::default();
        failed.failed(t);
        let mut read = Schedule::default();
        read.non_empty(t, 0);
        for s in [&mut failed, &mut read] {
            s.screen_returned(soon);
            assert!(!s.waits_for_screen(soon) && !s.due(soon, 0), "{s:?}");
        }

        // An early check that was written and lapsed is a failure like any
        // other: the next step, with nothing early in it.
        let mut s = waiting_for_the_screen(t);
        s.screen_returned(soon);
        s.failed(soon);
        assert_eq!(s.failures(), 2);
        assert!(!s.waits_for_screen(soon + SURFACE_RECHECK));
        assert!(!s.due(soon + BACKOFF[1] - ms(1), 0));
    }

    /// Scenario: A screen keeps changing between showing the input box and not, so every early check is refused: when scheduled, at the writer, for the query-wait estimate, for a key of the user's still being written or a key sequence half written, or taken back at the writer. Over two hours no two checks come closer than two seconds, each wait makes at most four early ones and still ends when it would have, and the waits grow as they do for a screen that never recovers (PRD #2737).
    #[spec("inbox/probe/101")]
    #[test]
    fn probe_101_a_screen_that_keeps_changing_is_checked_a_bounded_number_of_times() {
        use crate::composer_probe::admission::Refusal;
        use crate::composer_probe::planner::Boundary;
        let tick = Duration::from_millis(200);
        let horizon = Duration::from_secs(2 * 60 * 60);
        let t = Instant::now();
        // Every check's instant, with the screen showing the box on every
        // tick (`flickers`) and the check refused all the same, or never.
        let run = |flickers: bool, refuse: &dyn Fn(&mut Schedule, Instant)| {
            let mut s = Schedule::default();
            let mut asks: Vec<(Instant, bool)> = Vec::new();
            let mut at = t;
            while at < t + horizon {
                let by_itself = s.due(at, 0);
                if flickers && !by_itself {
                    s.screen_returned(at);
                }
                if s.due(at, 0) {
                    if by_itself {
                        s.surface(at);
                    } else {
                        refuse(&mut s, at);
                    }
                    asks.push((at, by_itself));
                }
                at += tick;
            }
            assert!(s.broken(), "the failures still count");
            asks
        };
        let by_themselves = |asks: &[(Instant, bool)]| -> Vec<Instant> {
            asks.iter()
                .filter(|(_, own)| *own)
                .map(|(at, _)| *at)
                .collect()
        };
        let steady = by_themselves(&run(false, &|_, _| {}));
        for (name, refuse) in [
            (
                "when scheduled",
                &(|s: &mut Schedule, at| assert!(!s.surface(at)))
                    as &dyn Fn(&mut Schedule, Instant),
            ),
            ("at the writer", &|s, at| assert!(!s.moved(at))),
            ("for the estimate", &|s, at| {
                assert!(!s.estimate(at, at + Duration::from_secs(3)));
            }),
            ("a key being written", &|s, at| {
                s.scheduling_refused(Refusal::HumanTicket, at);
            }),
            ("a key sequence half written", &|s, at| {
                s.scheduling_refused(Refusal::OffGround(Boundary::Inside), at);
            }),
            ("taken back at the writer", &|s, at| s.refused(at)),
        ] {
            let asks = run(true, refuse);
            assert_eq!(
                by_themselves(&asks),
                steady,
                "{name}: each wait keeps its end"
            );
            assert!(
                asks.windows(2).all(|w| w[1].0 - w[0].0 >= SURFACE_RECHECK),
                "{name}: checks no closer than two seconds"
            );
            let early: Vec<usize> = asks
                .split(|(_, own)| *own)
                .map(<[_]>::len)
                .filter(|n| *n > 0)
                .collect();
            assert!(
                early.iter().all(|n| *n == EARLY_PER_PAUSE as usize),
                "{name}: {early:?}"
            );
            assert!(early.len() >= BACKOFF.len(), "{name}: {early:?}");
        }
    }

    /// Scenario: Refuse a schedule's attempts for the query-wait estimate alone, the estimate moving later each time, as after a few quick resizes of a Codex pane. The first three make the next attempt due exactly when the estimate it was refused for runs out, never sooner than the refusal itself, count no failure and leave the card saying the box can't be checked; the fourth counts one failure with the first backoff step, or with the estimate when that is further off. A failure of another kind clears the run, and so does a read, which also stops the card saying the box can't be checked (#2129).
    #[spec("inbox/probe/104")]
    #[test]
    fn probe_104_estimate_refusals_wait_for_the_estimate_and_count_every_fourth() {
        assert_eq!(ESTIMATE_PER_FAILURE, 4);
        let ms = Duration::from_millis;
        let t = Instant::now();
        let mut s = Schedule::default();
        let mut at = t;
        for n in 1..ESTIMATE_PER_FAILURE {
            let until = at + ms(4500);
            assert!(!s.estimate(at, until), "refusal {n} counts nothing");
            assert_eq!(s.failures(), 0, "refusal {n}");
            assert!(s.failing(), "refusal {n}: the card holds");
            assert!(!s.due(until - ms(1), 0), "refusal {n}: not before");
            assert!(s.due(until, 0), "refusal {n}: due when it runs out");
            at = until;
        }
        assert!(s.estimate(at, at + ms(4500)), "the fourth in a row counts");
        assert_eq!(s.failures(), 1);
        assert!(!s.due(at + BACKOFF[0] - ms(1), 0));
        assert!(s.due(at + BACKOFF[0], 0));

        // The counted one waits for an estimate further off than its step
        // (Codex's can run 120.5 s ahead), not only the step.
        let mut s = Schedule::default();
        for _ in 1..ESTIMATE_PER_FAILURE {
            s.estimate(t, t);
        }
        let far = t + Duration::from_secs(120) + ms(500);
        assert!(s.estimate(t, far), "the fourth in a row counts");
        assert_eq!(s.failures(), 1);
        assert!(!s.due(t + BACKOFF[0], 0), "not at the step alone");
        assert!(!s.due(far - ms(1), 0));
        assert!(s.due(far, 0), "due when the estimate runs out");

        // An estimate already behind the refusal is due at the refusal.
        let mut s = Schedule::default();
        assert!(!s.estimate(t + ms(10), t));
        assert!(!s.due(t + ms(9), 0));
        assert!(s.due(t + ms(10), 0));

        // A failure of another kind clears the run.
        let mut s = Schedule::default();
        for _ in 1..ESTIMATE_PER_FAILURE {
            s.estimate(t, t);
        }
        s.failed(t);
        assert!(!s.estimate(t, t), "the run started again");
        assert_eq!(s.failures(), 1, "and keeps the failures");

        // A read clears it, and the card with it.
        let mut s = Schedule::default();
        s.estimate(t, t + ms(100));
        s.non_empty(t, 3);
        assert!(!s.failing(), "a non-empty read: the card says a draft");
        for _ in 1..ESTIMATE_PER_FAILURE {
            assert!(!s.estimate(t, t), "the run started again after the read");
        }
        s.empty();
        assert!(!s.failing());
        assert_eq!(s, Schedule::default());
    }

    /// Q105b.2: the e2e clock offset moves only the pending wait, `Until`
    /// and `Epoch` alike, by exactly what it is given; the failures,
    /// `broken`, an epoch wait's epoch and the other waits stay as they are.
    #[test]
    fn advance_moves_only_the_pending_wait() {
        let t = Instant::now();
        let ms = Duration::from_millis;

        let mut s = Schedule::default();
        s.failed(t);
        assert!(!s.due(t, 0));
        s.advance(BACKOFF[0] - ms(1));
        assert!(!s.due(t, 0), "a millisecond short of the backoff");
        assert_eq!((s.failures(), s.broken()), (1, false));
        s.advance(ms(1));
        assert!(s.due(t, 0), "the whole backoff");
        assert_eq!(s.wait, Wait::Until(t));

        let mut broken = Schedule::default();
        for _ in 0..BROKEN_AFTER {
            broken.failed(t);
        }
        broken.advance(BACKOFF_LAST);
        assert!(broken.due(t, 0));
        assert_eq!((broken.failures(), broken.broken()), (BROKEN_AFTER, true));

        let mut epoch = Schedule::default();
        epoch.non_empty(t, 5);
        epoch.advance(NON_EMPTY_RECHECK - ms(1));
        assert!(!epoch.due(t, 5), "same epoch, a millisecond short");
        assert!(epoch.due(t, 6), "the epoch moving still ends it");
        epoch.advance(ms(1));
        assert!(epoch.due(t, 5));
        assert_eq!(epoch.wait, Wait::Epoch { from: 5, until: t });

        for wait in [Wait::None, Wait::Never] {
            let mut other = Schedule {
                wait,
                failures: 2,
                broken: false,
                moved: 0,
                surface: 0,
                estimate: 0,
            };
            other.advance(BACKOFF_LAST);
            assert_eq!(other.wait, wait, "{wait:?} is no pending instant");
            assert_eq!(other.failures(), 2);
        }

        let mut far = Schedule::default();
        far.failed(t);
        far.advance(Duration::MAX);
        assert!(
            far.due(Instant::now(), 0),
            "an offset past the clock is now"
        );
    }
}
