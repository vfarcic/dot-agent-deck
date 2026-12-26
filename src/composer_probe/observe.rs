//! PRD #1666 part 3 (Q35-14b; core §2.3–§2.4, §2.6 and §5.4, R5 §3.3,
//! amendments 1–6 of Q35-core): the daemon's side of an installed
//! generation's editor helper. What its helper reports and what the daemon
//! sees of it become the generation's invocation records
//! ([`super::record`]), and a liability the deck publishes on the arm page
//! is consumed only through them.
//!
//! **The channels.** A helper is seen four ways, each attested by the
//! daemon's own reads ([`super::attest`]), never by what the helper says:
//! - **IPC**, on the hook socket: a helper asks the hook capabilities on its
//!   connection, and only an installed generation's helper copy, named by
//!   the connection's `SO_PEERPIDFD`, is told the daemon serves
//!   `composer_invocation` ([`Observer::connect`]). Where the socket gives no
//!   peer pidfd the capability isn't advertised, so the IPC path gives no
//!   authority (Q81) and the helper's failed exchange leaves the marker. The
//!   invocation is attested before it is answered ([`Observer::invocation`]).
//! - **Markers** in `inv/<G>/`, read and renamed `.seen` once applied (core
//!   §2.3's handshake).
//! - **The child scan**: every [`SCAN_PERIOD`] while a liability is
//!   published, and once when the agent's output turns bracketed paste off
//!   (`?2004l`, which an agent writes as it runs its editor), the helper
//!   copies that are `A`'s own children. A sighting carries no decision,
//!   claim or numbers ([`scan_observation`]): `Records::observe` refuses
//!   none of those on a scan, so this adapter is what keeps them out. A
//!   helper copy whose argv isn't published yet, one still inside its
//!   `execve(2)`, is left to a later pass rather than attributed.
//! - **The exit**, by the pidfd each record's helper is held by.
//!
//! **Settlement** is the records' (core §2.4). An `Armed` decision consumes
//! one liability only with the daemon's attribution `Owned`, whose pre-read
//! and post-read classes were both `Owned` with the pins live (Q35-14a's
//! revalidation, run for every channel), so a nested agent, a tool or an
//! orphan never spends `A`'s arm. Every non-`Armed` invocation moves the
//! input epoch as an external edit before it is answered (producer 1 of
//! `ExternalEdit`, PR U3-11). An `Owned` invocation whose export can't be
//! read is answered `Unreadable`, never `Empty`, and still consumes: the
//! decision and the attribution are what consume, the read is only what the
//! helper reports to its agent.
//!
//! **The drain** (core §2.4, AU7 §2, Q84). A record whose exit is observed
//! is settled by its exit only once its decision evidence is drained: every
//! composer connection of its helper has finished, and its markers have been
//! read again completely. A connection is registered when its capability
//! question is answered, which is before a helper can send a decision on it,
//! so a decision on IPC is always on a registered connection. When the exit
//! is observed each of the helper's connections is told ([`Departure`]),
//! whether or not the helper has a record (Q85); its reader applies what it
//! reads, and ends the connection at its end or at its read deadline,
//! [`READ_DEADLINE`] after the exit in total, however many lines arrive
//! meanwhile from whatever process still holds the helper's descriptor
//! (Q85), so a line read before then is applied before the drain, and the
//! connection's slot comes back. A connection that ends holding a partial
//! line, or with bytes still pending at its deadline, or on a line or a
//! report it refused or couldn't parse, left evidence unread ([`read_line`]):
//! its record, one made after the loss included, never settles clean, only
//! uncertain. That mark is kept while the helper lives (Q87), within
//! [`LOST_PER_GENERATION`] and [`LOST_TOTAL`]; a loss past them settles every
//! record of its generation uncertain instead. A marker read that overflows or fails is no drain: nothing
//! settles, and no marker is taken as deleted. Until both hold the drain is
//! rescheduled; after [`DRAIN_RETRIES`] passes (a count, not a time) it
//! gives up to the uncertain outcome
//! (`NotConsumed(Unproven)` for an open record, no fallback pop), never to
//! the clean one, and keeps its record and markers. A decision that arrives
//! after the exit drained is logged and changes nothing: the helper is told
//! the settled outcome (core §2.4's table). Work is bounded per
//! generation and in total ([`Pool`]): composer connections open at once,
//! the bytes of the one report read after an invocation, attestations at
//! once and per pass, marker names read per pass, and lost-connection marks
//! kept. Past a bound a scan or a marker waits for the next pass; a
//! connection gets no capability; a loss with no mark left latches the
//! generation's overflow; an attestation not run is an identity refusal
//! (`record_refused`, with the request's claim on IPC and none for a scan, an
//! unread connection or a marker).
//!
//! **The kill** (core §5.4, P-E2, Q84). A record whose helper declared
//! `Armed` and is still alive [`E2_AFTER`] after the first `Armed`
//! observation of it is killed through its pidfd, only when that pidfd was
//! pinned for a helper the daemon attested as this instance's helper copy
//! (its connection's peer pidfd, or a child scan with its start ticks) and
//! the process still runs that copy. A marker's name never makes a process
//! one E2 signals. The clock starts at the first observation of `Armed` and
//! a duplicate doesn't move it ([`e2_due`]). A helper stopped before its arm
//! load, or on an editor path, is never killed.
//!
//! **Permission** (plan §1.2, Q84). A generation is armable once its header
//! latched a release, its agent's facts have a verified `editor_probe`, and
//! `A` is bound; then `gen-G` is written. A direct Claude's `A` comes from the
//! deck's own launch record ([`bound_agent`]): the PTY child the deck
//! spawned, or the one child of the deck's own `sh -c`, running the agent's
//! executable with the argv the launch gives it, or, for a launch through a
//! deck's telemetry shim, with the argv the shim gives it. Every other installed
//! class's `A` (a direct Codex below the deck's wrapper, a launcher's agent,
//! an undeclared wrapper's once its own hooks named its agent) is the native
//! agent the shared discovery finds below the PTY child and validates
//! against the executable pinned at spawn ([`super::discovery`], Q35-22); an
//! undeclared wrapper's `kind-G` is written with its `gen-G`. One
//! settler at a time ([`SettleClaim`]) computes it, and only a settlement
//! that moves it out of `Pending` publishes `A` with it, so `gen-G` is
//! written once. In production, installation rolls out to the classes in
//! [`super::install::INSTALL_ROLLOUT`] (a direct Claude Code since the Claude
//! activation; a direct or launched Codex since the Codex activation).
//!
//! **Lock order.** No lock is held while a file is read or written:
//! ```text
//! registry (R4) ─ clone Arc<Observer>, released ─┐
//! hook task │ observer thread │ attach handler ──┴─> attest, bind, /proc and
//!                                                     inv/G reads, marker renames
//!                                                     and deletion, gen-G write
//!                                                     (no lock)
//!                                                     └─> seam (Mutex) ─> input (R6)
//!                                                                  └─> arm page stores
//! settle claim (a leaf flag, held across bind and the gen-G write, no lock;
//!               a probe request's settlement waits on it, Q116b) ─> seam
//! keymap re-read (A-20d-1a): input (R6, which parked reads, released) ; keymap
//!                files read (no lock) ; input (R6, settle them)
//! parked read's wake: under R6 ─> Bell (atomics, unpark)
//! early release to a pinned editor (A-20d-6): under R6 ─> poll of the
//!                editor's pidfd (held, zero timeout, no lock)
//! output lock (bus) ─> Bell (atomics, unpark)
//! observer exit observed ─> Departure (once-set instant, notify) ─> hook task's read deadline
//! retirement: R4 ─> R6 (retire_taking_first_stop); Observer::stop (atomics)
//! ```
//! The seam lock isn't ranked; nothing takes it under R4, R6 or the output
//! lock. Under it are the input lock's leaf steps, memory stores to the arm
//! page, and two kinds of system call on descriptors already held: `poll` of
//! each pidfd it keeps for a helper's exit (a record's pin, a connected
//! helper's, one a connection that lost bytes left, Q85), each helper's one hold
//! shared by its connections, its watches and its pin (Q87), and the `close` of
//! a hold whose last holder goes. No path is opened, read, renamed,
//! unlinked or written under it.
//! Retirement: the pane's successor retires the input (records and scope
//! dropped, M-FIRST taken in the same section) and stops the observer; the
//! observer's thread holds it weakly and ends at its next wake, and the arm
//! page is unmapped when the record goes.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::Permission;
use super::admission::{Outside, Refusal as AdmissionRefusal};
use super::epoch::GenerationInput;
use super::record::{
    self, Attribution, Channel, Claim, Decision, Observation, RecordKey, Recorded, Refusal, Report,
    Settlement, Tree,
};
use crate::event::{
    ComposerClaim, ComposerDecision, ComposerInvocationRequest, ComposerOutcome, EditorReport,
    EditorTree, ExportRead,
};

/// The child scan's period while a liability is published (R5 §3.3).
pub const SCAN_PERIOD: Duration = Duration::from_millis(50);

/// How often an idle generation's markers are read.
pub const IDLE_SWEEP: Duration = Duration::from_secs(1);

/// How long after a helper's exit its open connections may still deliver
/// (core §2.4): a connection with nothing pending once it passes has said
/// nothing more.
pub const READ_DEADLINE: Duration = Duration::from_millis(100);

/// How many passes an exited record's drain is rescheduled while its
/// decision evidence isn't all read (a connection not finished, a marker
/// read that overflowed or failed) before it gives up to the uncertain
/// outcome (Q84). A count of passes, not a time: a pass waits at most
/// [`SCAN_PERIOD`] while a liability is published, so 100 passes take about
/// 5 s when nothing wakes them, but a bell wakes a pass early and slow work
/// delays one, so the give-up can come sooner or later than that. It is an
/// availability allowance, not a safety bound: giving up consumes nothing.
pub const DRAIN_RETRIES: u32 = 100;

/// How long an `Armed` helper may live after its decision was first seen
/// (core §5.4).
pub const E2_AFTER: Duration = Duration::from_secs(5);

/// Composer connections open at once, per generation and in total.
pub const CONNECTIONS_PER_GENERATION: u32 = 8;
pub const CONNECTIONS_TOTAL: u32 = 64;

/// Helpers kept as having lost a connection's bytes (Q87), per generation
/// and in total: each holds its helper's pidfd until the mark may go. One
/// more than a pool allows latches its generation's loss overflow instead,
/// and every record of that generation then drains only uncertain.
pub const LOST_PER_GENERATION: u32 = 8;
pub const LOST_TOTAL: u32 = 64;

/// The most bytes of the report line read after an invocation.
pub const REPORT_BYTES: usize = 4 << 10;

/// Attestations per generation per pass, and at once in total.
pub const ATTESTATIONS_PER_PASS: u32 = 16;
pub const ATTESTATIONS_TOTAL: u32 = 8;

/// Marker names read per generation per pass (core §2.6).
pub const MARKER_NAMES_PER_PASS: usize = 256;

/// How long the control verb waits for a pending permission to settle.
pub const CONTROL_PERMISSION_WAIT: Duration = Duration::from_secs(2);

/// How long a probe request's settlement waits for a settlement of the same
/// generation already in flight (Q116b) before it gives up and reads what
/// stands. A settlement is `/proc` reads, one small file write and the
/// keymap check, milliseconds even on a loaded runner; the bound only keeps
/// a stuck one from holding the request, which runs on a blocking thread
/// and keeps the doorbell quiet for its generation while it is outstanding.
pub const SETTLE_WAIT: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// Budgets.
// ---------------------------------------------------------------------------

/// A bounded count of something held at once.
#[derive(Debug)]
pub struct Pool {
    max: u32,
    used: AtomicU32,
}

impl Pool {
    pub const fn new(max: u32) -> Self {
        Self {
            max,
            used: AtomicU32::new(0),
        }
    }

    /// One more, unless the pool is full.
    pub fn take(&self) -> bool {
        self.used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                (used < self.max).then_some(used + 1)
            })
            .is_ok()
    }

    /// Give one back. Never below zero.
    pub fn give(&self) {
        let _ = self
            .used
            .try_update(Ordering::AcqRel, Ordering::Acquire, |used| {
                used.checked_sub(1)
            });
    }

    pub fn used(&self) -> u32 {
        self.used.load(Ordering::Acquire)
    }
}

/// One unit of a generation's pool and of the total, given back when
/// dropped.
#[derive(Debug)]
pub struct Slot {
    generation: Arc<Pool>,
    total: &'static Pool,
}

impl Slot {
    /// A unit of both, or none: a full total gives back the generation's.
    pub fn take(generation: &Arc<Pool>, total: &'static Pool) -> Option<Slot> {
        if !generation.take() {
            return None;
        }
        if !total.take() {
            generation.give();
            return None;
        }
        Some(Slot {
            generation: Arc::clone(generation),
            total,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.generation.give();
        self.total.give();
    }
}

/// Composer connections open in the daemon.
pub static CONNECTIONS: Pool = Pool::new(CONNECTIONS_TOTAL);

/// Lost-connection marks kept in the daemon (Q87).
pub static LOST: Pool = Pool::new(LOST_TOTAL);

/// Attestations running in the daemon.
pub static ATTESTATIONS: Pool = Pool::new(ATTESTATIONS_TOTAL);

// ---------------------------------------------------------------------------
// The pure parts.
// ---------------------------------------------------------------------------

/// The record's decision for a request's.
pub fn decision(decision: ComposerDecision) -> Decision {
    match decision {
        ComposerDecision::Armed => Decision::Armed,
        ComposerDecision::Unarmed => Decision::Unarmed,
        ComposerDecision::Tool => Decision::Tool,
        ComposerDecision::Unknown => Decision::Unknown,
    }
}

/// The record's claim for a request's.
pub fn claim(claim: ComposerClaim) -> Claim {
    match claim {
        ComposerClaim::Owned => Claim::Owned,
        ComposerClaim::Tool => Claim::Tool,
        ComposerClaim::Unknown => Claim::Unknown,
    }
}

/// The record's report for a helper's.
pub fn report(report: EditorReport) -> Report {
    match report {
        EditorReport::EditorDone { tree } => Report::Done(match tree {
            EditorTree::Clean => Tree::Clean,
            EditorTree::Survivors => Tree::Survivors,
            EditorTree::Unknown => Tree::Unknown,
        }),
        EditorReport::SpawnFailed { errno } => Report::SpawnFailed { errno },
        EditorReport::Unknown => Report::Unrecognised,
    }
}

/// What the helper is told (core §2.4's last column): `Mine` only for the
/// record's consumption, with the daemon's own read, `Unreadable` when it
/// has none; the user's editor for every editor-bearing decision; otherwise
/// `Uncertain`, which consumes nothing and opens no editor.
pub fn outcome(
    decision: Decision,
    recorded: Result<Recorded, Refusal>,
    read: Option<ExportRead>,
) -> ComposerOutcome {
    match decision {
        Decision::Armed => match recorded {
            Ok(Recorded::Kept {
                settlement: Settlement::Consumed,
                ..
            }) => ComposerOutcome::Mine {
                read: read.unwrap_or(ExportRead::Unreadable),
            },
            _ => ComposerOutcome::Uncertain,
        },
        Decision::Unarmed | Decision::Tool => ComposerOutcome::Unarmed,
        Decision::Unknown => ComposerOutcome::Uncertain,
    }
}

/// A scan's observation of helper `key` (R5 §3.3): the daemon's own
/// attribution and the helper's birth floor, and no decision, claim or
/// numbers, which only the helper's channels carry.
pub fn scan_observation(
    generation: u64,
    key: RecordKey,
    attribution: Attribution,
    birth_floor: Instant,
) -> Observation {
    Observation {
        generation,
        key,
        channel: Channel::Scan,
        attribution,
        claim: None,
        decision: None,
        seg_seen: None,
        native_seen: None,
        birth_floor,
    }
}

/// A marker's observation: its decision and numbers, and no claim, which
/// only a request carries.
pub fn marker_observation(
    generation: u64,
    marker: &record::Marker,
    attribution: Attribution,
    birth_floor: Instant,
) -> Observation {
    Observation {
        generation,
        key: marker.key,
        channel: Channel::Marker,
        attribution,
        claim: None,
        decision: Some(marker.decision),
        seg_seen: marker.seen.map(|(seg, _)| seg),
        native_seen: marker.seen.map(|(_, native)| native),
        birth_floor,
    }
}

/// Whether record `r`'s helper is due E2's kill at `now` (core §5.4, P-E2):
/// it declared `Armed`, and [`E2_AFTER`] has passed since that decision was
/// first observed. Its exit not yet observed is the caller's to check.
pub fn e2_due(r: &record::Record, now: Instant) -> bool {
    r.decision == Some(Decision::Armed)
        && r.exit_observed.is_none()
        && r.first_armed_seen
            .is_some_and(|first| now.saturating_duration_since(first) >= E2_AFTER)
}

/// What a pass does with an exited record's drain (core §2.4, Q84).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainStep {
    /// Its evidence is all read: settle by the exit.
    Settle,
    /// Reschedule: nothing settles.
    Wait,
    /// Evidence that will never be read (a connection ended with it unread),
    /// or the retries spent with evidence still unread: the uncertain
    /// outcome ([`super::record::Records::drained_uncertain`]), never the
    /// clean one.
    GiveUp,
}

/// The drain's step for an exited record (core §2.4, Q84, Q85): `open`, its
/// helper's composer connections not finished yet (one finishes at its end,
/// or at its read deadline, [`READ_DEADLINE`] after its helper's exit was
/// observed, after the lines it read before then were applied);
/// `markers_read`, whether this pass read the record's markers completely
/// (no overflow, no error, every one applied within the budget); `unread`,
/// whether a finished connection ended with bytes it didn't read (a partial
/// line, bytes still pending at its deadline, a line it refused); `retries`,
/// the passes already rescheduled. No timer settles an open connection:
/// only its finishing does, or the retries running out to the uncertain
/// outcome. Evidence a connection left unread is never read later, so once
/// nothing else is outstanding the record gives up at once.
pub fn drain_step(open: u32, markers_read: bool, unread: bool, retries: u32) -> DrainStep {
    if open == 0 && markers_read {
        if unread {
            DrainStep::GiveUp
        } else {
            DrainStep::Settle
        }
    } else if retries >= DRAIN_RETRIES {
        DrainStep::GiveUp
    } else {
        DrainStep::Wait
    }
}

/// A composer connection's view of its helper's exit (core §2.4): the
/// observer marks it when it observes the exit, and the connection's reader
/// then reads for [`READ_DEADLINE`] more, in total (Q85): the deadline is
/// anchored at the first mark, so nothing the peer sends renews it. Marking
/// takes no lock and wakes every waiter. Its clock is tokio's, which is the
/// system's monotonic clock outside a runtime whose clock a test paused.
#[derive(Debug, Default)]
pub struct Departure {
    at: OnceLock<tokio::time::Instant>,
    notify: tokio::sync::Notify,
}

impl Departure {
    /// The helper's exit was observed. A second mark moves nothing.
    pub fn depart(&self) {
        self.at.get_or_init(tokio::time::Instant::now);
        self.notify.notify_waiters();
    }

    pub fn departed(&self) -> bool {
        self.at.get().is_some()
    }

    /// When the reading ends: [`READ_DEADLINE`] after the first mark.
    pub fn deadline(&self) -> Option<tokio::time::Instant> {
        self.at.get().map(|at| *at + READ_DEADLINE)
    }

    /// Whether the read deadline has passed.
    pub fn expired(&self) -> bool {
        self.deadline()
            .is_some_and(|end| tokio::time::Instant::now() >= end)
    }

    /// Resolves once [`Departure::depart`] has been called, before or after
    /// this.
    pub async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.departed() {
                return;
            }
            notified.await;
        }
    }

    /// Resolves at [`Departure::deadline`]: the same instant for every call,
    /// however many lines were read since the mark.
    pub async fn read_deadline(&self) {
        self.wait().await;
        if let Some(end) = self.deadline() {
            tokio::time::sleep_until(end).await;
        }
    }
}

/// The next line on a composer connection whose helper's exit `departure`
/// marks (core §2.4, Q85), or `None` once the connection is to end. `line`
/// is the connection's accumulator, kept by the caller across calls. A read
/// races the read deadline and the deadline wins a tie, so a peer that keeps
/// sending can't extend it: a call made after the deadline reads nothing,
/// and one made before it ends at the deadline itself, however recently the
/// last line came. At the deadline a partial line in `line`, or bytes still
/// to read by `pending`, call `lose`. A line returned before the deadline is
/// the caller's to apply.
pub async fn read_before<R>(
    departure: &Departure,
    line: &mut crate::bounded_read::CappedLine,
    reader: &mut tokio::io::BufReader<R>,
    max_bytes: usize,
    pending: impl FnOnce(&tokio::io::BufReader<R>) -> bool,
    lose: impl FnOnce(),
) -> Option<Result<Option<String>, crate::bounded_read::CappedLineError>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    if !departure.expired() {
        tokio::select! {
            biased;
            () = departure.read_deadline() => {}
            read = line.read(reader, max_bytes) => return Some(read),
        }
    }
    if line.partial() || pending(reader) {
        lose();
    }
    None
}

/// The one settler of a generation's permission at a time (Q84): the
/// observer's pass and the control verb both settle it, and whichever takes
/// this claim first computes, writes `gen-G` and publishes; the other
/// returns, and finds the permission settled or settles it later itself. A
/// probe request's settlement waits for the holder instead ([`Self::claim_by`],
/// Q116b), so what it reads after it is what that settlement published.
///
/// The flag is behind a leaf mutex taken only to read or flip it, never
/// held across a settlement or under another lock; a waiter waits on the
/// condition variable, which releases it.
#[derive(Debug, Default)]
pub struct SettleClaim {
    held: std::sync::Mutex<bool>,
    released: std::sync::Condvar,
}

/// A held [`SettleClaim`], released when dropped.
#[derive(Debug)]
pub struct Settling<'a> {
    claim: &'a SettleClaim,
}

impl SettleClaim {
    fn held(&self) -> std::sync::MutexGuard<'_, bool> {
        self.held
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The claim, unless another settler holds it.
    pub fn claim(&self) -> Option<Settling<'_>> {
        let mut held = self.held();
        if *held {
            return None;
        }
        *held = true;
        Some(Settling { claim: self })
    }

    /// The claim once no other settler holds it, waiting for the holder to
    /// let go until `deadline` at the latest (Q116b): `None` if it is still
    /// held then. Blocks: call it from a thread that may wait, holding no
    /// lock.
    pub fn claim_by(&self, deadline: Instant) -> Option<Settling<'_>> {
        let mut held = self.held();
        while *held {
            let left = deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())?;
            held = self
                .released
                .wait_timeout(held, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        *held = true;
        Some(Settling { claim: self })
    }
}

impl Drop for Settling<'_> {
    fn drop(&mut self) {
        *self.claim.held() = false;
        self.claim.released.notify_all();
    }
}

/// The argv a POSIX shell's `-c` gives the simple command `line`, or `None`
/// when the shell would expand, redirect or run anything else in it (Q84's
/// launch provenance): blanks separate words, single quotes keep everything,
/// double quotes keep everything but `$`, `` ` `` and `\` (refused), and an
/// unquoted `\` keeps the next character. Any unquoted expansion, glob,
/// control or comment character, a leading assignment, a line break or an
/// unterminated quote refuses.
pub fn shell_words(line: &str) -> Option<Vec<String>> {
    const SPECIAL: &[char] = &[
        '$', '`', ';', '&', '|', '(', ')', '<', '>', '*', '?', '[', '{', '}', '~', '#', '\n', '\r',
        '!',
    ];
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' => return None,
                        c => word.push(c),
                    }
                }
            }
            '\\' => {
                started = true;
                match chars.next()? {
                    '\n' => return None,
                    c => word.push(c),
                }
            }
            '=' if words.is_empty() => return None,
            c if SPECIAL.contains(&c) => return None,
            c => {
                started = true;
                word.push(c);
            }
        }
    }
    if started {
        words.push(word);
    }
    (!words.is_empty()).then_some(words)
}

/// What binding reads of one process: its executable's `(dev, ino)` and its
/// argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcFacts {
    pub exe: super::classifier::FileId,
    pub argv: Vec<std::ffi::OsString>,
}

/// Which process [`bound_agent`] binds as `A`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    /// The PTY child itself.
    Pty,
    /// The PTY child's one child, by pid.
    Child(u32),
}

/// What a launch's program word runs ([`bound_agent`]'s `resolve`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// The executable that runs in the end.
    pub exe: super::classifier::FileId,
    /// Set when the word names a deck's telemetry shim, which runs that
    /// executable in its place.
    pub shimmed: Option<Shimmed>,
}

impl From<super::classifier::FileId> for Program {
    fn from(exe: super::classifier::FileId) -> Self {
        Program { exe, shimmed: None }
    }
}

/// How a deck's telemetry shim (`crate::telemetry::shim`) runs a program in
/// its place (issue #2915).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shimmed {
    /// The program's name.
    pub name: &'static str,
    /// The program's path as a shim whose deck is gone finds it: the `PATH`
    /// entry as written, `/`, the name.
    pub found: std::ffi::OsString,
    /// The requests in the spawn's environment.
    #[cfg(unix)]
    pub requests: crate::telemetry::shim::LaunchRequests,
}

impl Program {
    /// The argvs the process has for a launch with the argv `launched`:
    /// that one, or, through a shim, the ones a shim gives it. A shim names
    /// the program by its bare name and puts the request's own arguments in
    /// front when it applies one; a shim whose deck is gone names it by the
    /// path it found, adds nothing, and runs nothing while there is a
    /// request.
    fn argvs(&self, launched: &[std::ffi::OsString]) -> Vec<Vec<std::ffi::OsString>> {
        let Some(shimmed) = &self.shimmed else {
            return vec![launched.to_vec()];
        };
        let args = launched.get(1..).unwrap_or_default();
        let argv = |word: &std::ffi::OsStr, added: Vec<std::ffi::OsString>| {
            std::iter::once(word.to_os_string())
                .chain(added)
                .chain(args.iter().cloned())
                .collect::<Vec<_>>()
        };
        let name = std::ffi::OsStr::new(shimmed.name);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut argvs = vec![argv(name, Vec::new())];
        #[cfg(unix)]
        {
            if !shimmed.requests.any() {
                argvs.push(argv(&shimmed.found, Vec::new()));
            }
            argvs.extend(
                shimmed
                    .requests
                    .args(shimmed.name, args)
                    .map(|added| argv(name, added)),
            );
        }
        argvs
    }
}

/// Whether `program`'s basename is a shell's ([`super::install::SHELLS`]).
fn is_shell(program: &std::ffi::OsStr) -> bool {
    std::path::Path::new(program)
        .file_name()
        .is_some_and(|name| super::install::SHELLS.iter().any(|shell| name == *shell))
}

/// `A` for a direct Claude from the deck's own launch record (Q84): `launch`
/// is the argv the deck executed as the PTY child, `pty` that process now
/// (the caller has pinned it by the pid and start ticks the deck spawned),
/// `children` its children, and `resolve` what a program word runs, as the
/// agent's `PATH` finds it: an executable, behind a deck's telemetry shim or
/// not.
///
/// The agent's argv is `launch` itself, or, when `launch` is the deck's
/// shell running one line (`<shell> -c <line>`), the words the shell gives
/// that line ([`shell_words`]); a program that is itself a shell binds
/// nothing. The PTY child is `A` when it runs that program's executable with
/// exactly that argv (the deck executed it, or its shell `exec`ed it), or,
/// when the word names a deck's shim, with exactly an argv the shim gives it
/// ([`Program::argvs`], issue #2915). Its
/// one child is `A` only when the PTY child is still the deck's shell, its
/// executable and argv the launch's, and that child runs the program with
/// the argv. Anything else, a user's launcher script among it (its process
/// runs an interpreter, not the program's own executable), binds nothing
/// here: a launcher's `A` is discovered below it ([`super::discovery`]).
pub fn bound_agent<P: Into<Program>>(
    launch: &[std::ffi::OsString],
    pty: &ProcFacts,
    children: &[(u32, ProcFacts)],
    resolve: impl Fn(&std::ffi::OsStr) -> Option<P>,
) -> Option<Bound> {
    let first = launch.first()?;
    let shell_line = match launch {
        [shell, flag, line] if is_shell(shell) && flag == "-c" => Some(line.to_str()?),
        _ => None,
    };
    let launched: Vec<std::ffi::OsString> = match shell_line {
        Some(line) => shell_words(line)?.into_iter().map(Into::into).collect(),
        None => launch.to_vec(),
    };
    let word = launched.first()?;
    if is_shell(word) {
        return None;
    }
    let program: Program = resolve(word)?.into();
    let argvs = program.argvs(&launched);
    let runs_agent = |p: &ProcFacts| p.exe == program.exe && argvs.contains(&p.argv);
    if runs_agent(pty) {
        return Some(Bound::Pty);
    }
    if shell_line.is_some()
        && resolve(first).map(Into::into) == Some(Program::from(pty.exe))
        && pty.argv == launch
        && let [(pid, child)] = children
        && runs_agent(child)
    {
        return Some(Bound::Child(*pid));
    }
    None
}

/// A start in clock ticks since boot as an [`Instant`] at or before the
/// process's birth: `now` read first, then `boot_now_ns`, the boot clock, so
/// the floor errs early. `None` when it can't be represented.
pub fn birth_floor(
    start_ticks: u64,
    ticks_per_sec: u64,
    now: Instant,
    boot_now_ns: u64,
) -> Option<Instant> {
    let floor = record::birth_floor_ns(start_ticks, ticks_per_sec)?;
    let back = boot_now_ns.checked_sub(floor)?;
    now.checked_sub(Duration::from_nanos(back))
}

/// The daemon's attestation of one helper, as a record takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    pub key: RecordKey,
    pub birth_floor: Instant,
    pub attribution: Attribution,
    /// The daemon's read of the export, for an `Owned` helper.
    pub read: Option<ExportRead>,
}

/// The e2e control verb's operation (OQ10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlOp {
    Publish,
    Withdraw,
}

/// What a control operation does to the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlStep {
    Raise,
    Lower,
    Unchanged,
}

/// The control verb's one test liability per generation (PA2 U3-05): at
/// most one outstanding, publish while published and withdraw while
/// withdrawn are no-ops, and it keeps no history. It is outstanding while it
/// was published and the count is above zero; a consumption takes it, since
/// a liability counts as any other and nothing else publishes one in a
/// build that has the verb.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestLiability {
    published: bool,
}

impl TestLiability {
    /// The step for `op` with the count at `count`.
    pub fn step(&mut self, op: ControlOp, count: u32) -> ControlStep {
        let outstanding = self.published && count > 0;
        match op {
            ControlOp::Publish if outstanding => ControlStep::Unchanged,
            ControlOp::Publish => {
                self.published = true;
                ControlStep::Raise
            }
            ControlOp::Withdraw => {
                self.published = false;
                if outstanding {
                    ControlStep::Lower
                } else {
                    ControlStep::Unchanged
                }
            }
        }
    }
}

/// Why a control operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlRefusal {
    /// It named another generation than the one it was addressed to.
    Generation,
    /// The generation may not be armed.
    Permission(Permission),
    /// The records refused the step (retired, or the count can't move).
    Records(Refusal),
}

/// The page a [`Seam`] publishes to.
pub trait Page {
    /// Publish `count`, leaving the segment and native numbers as the page
    /// last held them.
    fn publish(&mut self, count: u32);

    /// Publish `count` with `seg_seq`, the probe's segment number, in one
    /// publication (Q35-19, R5 §4.2): the helper reads both in the same
    /// seqlock. A page with no segment word keeps only the count. The arm
    /// calls it under the generation's input lock
    /// ([`super::epoch::GenerationInput::arm_probe`]), so it must take no
    /// lock and do no I/O.
    fn publish_probe(&mut self, count: u32, seg_seq: u64) {
        let _ = seg_seq;
        self.publish(count);
    }

    /// Publish `count` with `native_seq`, the last native Ctrl+G candidate
    /// the planner numbered (Q35-16, A2 §4.4). A page with no native word
    /// keeps nothing of it.
    fn publish_native(&mut self, count: u32, native_seq: u64) {
        let _ = (count, native_seq);
    }
}

/// One generation's state that changes the count, under the seam lock: the
/// records (through the input lock), the arm page and the control verb's
/// liability. Every step that can move the count publishes what the records
/// hold before the lock is released, so the page's count is the records'
/// between steps: a store to zero is stamped before it, one from zero after.
pub struct Seam<P> {
    generation: u64,
    input: Arc<GenerationInput>,
    page: P,
    published: u32,
    /// The segment number the page shows.
    seg_seq: u64,
    test: TestLiability,
    permission: Permission,
}

impl<P: Page> Seam<P> {
    /// Generation `generation`'s seam, its records already attached to
    /// `input`.
    pub fn new(generation: u64, input: Arc<GenerationInput>, page: P) -> Self {
        Self {
            generation,
            input,
            page,
            published: 0,
            seg_seq: 0,
            test: TestLiability::default(),
            permission: Permission::Pending,
        }
    }

    pub fn input(&self) -> &Arc<GenerationInput> {
        &self.input
    }

    pub fn permission(&self) -> Permission {
        self.permission
    }

    /// Settle the permission. Once out of `Pending` it doesn't move: whether
    /// this call moved it, so only its winner publishes what goes with it.
    pub fn set_permission(&mut self, permission: Permission) -> bool {
        let moved = self.permission == Permission::Pending && permission != Permission::Pending;
        if moved {
            self.permission = permission;
        }
        moved
    }

    pub fn page(&mut self) -> &mut P {
        &mut self.page
    }

    /// Publish `native_seq`, the last number of a native Ctrl+G candidate
    /// about to be submitted (Q35-16, A2 §4.4), with the count the page
    /// already shows: the helper reads it in the same seqlock as the count.
    pub fn publish_native(&mut self, native_seq: u64) {
        self.page.publish_native(self.published, native_seq);
    }

    /// Probe admission at `now` with this seam's permission (Q35-19, A4 §4):
    /// what each of the deck's check writes asks when it is scheduled, the
    /// first probe, a scheduled retry and Claude's lapse retry alike
    /// (`outside.attempt` names which). Writes nothing.
    pub fn admits(&self, outside: &Outside, now: Instant) -> Result<(), AdmissionRefusal> {
        let outside = Outside {
            permission: self.permission,
            ..*outside
        };
        self.input.admit_probe(&outside, now)
    }

    /// **The arm increment** (Q35-19, A4 §4, A5 §1.5): admission asked again
    /// with `outside` as the writer thread reads it when it comes to the
    /// probe's job, then, only on `Ok`, `count + 1` and `seg_seq` published
    /// in one publication and the raise recorded, stamped after the store.
    /// Run under the seam lock, which every record step that can open the
    /// writer scope or leave a record incomplete holds too, so none lands
    /// between the check and the publication; a native candidate enters the
    /// hazard FIFO only from the writer thread, which is the one running
    /// this. The check, the publication and the record are one critical
    /// section of the generation's input lock ([`GenerationInput::arm_probe`]),
    /// which retirement takes as well (the Q35-19 review's U2), so a
    /// retirement lands before the arm, which then refuses, or after it.
    /// The output hook takes that lock too, so it can't change `B` or latch
    /// a `Quiet` entry between admission and the publication; what it
    /// changes after the section and before the byte could as well land
    /// just after the byte. **A refusal
    /// publishes nothing and records nothing**: every refusal, retirement's
    /// included, comes before the store. The new count.
    pub fn arm(
        &mut self,
        seg_seq: u64,
        outside: &Outside,
        now: Instant,
    ) -> Result<u32, AdmissionRefusal> {
        let outside = Outside {
            permission: self.permission,
            ..*outside
        };
        let input = Arc::clone(&self.input);
        let page = &mut self.page;
        let raised = input.arm_probe(self.generation, &outside, now, |raised| {
            page.publish_probe(raised, seg_seq);
        })?;
        self.published = raised;
        self.seg_seq = seg_seq;
        Ok(raised)
    }

    /// The take-back of an arm whose job a withdrawal won after
    /// [`Self::arm`] published it (`super::probe::start`): the liability
    /// leaves with the job, stamped before the store. The new count.
    pub fn disarm(&mut self) -> Result<u32, Refusal> {
        // A store to zero is stamped before it.
        let stamp = Instant::now();
        let lowered = self.input.liability_lower(self.generation, stamp);
        self.sync();
        lowered
    }

    /// One more liability on the page with `seg_seq`, a store from zero
    /// stamped after it, for the `e2e` build's control verb
    /// ([`Self::control`]): the same critical section as [`Self::arm`]'s,
    /// with no admission. The new count.
    fn raise(&mut self, seg_seq: u64) -> Result<u32, Refusal> {
        let input = Arc::clone(&self.input);
        let page = &mut self.page;
        let raised = input.raise_published(self.generation, |raised| {
            page.publish_probe(raised, seg_seq);
        })?;
        self.published = raised;
        self.seg_seq = seg_seq;
        Ok(raised)
    }

    /// Publish `seg_seq`, a `HumanG`'s segment number, with the count the
    /// page shows (Q35-20, core §4.5): the helper the agent runs for it reads
    /// the number in the same seqlock as the count.
    pub fn publish_segment(&mut self, seg_seq: u64) {
        self.seg_seq = seg_seq;
        self.page.publish_probe(self.published, seg_seq);
    }

    /// Publish the records' count if the page doesn't show it.
    fn sync(&mut self) {
        if let Some(count) = self.input.liability_count()
            && count != self.published
        {
            self.page.publish(count);
            self.published = count;
        }
    }

    /// The control verb (OQ10), addressed to generation `addressed`: publish
    /// or withdraw the one test liability through the same records and page
    /// a probe uses, writing no byte to the agent. The new count.
    pub fn control(&mut self, addressed: u64, op: ControlOp) -> Result<u32, ControlRefusal> {
        if addressed != self.generation {
            return Err(ControlRefusal::Generation);
        }
        if self.permission != Permission::Armable {
            return Err(ControlRefusal::Permission(self.permission));
        }
        let count = self
            .input
            .liability_count()
            .ok_or(ControlRefusal::Records(Refusal::Stale))?;
        let mut test = self.test;
        let step = test.step(op, count);
        let now = match step {
            ControlStep::Unchanged => {
                self.test = test;
                return Ok(count);
            }
            // The page keeps the segment number it shows.
            ControlStep::Raise => self.raise(self.seg_seq),
            ControlStep::Lower => {
                // A store to zero is stamped before it.
                let stamp = Instant::now();
                self.input.liability_lower(self.generation, stamp)
            }
        };
        let result = now.map_err(ControlRefusal::Records);
        self.sync();
        if result.is_ok() {
            self.test = test;
        }
        result
    }

    /// An invocation on IPC, its helper attested as `evidence` (`None`: an
    /// identity refusal), at `now`. The epoch moves for a decision that may
    /// open an editor before the outcome is returned for the reply.
    pub fn invocation(
        &mut self,
        request: &ComposerInvocationRequest,
        evidence: Option<Evidence>,
        now: Instant,
    ) -> ComposerOutcome {
        let decided = decision(request.decision);
        if request.generation != self.generation {
            return ComposerOutcome::Uncertain;
        }
        let claimed = request.claim.map(claim);
        let read = evidence.and_then(|e| e.read);
        // Q35-20 (R3 §3.4): the daemon's read of an `Armed` export, kept for
        // the epoch's settlement of the probe its record matches.
        if decided == Decision::Armed
            && let Some(e) = evidence
        {
            match read {
                Some(ExportRead::Empty) => self.input.note_read(e.key, true),
                Some(ExportRead::NonEmpty | ExportRead::Unknown) => {
                    self.input.note_read(e.key, false);
                }
                // Q151b: no read of the box, which the helper is answered as
                // `Unreadable` (`outcome`).
                Some(ExportRead::Unreadable) | None => self.input.note_unreadable(e.key),
            }
        }
        let recorded = match evidence {
            Some(e) => self.input.record_observe(
                &Observation {
                    generation: request.generation,
                    key: e.key,
                    channel: Channel::Ipc,
                    attribution: e.attribution,
                    claim: claimed,
                    decision: Some(decided),
                    seg_seen: request.seg_seen,
                    native_seen: request.native_seen,
                    birth_floor: e.birth_floor,
                },
                now,
            ),
            None => self
                .input
                .record_refused(
                    request.generation,
                    Channel::Ipc,
                    Some(decided),
                    claimed,
                    now,
                )
                .and(Err(Refusal::NoRecord)),
        };
        self.sync();
        // The record's own attribution and claim, which settle it: the first
        // a channel brought, which needn't be this invocation's.
        let kept = evidence.and_then(|e| self.input.record(e.key));
        // cxact: why an invocation's outcome is what it is (the record's
        // settlement, attribution and claim, the daemon's attribution of this
        // invocation and its read); no path or text.
        tracing::debug!(
            target: "composer_probe",
            ?decided,
            recorded = ?recorded.as_ref().map(|r| match r {
                Recorded::Kept { settlement, .. } => format!("kept {settlement:?}"),
                other => format!("{other:?}"),
            }),
            attribution = ?evidence.map(|e| e.attribution),
            record_attribution = ?kept.map(|r| r.attribution),
            record_claim = ?kept.and_then(|r| r.claim),
            ?read,
            "editor helper invocation recorded"
        );
        if decided != Decision::Armed {
            // ExternalEdit's first producer (PR U3-11): an invocation that
            // isn't the deck's may edit the box, and the epoch says so
            // before the helper is told to run its editor.
            self.input.external_edit();
        }
        outcome(decided, recorded, read)
    }

    /// Whether a decision for `key` now would come after its record's exit
    /// drained, which the records ignore (core §2.4: the helper is told the
    /// settled outcome). The caller logs it with the seam lock released, so
    /// it isn't lost silently (Q84).
    pub fn late(&self, key: RecordKey) -> bool {
        self.input.record(key).is_some_and(|r| r.drained)
    }

    /// A scan's or a marker's observation.
    pub fn observe(&mut self, obs: &Observation, now: Instant) -> Result<Recorded, Refusal> {
        let recorded = self.input.record_observe(obs, now);
        self.sync();
        recorded
    }

    /// An observation the identity refusal dropped: no record.
    pub fn refused(
        &mut self,
        channel: Channel,
        decided: Option<Decision>,
        claimed: Option<Claim>,
        now: Instant,
    ) -> Result<(), Refusal> {
        self.input
            .record_refused(self.generation, channel, decided, claimed, now)
    }

    /// A helper's report after its editor, on its connection. A `Clean`
    /// report asks the generation's reader for a drain frontier (Q35-20a),
    /// which the record learns when the reader takes it, or as missing at
    /// once where no reader takes frontiers.
    pub fn report(&mut self, key: RecordKey, got: EditorReport, now: Instant) {
        if let Ok(record::Reported::RequestFrontier) =
            self.input
                .record_report(self.generation, key, report(got), now)
        {
            self.input.request_frontier(self.generation, Some(key));
        }
    }

    /// The helper's exit observed at `at`.
    pub fn exit(&mut self, key: RecordKey, at: Instant, now: Instant) -> Result<(), Refusal> {
        self.input.record_exit(self.generation, key, at, now)
    }

    /// The exit drain, once the evidence is drained: a decisionless exit can
    /// consume, so the page follows. No invocation of the helper's is open or
    /// unread by then, so one that decided `Armed` and has no read noted was
    /// never answered.
    pub fn drained(&mut self, key: RecordKey, now: Instant) -> Result<record::Drained, Refusal> {
        self.input.note_unanswered(key);
        let drained = self.input.record_drained(self.generation, key, now);
        self.sync();
        drained
    }

    /// The exit drain given up with evidence unread: nothing consumes.
    pub fn drained_uncertain(
        &mut self,
        key: RecordKey,
        now: Instant,
    ) -> Result<record::Drained, Refusal> {
        let drained = self
            .input
            .record_drained_uncertain(self.generation, key, now);
        self.sync();
        drained
    }

    /// Delete the record if it may go, its markers deleted or not.
    pub fn prune(
        &mut self,
        key: RecordKey,
        markers_deleted: bool,
        now: Instant,
    ) -> Result<Option<record::ExitFact>, Refusal> {
        self.input
            .record_prune(self.generation, key, markers_deleted, now)
    }
}

/// What rings an observer: a header that latched, the agent's output
/// turning bracketed paste off, or activity on a channel. Ringing takes no
/// lock: the output hook rings it under the output lock.
#[derive(Debug, Default)]
pub struct Bell {
    scan: AtomicBool,
    thread: OnceLock<std::thread::Thread>,
}

impl Bell {
    /// Wake the observer.
    pub fn ring(&self) {
        if let Some(thread) = self.thread.get() {
            thread.unpark();
        }
    }

    /// Wake the observer for a child scan.
    pub fn ring_scan(&self) {
        self.scan.store(true, Ordering::Release);
        self.ring();
    }

    /// Ask for a child scan at the next pass without waking the observer
    /// now: the pass comes one [`SCAN_PERIOD`] later, so a scan that met a
    /// helper still inside its `execve(2)` looks again then rather than
    /// spinning while the exec finishes (issue #2243).
    pub fn scan_later(&self) {
        self.scan.store(true, Ordering::Release);
    }

    /// Whether a scan was asked for since the last call.
    pub fn take_scan(&self) -> bool {
        self.scan.swap(false, Ordering::AcqRel)
    }

    /// Whether a scan was asked for and no pass has taken it yet. Only the
    /// Linux observer scans.
    #[cfg(target_os = "linux")]
    fn scan_asked(&self) -> bool {
        self.scan.load(Ordering::Acquire)
    }

    /// The thread to wake.
    pub fn bind(&self, thread: std::thread::Thread) {
        let _ = self.thread.set(thread);
    }
}

/// What the observer read of one child of a helper whose decision opened the
/// user's editor (Q35-20d, the editor identity pin): its parent and start
/// ticks from a stat read through its pidfd, its executable read after that,
/// and whether that pidfd still named a live process once the executable was
/// read, so both reads are that one process's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChildFacts {
    pub ppid: u32,
    pub start: u64,
    pub exe: Option<super::classifier::FileId>,
    pub alive_after: bool,
}

/// The user's editor among `helper`'s `children` (core §4.6's
/// `HumanG/Unarmed` row), by its pinned identity: a child held by its pidfd
/// (`facts`), whose parent is the helper and which started no earlier than
/// it, running an executable other than the helper copy (`helper_id`), read
/// while its pidfd named it. That is the editor the helper forked and
/// exec'd, or a descendant of it the helper took over as subreaper: before
/// its `execve` the child runs the helper copy, and a failed `execve` exits
/// as the helper copy too. `helper_alive`, asked after every child was
/// read, says the helper's own pidfd still names a live process, so the pid
/// the children and their parent were read by was the helper's throughout:
/// a process that reused it after the helper exited can't pass its children
/// for the helper's. `None` when no child is the editor, or the helper may
/// have gone.
///
/// Of several that qualify, the earliest-started is the editor (lowest pid
/// on a tie; A-20d-6, the reva21 review's item 5). The helper is a
/// subreaper, so an orphaned descendant of the editor is re-parented to it
/// and qualifies too; it started no earlier than the editor, so while the
/// editor runs it is taken only when it started in the editor's own clock
/// tick (start times are in ticks) and has the lower pid, which a pid
/// wrap between the two forks can give it (the revb21 review's U3-2).
///
/// What it doesn't pin: which program the editor is (A-20d-6's option (a),
/// Q118b). The helper resolves the user's editor command itself, and a
/// script's process runs its interpreter, `env VAR=x vim` runs `env` first,
/// `code --wait` is a script that ends in node, and snap or flatpak shims
/// stand in front: matching the executable against the editor command
/// would refuse all of them. So the executable is told only from the
/// helper copy. **The residual this leaves:** once the editor itself has
/// exited, an adopted descendant of it still running is the earliest
/// qualifying child and is taken for the editor. It is a process the
/// user's own editor started, and what a release hands it is the person's
/// own held typing, which goes to the pane's PTY either way.
pub fn user_editor(
    helper: RecordKey,
    helper_id: super::classifier::FileId,
    children: &[u32],
    mut facts: impl FnMut(u32) -> Option<ChildFacts>,
    helper_alive: impl FnOnce() -> bool,
) -> Option<RecordKey> {
    let editor = children
        .iter()
        .filter_map(|&pid| {
            let f = facts(pid)?;
            (f.alive_after
                && f.ppid == helper.pid
                && f.start >= helper.start
                && f.exe.is_some_and(|exe| exe != helper_id))
            .then_some(RecordKey {
                pid,
                start: f.start,
            })
        })
        .min_by_key(|editor| (editor.start, editor.pid))?;
    helper_alive().then_some(editor)
}

/// The slot an agent's output hook reads its observer's bell from: set once,
/// when an installed generation's observer starts.
pub type BellSlot = Arc<OnceLock<Arc<Bell>>>;

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::HeldForTest;
#[cfg(all(target_os = "linux", any(test, feature = "e2e")))]
pub use linux::Passes;
#[cfg(target_os = "linux")]
pub use linux::{Connection, Observer, Spawned, read_line};
#[cfg(target_os = "linux")]
pub(super) use linux::{children, proc_argv, proc_environ};

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::ffi::{OsStr, OsString};
    use std::io::Read;
    use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Arc, Mutex, Weak};
    use std::time::{Duration, Instant};

    use super::{
        ATTESTATIONS, ATTESTATIONS_PER_PASS, Bell, Bound, CONNECTIONS, CONNECTIONS_PER_GENERATION,
        CONTROL_PERMISSION_WAIT, ControlOp, ControlRefusal, Departure, DrainStep, Evidence,
        IDLE_SWEEP, LOST, LOST_PER_GENERATION, MARKER_NAMES_PER_PASS, Page, Pool, ProcFacts,
        Program, SCAN_PERIOD, SETTLE_WAIT, Seam, SettleClaim, Shimmed, Slot, bound_agent,
        drain_step, e2_due, marker_observation, read_before, scan_observation,
    };
    use crate::composer_probe::attest::{
        self, Agent, Kernel, LinuxKernel, Pinned, Sighting, attribute, read_export,
    };
    use crate::composer_probe::classifier::{FileId, Identity, ProcView};
    use crate::composer_probe::discovery::{self, Candidate, LinuxProcs, Pins, Refusal};
    use crate::composer_probe::epoch::GenerationInput;
    use crate::composer_probe::install::{Installation, PaneClass, ProbeAgent};
    use crate::composer_probe::instance::{GenerationFiles, InstanceReader, Kind};
    use crate::composer_probe::record::{
        self, Attribution, Channel, EC_POLICY, ExitFact, RecordKey, Records,
    };
    use crate::composer_probe::{Binding, InertCause, Permission};
    use crate::doorbell_activation::{EditorProbe, LatchedRelease};
    use crate::event::{AgentType, ComposerInvocationRequest, ComposerOutcome, EditorReport};
    use crate::telemetry::shim::LaunchRequests;

    impl Page for GenerationFiles {
        fn publish(&mut self, count: u32) {
            let mut publisher = self.arm().publisher();
            let seg_seq = publisher.seg_seq();
            publisher.publish(count, seg_seq);
        }

        fn publish_probe(&mut self, count: u32, seg_seq: u64) {
            self.arm().publisher().publish(count, seg_seq);
        }

        fn publish_native(&mut self, count: u32, native_seq: u64) {
            let mut publisher = self.arm().publisher();
            let seg_seq = publisher.seg_seq();
            publisher.publish_native(count, seg_seq, native_seq);
        }
    }

    /// The most exit facts an observer keeps after their records go.
    const FACTS_KEPT: usize = record::RECORD_CAP;

    /// The most bytes of a process's argv binding reads.
    const ARGV_BYTES: u64 = 128 << 10;

    /// The most bytes of a bound agent's environment the keymap's
    /// settlement reads; a longer one holds the keymap as unmeasured.
    const ENVIRON_BYTES: u64 = 1 << 20;

    /// A helper held by its pidfd (Q87): one per helper, shared by its
    /// connections, its connected watch (`peers`), its lost mark (`unread`)
    /// and its pin, so a watch never depends on duplicating a descriptor.
    type Held = Arc<Pinned<OwnedFd>>;

    /// A record's helper, held by its pidfd for its exit.
    struct Pin {
        fd: Held,
        /// Whether E2 may signal it (Q84): only a helper the daemon attested
        /// as this instance's helper copy, by its connection's peer pidfd or
        /// by a child scan with its start ticks. A pin from a marker's name
        /// watches the exit and is never signalled.
        killable: bool,
    }

    /// What a pass watches, under the seam lock with the seam.
    #[derive(Default)]
    struct Watch {
        /// Helpers with a record whose exit isn't observed yet.
        pins: HashMap<RecordKey, Pin>,
        /// Exits observed, drain pending, with the passes it was rescheduled.
        exited: HashMap<RecordKey, u32>,
        /// Composer connections not finished yet, by the helper on the other
        /// end.
        open: HashMap<RecordKey, Vec<Arc<Departure>>>,
        /// Each helper in `open` (Q85), held for its exit when no record
        /// pins it: its connections' read deadline then runs from that exit
        /// too, so a helper that never got a record leaves no connection
        /// open behind it. Admission puts the connection's own hold here
        /// (Q87), so no connection is open unwatched. Removed with its
        /// `open` entry.
        peers: HashMap<RecordKey, Held>,
        /// Helpers one of whose connections ended with bytes it didn't read
        /// (Q85), held for the helper's exit: their drain settles only
        /// uncertain, and a record made for one later inherits that. Kept
        /// until the record drains, or, for a helper with no record, until
        /// it exited with no connection left open ([`Observer::exits`]);
        /// never while it lives. Each takes a unit of
        /// [`super::LOST_PER_GENERATION`] and [`super::LOST_TOTAL`].
        unread: HashMap<RecordKey, Lost>,
        /// A loss no mark could be kept for (Q87): the lost pools were
        /// full. Until the generation retires every record of it drains only
        /// uncertain, since any of them might be the one whose loss went
        /// unmarked.
        lost_overflow: bool,
        /// The last exit facts of records that went: no segment holds them
        /// yet (Q35-20).
        facts: std::collections::VecDeque<ExitFact>,
        /// `A`, once bound.
        agent: Option<Identity>,
        /// More marker names than a pass reads.
        marker_overflow: bool,
        /// Records whose editor child was reported running (Q35-20).
        editors: Vec<RecordKey>,
    }

    /// A lost mark's hold on its helper, and its unit of the lost pools.
    struct Lost {
        helper: Held,
        _slot: Slot,
    }

    impl Watch {
        /// The hold already kept for `key`'s helper, if any (Q87): its
        /// connections', its lost mark's or its pin's.
        fn held(&self, key: RecordKey) -> Option<Held> {
            self.peers
                .get(&key)
                .or_else(|| self.unread.get(&key).map(|lost| &lost.helper))
                .or_else(|| self.pins.get(&key).map(|pin| &pin.fd))
                .cloned()
        }
    }

    struct Inner {
        seam: Seam<GenerationFiles>,
        watch: Watch,
    }

    /// Q35-20 (O-20.7b): a generation's keymap sources as read before its
    /// spawn (A-20d-1b), which every later read is compared with.
    enum KeymapEvidence {
        Claude {
            keymap: crate::composer_probe::keymap::ClaudeKeymap,
            /// The files Claude Code copies an `env` map from (the revcxfix
            /// review's MEDIUM-A), read again at each check.
            env: Box<crate::composer_probe::keymap::ClaudeEnv>,
        },
        Codex {
            reads: Box<crate::composer_probe::keymap::CodexReads>,
            precedence: &'static [crate::doorbell_activation::KeymapSource],
        },
        Held(crate::composer_probe::keymap::Hold),
        /// [`Observer::arm_for_test`]'s: every read holds nothing.
        #[cfg(test)]
        ClearForTest,
    }

    impl KeymapEvidence {
        fn check(&self) -> Result<(), crate::composer_probe::keymap::Hold> {
            match self {
                KeymapEvidence::Claude { keymap, env } => {
                    // Both are read at every check, so a change to either
                    // latches even while the other holds.
                    let env = env.check();
                    keymap.check().and(env)
                }
                KeymapEvidence::Codex { reads, precedence } => reads.check(precedence),
                KeymapEvidence::Held(hold) => Err(*hold),
                #[cfg(test)]
                KeymapEvidence::ClearForTest => Ok(()),
            }
        }
    }

    /// Issue #2620: a read of a generation's screen, while it is Clean
    /// ([`Observer::read_screen_with`]).
    pub type ScreenRead = Box<dyn Fn() -> Option<crate::doorbell_screen::Grid> + Send + Sync>;

    /// How an installed generation was spawned: what the observer needs of
    /// it.
    pub struct Spawned {
        pub agent_id: String,
        pub agent: Option<AgentType>,
        /// The spawn's own variables, which the agent sees over the
        /// daemon's.
        pub env: Vec<(String, String)>,
        /// The PTY child and its start ticks.
        pub child: Option<(u32, u64)>,
        pub input: Arc<GenerationInput>,
        /// The generation's release as latched for an agent, read with no
        /// seam lock held.
        pub latch: Box<dyn Fn(&AgentType) -> LatchedRelease + Send + Sync>,
        /// The `e2e` build's assumed editor-probe records (the daemon's
        /// [`crate::composer_probe::install::captured_assumption`]): nothing
        /// in production.
        pub assumed: &'static [(AgentType, semver::Version, EditorProbe<'static>)],
    }

    /// One installed generation's observer. See the module documentation.
    pub struct Observer {
        agent_id: String,
        generation: u64,
        agent: Option<AgentType>,
        class: PaneClass,
        kind: Kind,
        env: Vec<(String, String)>,
        child: Option<(u32, u64)>,
        /// The argv the deck executed as the PTY child.
        launch: Vec<OsString>,
        reader: InstanceReader,
        helper_id: FileId,
        /// The helper's path, as the installation put it in the spawn's
        /// `VISUAL` and `EDITOR`: what the bound agent's own selection must
        /// name ([`crate::composer_probe::keymap::editor_is_helper`]).
        helper_path: std::path::PathBuf,
        latch: Box<dyn Fn(&AgentType) -> LatchedRelease + Send + Sync>,
        assumed: &'static [(AgentType, semver::Version, EditorProbe<'static>)],
        settling: SettleClaim,
        inner: Mutex<Inner>,
        connections: Arc<Pool>,
        lost: Arc<Pool>,
        bell: Arc<Bell>,
        stopped: std::sync::atomic::AtomicBool,
        /// Q35-20 (O-20.7b): the keymap evidence the permission settled
        /// `Armable` with, built from [`Self::keymap_baseline`].
        keymap: std::sync::OnceLock<KeymapEvidence>,
        /// Issue #2620: reads the generation's screen, while it is Clean,
        /// for the keymap re-read at settlement
        /// ([`GenerationInput::settle_keymap_recheck`]); set once by
        /// [`Self::read_screen_with`]. Unset, a read applied there binds no
        /// composer view.
        screen: std::sync::OnceLock<ScreenRead>,
        /// The key-binding sources as the spawn path read them before the
        /// child existed (A-20d-1b). `None` (an installation no spawn path
        /// read for) gives no evidence: the keymap holds as unmeasured.
        keymap_baseline: Option<crate::composer_probe::keymap::KeymapBaseline>,
        /// Q35-27: why the deck refused Codex's export directory before the
        /// spawn ([`Installation::export_hold`]). With it the generation is
        /// [`InertCause::ExportDirectory`] from its start, and the card
        /// names the directory and what to do.
        export_hold: Option<crate::inbox_display::HoldDetail>,
        /// The agent executables pinned at spawn (Q35-22, Q102b), which
        /// discovery compares every candidate with.
        pins: Pins,
        /// An undeclared wrapper's agent, as its own hooks first reported
        /// it ([`Self::learn`]): a claim, which only selects the pin
        /// discovery expects.
        learned: std::sync::OnceLock<AgentType>,
        /// That agent's kind once the generation settled `Armable` with it,
        /// `kind-G` written: what the attestation then takes it to be.
        learned_kind: std::sync::OnceLock<ProbeAgent>,
        /// Why discovery refused this generation's candidate, once it did.
        refusal: Mutex<Option<Refusal>>,
        /// Whether the `e2e` build's discovery barrier was met once.
        #[cfg(feature = "e2e")]
        gated: std::sync::atomic::AtomicBool,
        /// A test's stand-in for the bound agent's environment
        /// ([`Installation::set_bound_environ_for_test`]).
        #[cfg(test)]
        bound_environ: Option<Vec<(OsString, OsString)>>,
        /// A test's park in the drain (Q91), called with each exited
        /// record's key between the drain's snapshot and its settlement,
        /// with no lock held.
        #[cfg(test)]
        drain_park: std::sync::Mutex<Option<DrainPark>>,
        /// A test's park in the marker path (Q84-3), between its stamp and
        /// the locks it publishes the stamp under.
        #[cfg(test)]
        stamp_park: crate::composer_probe::stamp_park::StampPark,
        /// The test and `e2e` builds' pass barrier (Q105b.2): while held,
        /// the thread starts no pass, so no scan, marker read, exit or drain.
        #[cfg(any(test, feature = "e2e"))]
        barrier: Arc<PassBarrier>,
    }

    /// The observer thread's passes as the test and `e2e` builds' barrier
    /// sees them, all read under one lock: whether passes are held, whether
    /// one is running now, and how many have finished.
    #[cfg(any(test, feature = "e2e"))]
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Passes {
        pub held: bool,
        pub running: bool,
        pub finished: u64,
    }

    /// See [`Observer::hold_passes_for_e2e`]. The thread starts a pass only
    /// while not held, marking it running under the same lock, so a hold
    /// that reads no pass running knows none can start until a go.
    #[cfg(any(test, feature = "e2e"))]
    #[derive(Default)]
    struct PassBarrier {
        passes: std::sync::Mutex<Passes>,
        changed: std::sync::Condvar,
    }

    #[cfg(any(test, feature = "e2e"))]
    impl PassBarrier {
        fn lock(&self) -> std::sync::MutexGuard<'_, Passes> {
            self.passes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        /// The thread's side, before a pass: the pass marked running, when
        /// not held; `None` when held. The pass is running until the guard
        /// goes: [`Running::finish`] counts it finished, and a pass that
        /// unwinds instead stops running without being counted, so a later
        /// hold isn't left waiting on it (the Q35-20c fix audit's U3-4).
        fn enter(&self) -> Option<Running<'_>> {
            let mut passes = self.lock();
            if passes.held {
                return None;
            }
            passes.running = true;
            Some(Running {
                barrier: self,
                finished: false,
            })
        }

        /// The thread's side while held: wait up to `poll` for a go.
        fn wait_go(&self, poll: Duration) {
            let passes = self.lock();
            if passes.held {
                let _ = self
                    .changed
                    .wait_timeout_while(passes, poll, |p| p.held)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }

        /// See [`Observer::hold_passes_for_e2e`]: set the hold, and when it
        /// holds, wait up to `bound` for a running pass to finish.
        fn hold(&self, hold: bool, bound: Duration) -> Result<Passes, Passes> {
            let mut passes = self.lock();
            passes.held = hold;
            self.changed.notify_all();
            if !hold {
                return Ok(*passes);
            }
            let until = Instant::now() + bound;
            while passes.running {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(*passes);
                }
                passes = self
                    .changed
                    .wait_timeout(passes, left)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            Ok(*passes)
        }
    }

    /// A pass [`PassBarrier::enter`] let start: running until dropped.
    #[cfg(any(test, feature = "e2e"))]
    struct Running<'a> {
        barrier: &'a PassBarrier,
        finished: bool,
    }

    #[cfg(any(test, feature = "e2e"))]
    impl Running<'_> {
        /// The pass finished: it is counted as it stops running.
        fn finish(mut self) {
            self.finished = true;
        }
    }

    #[cfg(any(test, feature = "e2e"))]
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            let mut passes = self.barrier.lock();
            passes.running = false;
            if self.finished {
                passes.finished += 1;
            }
            self.barrier.changed.notify_all();
        }
    }

    #[cfg(test)]
    type DrainPark = Arc<dyn Fn(RecordKey) + Send + Sync>;

    /// A composer connection: its helper, held by the pidfd its observer
    /// watches for the helper's exit (the connection's peer pidfd, or the
    /// hold the observer already kept for that helper, Q87), and its budget
    /// slot. It is open for the drain until it is dropped, which its reader
    /// does at its end, or at [`Connection::read_deadline`] ([`read_line`]),
    /// after applying the lines it read before then. Dropping it gives its
    /// slot back.
    pub struct Connection {
        observer: Arc<Observer>,
        helper: Held,
        departure: Arc<Departure>,
        _slot: Slot,
    }

    impl Connection {
        pub fn observer(&self) -> &Arc<Observer> {
            &self.observer
        }

        /// Resolves [`super::READ_DEADLINE`] after the observer observed
        /// this connection's helper exit, at the same instant however often
        /// it is awaited: the reader then ends the connection
        /// ([`read_line`]).
        pub async fn read_deadline(&self) {
            self.departure.read_deadline().await;
        }

        /// The reader is ending this connection with bytes it didn't read
        /// (Q85), or read a line it couldn't use (Q87): a partial line,
        /// bytes pending at the read deadline, a line it refused, or one it
        /// couldn't parse. What they said is unknown, so the helper's record,
        /// one made later included, drains only uncertain. Recorded unless
        /// the record already drained (a late connection's loss changes
        /// nothing settled), as a mark holding the helper for its exit, or,
        /// when the lost pools are full, as the generation's loss overflow;
        /// logged either way.
        pub fn lose(&self) {
            let key = key_of(&self.helper);
            let mut inner = self.observer.lock();
            let settled = inner.seam.input().record(key).is_some_and(|r| r.drained);
            let mut overflow = false;
            if !settled && !inner.watch.unread.contains_key(&key) {
                match Slot::take(&self.observer.lost, &LOST) {
                    Some(slot) => {
                        inner.watch.unread.insert(
                            key,
                            Lost {
                                helper: Arc::clone(&self.helper),
                                _slot: slot,
                            },
                        );
                    }
                    None => {
                        overflow = !std::mem::replace(&mut inner.watch.lost_overflow, true);
                    }
                }
            }
            drop(inner);
            tracing::warn!(
                target: "composer_probe",
                agent_id = %self.observer.agent_id,
                pid = key.pid,
                settled,
                "editor helper's connection ended with bytes unread; its exit settles \
                 only as uncertain"
            );
            if overflow {
                tracing::warn!(
                    target: "composer_probe",
                    agent_id = %self.observer.agent_id,
                    "more editor helpers lost a connection's bytes than are kept; every \
                     exit of this generation now settles only as uncertain"
                );
            }
        }
    }

    /// The next line on a composer connection (core §2.4, Q85), or `None`
    /// once it is to end. `line` is the connection's accumulator, kept by the
    /// caller across calls; `socket` the connection's own descriptor. With no
    /// connection (`conn` is `None`) it is [`CappedLine::read`]. With one it
    /// is [`read_before`] its read deadline: a partial line in `line`, or
    /// bytes still buffered in `reader` or waiting on `socket`, at the
    /// deadline make the connection [`Connection::lose`] them, and `None`
    /// tells the caller to drop it. A line returned before the deadline is
    /// the caller's to apply before it drops the connection.
    ///
    /// [`CappedLine::read`]: crate::bounded_read::CappedLine::read
    pub async fn read_line<R>(
        conn: Option<&Connection>,
        line: &mut crate::bounded_read::CappedLine,
        reader: &mut tokio::io::BufReader<R>,
        socket: BorrowedFd<'_>,
        max_bytes: usize,
    ) -> Option<Result<Option<String>, crate::bounded_read::CappedLineError>>
    where
        R: tokio::io::AsyncRead + Unpin,
    {
        let Some(conn) = conn else {
            return Some(line.read(reader, max_bytes).await);
        };
        read_before(
            &conn.departure,
            line,
            reader,
            max_bytes,
            |reader| pending(reader, socket),
            || conn.lose(),
        )
        .await
    }

    /// Whether a connection still has bytes to read: buffered by `reader`,
    /// or waiting on `socket`.
    fn pending<R: tokio::io::AsyncRead>(
        reader: &tokio::io::BufReader<R>,
        socket: BorrowedFd<'_>,
    ) -> bool {
        if !reader.buffer().is_empty() {
            return true;
        }
        let mut pending: libc::c_int = 0;
        // SAFETY: `FIONREAD` writes one `int`; `socket` is a borrowed, open
        // descriptor.
        unsafe { libc::ioctl(socket.as_raw_fd(), libc::FIONREAD, &mut pending) == 0 && pending > 0 }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let key = key_of(&self.helper);
            let mut inner = self.observer.lock();
            let mut peer = None;
            if let Some(open) = inner.watch.open.get_mut(&key) {
                open.retain(|d| !Arc::ptr_eq(d, &self.departure));
                if open.is_empty() {
                    inner.watch.open.remove(&key);
                    peer = inner.watch.peers.remove(&key);
                }
            }
            drop(inner);
            // Closed with no lock held.
            drop(peer);
            self.observer.bell.ring();
        }
    }

    /// What the observer holds of a connection's helper, for the daemon's
    /// tests (Q87): `None` where it holds nothing, else whether it is this
    /// connection's own hold.
    #[cfg(test)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct HeldForTest {
        pub peer: Option<bool>,
        pub lost: Option<bool>,
        pub pin: Option<bool>,
    }

    #[cfg(test)]
    impl Connection {
        pub(crate) fn held_for_test(&self) -> HeldForTest {
            let key = key_of(&self.helper);
            let inner = self.observer.lock();
            let mine = |held: &Held| Arc::ptr_eq(held, &self.helper);
            HeldForTest {
                peer: inner.watch.peers.get(&key).map(mine),
                lost: inner.watch.unread.get(&key).map(|l| mine(&l.helper)),
                pin: inner.watch.pins.get(&key).map(|p| mine(&p.fd)),
            }
        }
    }

    #[cfg(test)]
    impl Observer {
        /// The lost marks kept, the generation's lost pool in use, and
        /// whether its loss overflowed (Q87).
        pub(crate) fn lost_for_test(&self) -> (usize, u32, bool) {
            let inner = self.lock();
            (
                inner.watch.unread.len(),
                self.lost.used(),
                inner.watch.lost_overflow,
            )
        }

        /// Whether `key`'s helper has a lost mark kept.
        pub(crate) fn lost_mark_for_test(&self, key: RecordKey) -> bool {
            self.lock().watch.unread.contains_key(&key)
        }

        /// Call `park` in every drain between its snapshot and its
        /// settlement (Q91), with the record's key and no lock held: a test
        /// blocks there to change what the settlement then reads.
        pub(crate) fn park_drains_for_test(
            &self,
            park: impl Fn(RecordKey) + Send + Sync + 'static,
        ) {
            *self
                .drain_park
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(park));
        }

        /// Call `park` at each point the marker path reaches (Q84-3), with
        /// no lock held.
        pub(crate) fn park_stamps_for_test(
            &self,
            park: impl Fn(crate::composer_probe::stamp_park::StampPoint) + Send + Sync + 'static,
        ) {
            self.stamp_park.set(park);
        }

        fn parked(&self, key: RecordKey) {
            let park = self
                .drain_park
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(park) = park {
                park(key);
            }
        }
    }

    fn key_of<P>(pinned: &Pinned<P>) -> RecordKey {
        RecordKey {
            pid: pinned.pid,
            start: pinned.start(),
        }
    }

    /// The daemon's time namespace, read once (Q81).
    fn daemon_time_ns() -> Result<FileId, Option<i32>> {
        static NS: std::sync::OnceLock<Result<FileId, Option<i32>>> = std::sync::OnceLock::new();
        *NS.get_or_init(|| {
            std::fs::metadata("/proc/self/ns/time")
                .map(|m| FileId {
                    dev: m.dev(),
                    ino: m.ino(),
                })
                .map_err(|e| e.raw_os_error())
        })
    }

    fn ticks_per_sec() -> u64 {
        // SAFETY: `sysconf` has no memory effects.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        u64::try_from(ticks).unwrap_or(0)
    }

    fn boot_now_ns() -> Option<u64> {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a valid timespec to write.
        if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut ts) } != 0 {
            return None;
        }
        u64::try_from(ts.tv_sec)
            .ok()?
            .checked_mul(1_000_000_000)?
            .checked_add(u64::try_from(ts.tv_nsec).ok()?)
    }

    /// `start` as a birth floor, as of now.
    fn floor_of(start: u64) -> Option<Instant> {
        let now = Instant::now();
        super::birth_floor(start, ticks_per_sec(), now, boot_now_ns()?)
    }

    /// Whether `pid`'s argv is published: anything but an empty
    /// `/proc/<pid>/cmdline`. A process inside `execve(2)` already runs its
    /// new executable (`/proc/<pid>/exe` names it) before the kernel sets
    /// its argv, which happens only once the binary and its interpreter are
    /// mapped. That gap is microseconds on an idle machine and grows with
    /// the page-ins under io pressure. An exiting process also reads empty
    /// once its memory is released; it is gone by a later pass. A process
    /// started with no arguments still reads one byte (Linux gives it an
    /// empty `argv[0]`), and a read that fails is left to the attestation.
    fn argv_published(pid: u32) -> bool {
        use std::io::Read as _;
        let mut byte = [0u8; 1];
        !std::fs::File::open(format!("/proc/{pid}/cmdline"))
            .and_then(|mut file| file.read(&mut byte))
            .is_ok_and(|read| read == 0)
    }

    fn exe_id(pid: u32) -> Option<FileId> {
        std::fs::metadata(format!("/proc/{pid}/exe"))
            .ok()
            .map(|m| FileId {
                dev: m.dev(),
                ino: m.ino(),
            })
    }

    /// `/proc/<pid>/environ` as `(name, value)` pairs in its order, or
    /// `None` when it can't be read or is longer than [`ENVIRON_BYTES`]. An
    /// entry with no `=` is kept as a name with an empty value.
    pub(crate) fn proc_environ(pid: u32) -> Option<Vec<(OsString, OsString)>> {
        let mut bytes = Vec::new();
        std::fs::File::open(format!("/proc/{pid}/environ"))
            .ok()?
            .take(ENVIRON_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > ENVIRON_BYTES {
            return None;
        }
        Some(
            bytes
                .split(|b| *b == 0)
                .filter(|entry| !entry.is_empty())
                .map(|entry| {
                    let (name, value) = match entry.iter().position(|b| *b == b'=') {
                        Some(at) => (&entry[..at], &entry[at + 1..]),
                        None => (entry, &[][..]),
                    };
                    (
                        OsStr::from_bytes(name).to_os_string(),
                        OsStr::from_bytes(value).to_os_string(),
                    )
                })
                .collect(),
        )
    }

    /// `pid`'s executable and argv, `None` when either can't be read or the
    /// argv is longer than [`ARGV_BYTES`].
    fn proc_facts(pid: u32) -> Option<ProcFacts> {
        let exe = exe_id(pid)?;
        let argv = proc_argv(pid)?;
        Some(ProcFacts { exe, argv })
    }

    /// `/proc/<pid>/cmdline`'s words, `None` when it can't be read or is
    /// longer than [`ARGV_BYTES`].
    pub(crate) fn proc_argv(pid: u32) -> Option<Vec<OsString>> {
        let mut bytes = Vec::new();
        std::fs::File::open(format!("/proc/{pid}/cmdline"))
            .ok()?
            .take(ARGV_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > ARGV_BYTES {
            return None;
        }
        if bytes.last() == Some(&0) {
            bytes.pop();
        }
        Some(
            bytes
                .split(|b| *b == 0)
                .map(|arg| OsStr::from_bytes(arg).to_os_string())
                .collect(),
        )
    }

    /// What a shell (or the deck's spawn) runs for `program` with `path` as
    /// its `PATH`, and `requests` in its environment: an absolute path as it
    /// is, a bare name by the first directory holding an executable file of
    /// that name. Where that file is a deck's telemetry shim for a program
    /// of that name, it is the first such file on `path` that is none, which
    /// the shim runs ([`discovery::behind_shims`]).
    fn resolve_program(
        program: &OsStr,
        path: Option<&OsStr>,
        requests: &LaunchRequests,
    ) -> Option<Program> {
        let found = discovery::behind_shims(program, path)?;
        Some(Program {
            exe: discovery::executable_id(&found.file)?,
            shimmed: found.shim.map(|name| Shimmed {
                name,
                found: found.file.into_os_string(),
                requests: requests.clone(),
            }),
        })
    }

    fn exited(pidfd: &OwnedFd) -> bool {
        LinuxKernel::default().exited(pidfd).unwrap_or(true)
    }

    fn kill(pidfd: &OwnedFd) -> bool {
        // SAFETY: `pidfd_send_signal(fd, SIGKILL, NULL, 0)` on a pidfd we
        // hold: it signals exactly the process the pidfd names.
        unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                pidfd.as_raw_fd(),
                libc::SIGKILL,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            ) == 0
        }
    }

    /// `pid` pinned by its pidfd: its parent and start ticks, its
    /// executable read after them, and whether the pidfd still named a live
    /// process after that ([`super::ChildFacts`]). `None` when it didn't pin.
    fn child_facts(pid: u32) -> Option<super::ChildFacts> {
        let mut kernel = LinuxKernel::default();
        let pinned = attest::pin(&mut kernel, Sighting::Pid { pid, start: None }).ok()?;
        let exe = exe_id(pid);
        let alive_after = matches!(kernel.exited(pinned.pidfd()), Ok(false));
        Some(super::ChildFacts {
            ppid: pinned.stat.ppid,
            start: pinned.start(),
            exe,
            alive_after,
        })
    }

    /// `A`'s identity file for `pid` (started at `start`, running `exe`):
    /// its install root is its executable's directory, read now. With
    /// `strip_deleted`, a deleted executable's basename is its name without
    /// the ` (deleted)` Linux appends.
    fn identity_of(pid: u32, start: u64, exe: FileId, strip_deleted: bool) -> Option<Identity> {
        let link = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        let root = link.parent()?.to_path_buf();
        let root_meta = std::fs::metadata(&root).ok()?;
        let mut basename = link.file_name()?.to_os_string();
        if strip_deleted && let Some(name) = basename.as_bytes().strip_suffix(b" (deleted)") {
            basename = OsStr::from_bytes(name).to_os_string();
        }
        Some(Identity {
            pid,
            start,
            exe,
            install_root: root,
            install_root_id: FileId {
                dev: root_meta.dev(),
                ino: root_meta.ino(),
            },
            basename,
        })
    }

    /// The `e2e` build's forced foreign-owner refusal
    /// (`DOT_AGENT_DECK_E2E_DISCOVERY_REJECT_UID=1`, S-22's assumed
    /// interface): it refuses at discovery's owner check and grants nothing.
    /// A release build has none.
    fn reject_uid_for_e2e() -> bool {
        #[cfg(feature = "e2e")]
        {
            std::env::var_os("DOT_AGENT_DECK_E2E_DISCOVERY_REJECT_UID").is_some_and(|v| v == "1")
        }
        #[cfg(not(feature = "e2e"))]
        {
            false
        }
    }

    /// How long the `e2e` build's discovery barrier waits for its release.
    #[cfg(feature = "e2e")]
    const DISCOVERY_GATE_WAIT: Duration = Duration::from_secs(15);

    /// What the `e2e` build's discovery barrier did.
    #[cfg(feature = "e2e")]
    enum DiscoveryGate {
        /// No barrier, or already met by this generation.
        Off,
        /// Released or expired: validation runs, and its completion is
        /// written under this root.
        Released(std::path::PathBuf),
        /// The generation retired while it waited; its completion is written.
        Retired,
    }

    /// The barrier's directory: `DOT_AGENT_DECK_E2E_DISCOVERY_GATE`, one
    /// path component, under the daemon's `HOME`, with `phase` reading
    /// `candidate`. Nothing outside that `HOME` is written.
    #[cfg(feature = "e2e")]
    fn discovery_gate_root() -> Option<std::path::PathBuf> {
        let name = std::env::var_os("DOT_AGENT_DECK_E2E_DISCOVERY_GATE")?;
        let one = std::path::Path::new(&name);
        if one.components().count() != 1
            || !matches!(
                one.components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return None;
        }
        let root = std::path::Path::new(&std::env::var_os("HOME")?).join(one);
        (std::fs::read_to_string(root.join("phase")).ok().as_deref() == Some("candidate"))
            .then_some(root)
    }

    /// A barrier marker, written whole: to a temporary name, then renamed.
    #[cfg(feature = "e2e")]
    fn write_gate_marker(root: &std::path::Path, name: &str, value: &serde_json::Value) {
        let temporary = root.join(format!(".{name}.tmp"));
        if std::fs::write(&temporary, value.to_string()).is_ok() {
            let _ = std::fs::rename(&temporary, root.join(name));
        }
    }

    /// A process's children, from every thread's `children` file.
    pub(crate) fn children(pid: u32) -> Vec<u32> {
        let mut found = Vec::new();
        let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            return found;
        };
        for task in tasks.flatten() {
            if let Ok(text) = std::fs::read_to_string(task.path().join("children")) {
                found.extend(
                    text.split_whitespace()
                        .filter_map(|c| c.parse::<u32>().ok()),
                );
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// A marker read of an exited record's helper: its marker names, and
    /// whether the read was complete.
    struct MarkerRead {
        mine: Vec<(String, record::Marker)>,
        complete: bool,
    }

    impl Observer {
        /// Start generation `spawned`'s observer from its installation: its
        /// records attached, its arm page held, its thread running, and its
        /// bell in `slot`. `None` when its name isn't a number, which every
        /// generation the daemon spawns has, or its instance can't be read.
        pub fn start(
            mut installation: Installation,
            spawned: Spawned,
            slot: &super::BellSlot,
        ) -> Option<Arc<Observer>> {
            let generation: u64 = spawned.agent_id.parse().ok()?;
            let class = installation.class();
            let (kind, agent) = match class {
                PaneClass::Direct(agent) | PaneClass::Launcher(agent) => (
                    Kind::Agent(agent),
                    Some(match agent {
                        ProbeAgent::Claude => AgentType::ClaudeCode,
                        ProbeAgent::Codex => AgentType::Codex,
                    }),
                ),
                _ => (Kind::Learned, spawned.agent),
            };
            let reader = InstanceReader::open(installation.instance_dir()).ok()?;
            let helper_id = installation.helper_id();
            let helper_path = installation
                .instance_dir()
                .join(crate::composer_probe::instance::HELPER_NAME);
            let launch = installation.launch().to_vec();
            let keymap_baseline = installation.take_keymap_baseline();
            let export_hold = installation.take_export_hold();
            let pins = installation.take_pins();
            #[cfg(test)]
            let bound_environ = installation.take_bound_environ_for_test();
            if !spawned
                .input
                .attach_records(Records::new(generation, EC_POLICY, Instant::now()))
            {
                return None;
            }
            // Q35-20: its segments, for the agent whose return path they
            // wait on. A generation whose agent isn't known gets none, and
            // no probe can open one.
            let segments_agent = match agent.as_ref() {
                Some(AgentType::ClaudeCode) => Some(crate::composer_probe::segments::Agent::Claude),
                Some(AgentType::Codex) => Some(crate::composer_probe::segments::Agent::Codex),
                _ => None,
            };
            let bell = Arc::new(Bell::default());
            if let Some(segments_agent) = segments_agent {
                spawned.input.attach_segments(generation, segments_agent);
                // Q35-21 (A-20d-1a): an empty read's settlement waits for
                // the keymap read this observer's next pass takes; the wake
                // is the bell's unpark, which takes no lock.
                let wake = Arc::clone(&bell);
                spawned
                    .input
                    .recheck_keymap_at_settlement(Arc::new(move || wake.ring()));
            }
            let mut seam = Seam::new(generation, spawned.input, installation.into_files());
            // Q35-27: a refused export directory refuses every read, so the
            // generation is never armed; settled now, before any pass.
            if export_hold.is_some() {
                seam.set_permission(Permission::Inert(InertCause::ExportDirectory));
            }
            let observer = Arc::new(Observer {
                agent_id: spawned.agent_id,
                generation,
                agent,
                class,
                kind,
                env: spawned.env,
                child: spawned.child,
                launch,
                reader,
                helper_id,
                helper_path,
                latch: spawned.latch,
                assumed: spawned.assumed,
                settling: SettleClaim::default(),
                inner: Mutex::new(Inner {
                    seam,
                    watch: Watch::default(),
                }),
                connections: Arc::new(Pool::new(CONNECTIONS_PER_GENERATION)),
                lost: Arc::new(Pool::new(LOST_PER_GENERATION)),
                bell: Arc::clone(&bell),
                stopped: std::sync::atomic::AtomicBool::new(false),
                keymap: std::sync::OnceLock::new(),
                screen: std::sync::OnceLock::new(),
                keymap_baseline,
                export_hold,
                pins,
                learned: std::sync::OnceLock::new(),
                learned_kind: std::sync::OnceLock::new(),
                refusal: Mutex::new(None),
                #[cfg(feature = "e2e")]
                gated: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                bound_environ,
                #[cfg(test)]
                drain_park: std::sync::Mutex::new(None),
                #[cfg(test)]
                stamp_park: Default::default(),
                #[cfg(any(test, feature = "e2e"))]
                barrier: Arc::default(),
            });
            let weak = Arc::downgrade(&observer);
            // Q35-16: the planner's native numbers go to this generation's
            // page, through the seam lock, which takes nothing of the
            // writer's or the ingress ledger's.
            let page = Weak::clone(&weak);
            observer.input().set_native_page(Box::new(move |seq| {
                if let Some(observer) = page.upgrade() {
                    observer.lock().seam.publish_native(seq);
                }
            }));
            let thread = std::thread::Builder::new()
                .name(format!("composer-observer-{generation}"))
                .spawn(move || run(weak))
                .ok()?;
            bell.bind(thread.thread().clone());
            let _ = slot.set(bell);
            Some(observer)
        }

        /// The test and `e2e` builds' pass barrier (Q105b.2). `true` holds
        /// the thread before its next pass and answers once no pass is
        /// running: from then until a go, none can start, so the observer
        /// is quiet (no scan, marker read, exit or drain; a connection's
        /// reader still applies what it reads). `Err` when a pass already
        /// running hasn't finished within `bound`; the hold stays. `false`
        /// lets the thread run a pass now, and answers at once.
        #[cfg(any(test, feature = "e2e"))]
        pub fn hold_passes_for_e2e(&self, hold: bool, bound: Duration) -> Result<Passes, Passes> {
            let passes = self.barrier.hold(hold, bound);
            if !hold {
                self.bell.ring();
                return Ok(self.passes_for_e2e());
            }
            passes
        }

        /// The thread's passes, read under the barrier's lock.
        #[cfg(any(test, feature = "e2e"))]
        pub fn passes_for_e2e(&self) -> Passes {
            *self.barrier.lock()
        }

        /// The generation left its pane: the thread ends at its next wake.
        pub fn stop(&self) {
            self.stopped
                .store(true, std::sync::atomic::Ordering::Release);
            self.bell.ring();
        }

        /// The generation's agent: its class's, else the one its own hooks
        /// first reported ([`Self::learn`]).
        fn agent(&self) -> Option<AgentType> {
            self.agent.clone().or_else(|| self.learned.get().cloned())
        }

        /// What the generation is to its helper's attestation: its class's
        /// kind, or an undeclared wrapper's learned kind once `kind-G` holds
        /// it.
        fn kind(&self) -> Kind {
            match (self.kind, self.learned_kind.get()) {
                (Kind::Learned, Some(kind)) => Kind::Agent(*kind),
                (kind, _) => kind,
            }
        }

        /// Issue #2620: how the keymap re-read at settlement reads the
        /// generation's screen ([`Self::screen`]). Once; a later call is
        /// ignored. It is called with no lock held and must not take this
        /// observer's.
        pub fn read_screen_with(&self, read: ScreenRead) {
            let _ = self.screen.set(read);
        }

        /// Q35-22: an undeclared wrapper's agent, as its own hooks first
        /// reported it (`AgentPtyRegistry::set_agent_type_for_generation`).
        /// A claim, not authority: it selects which pin discovery expects,
        /// and the segments that wait on that agent's return path are
        /// attached for it, so a check can open once the generation is
        /// `Armable`. Once per generation, and only for one whose class
        /// names no agent. Whether segments were attached: the caller then
        /// starts their driver.
        pub fn learn(&self, agent: &AgentType) -> bool {
            let segments = match ProbeAgent::of(agent) {
                Some(ProbeAgent::Claude) => crate::composer_probe::segments::Agent::Claude,
                Some(ProbeAgent::Codex) => crate::composer_probe::segments::Agent::Codex,
                None => return false,
            };
            if self.agent.is_some() || self.learned.set(agent.clone()).is_err() {
                return false;
            }
            let input = self.input();
            let attached = input.attach_segments(self.generation, segments);
            if attached {
                let wake = Arc::clone(&self.bell);
                input.recheck_keymap_at_settlement(Arc::new(move || wake.ring()));
            }
            tracing::debug!(
                target: "composer_probe",
                agent_id = %self.agent_id,
                ?agent,
                "editor probe learned the wrapper's agent"
            );
            self.bell.ring();
            attached
        }

        /// The `e2e` build's read-only `binding-status`: the permission as
        /// settled so far and discovery's refusal, if any. Settles nothing.
        #[cfg(any(test, feature = "e2e"))]
        pub fn binding_status_for_e2e(&self) -> (Permission, Option<String>) {
            let permission = self.permission();
            let reason = self
                .refusal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .map(|r| r.reason());
            (permission, reason)
        }

        /// The generation's input, its records attached.
        pub fn input(&self) -> Arc<GenerationInput> {
            Arc::clone(self.lock().seam.input())
        }

        /// The generation's permission as settled so far.
        pub fn permission(&self) -> Permission {
            self.lock().seam.permission()
        }

        /// Q35-27: why the deck refused Codex's export directory before the
        /// spawn, as the card shows it; `None` when it didn't.
        pub fn export_hold(&self) -> Option<&crate::inbox_display::HoldDetail> {
            self.export_hold.as_ref()
        }

        /// Probe admission at `now` with this generation's permission
        /// (Q35-19's predicate), writing nothing.
        pub fn admits(
            &self,
            outside: &super::Outside,
            now: Instant,
        ) -> Result<(), super::AdmissionRefusal> {
            self.lock().seam.admits(outside, now)
        }

        /// The arm increment for segment `seg_seq` (Q35-19's
        /// [`Seam::arm`]), on the writer thread in the probe's arm section.
        pub fn arm_segment(
            &self,
            seg_seq: u64,
            outside: &super::Outside,
            now: Instant,
        ) -> Result<u32, super::AdmissionRefusal> {
            self.lock().seam.arm(seg_seq, outside, now)
        }

        /// Settle the generation's permission now, if it can be (plan
        /// §1.2): a probe request asks rather than wait for the next sweep.
        /// Reads `/proc` and writes `gen-G` with no lock held.
        ///
        /// **Invariant (Q116b):** when this returns, no settlement of this
        /// generation's permission that was running when it was called is
        /// still running, unless [`SETTLE_WAIT`] ran out first. A settlement
        /// sets the keymap evidence before it publishes `Armable`, so a
        /// keymap read after this sees the evidence of every `Armable` a
        /// settlement in flight at the call published: a probe request is
        /// not refused `Keymap(Unmeasured)` for evidence the sweep that was
        /// already settling was about to set. If the claim is held, this
        /// waits for its holder (blocking: it runs on a blocking thread),
        /// then settles itself, which finds a settled permission and
        /// returns, or settles one still pending.
        pub fn settle(&self) {
            debug_assert!(crate::lock_rank::held_ranks().is_empty());
            let settling = match self.settling.claim() {
                Some(settling) => settling,
                None => {
                    #[cfg(test)]
                    self.stamp_park
                        .at(crate::composer_probe::stamp_park::StampPoint::SettleWaiting);
                    let Some(settling) = self.settling.claim_by(Instant::now() + SETTLE_WAIT)
                    else {
                        tracing::debug!(
                            target: "composer_probe",
                            agent_id = %self.agent_id,
                            "a probe request's settlement waited out its bound"
                        );
                        return;
                    };
                    settling
                }
            };
            self.settle_claimed(settling);
        }

        /// Test seam: this generation `Armable`, whatever its settlement
        /// found or finds, with a keymap that holds nothing, so a test's box
        /// check is refused only for what it reads outside the observer.
        #[cfg(test)]
        pub(crate) fn arm_for_test(&self) {
            let _ = self.keymap.set(KeymapEvidence::ClearForTest);
            self.lock().seam.permission = Permission::Armable;
        }

        /// The take-back of an arm a withdrawal won (`probe::start`).
        pub fn disarm(&self) {
            let _ = self.lock().seam.disarm();
        }

        /// Publish a `HumanG`'s segment number with the count the page
        /// shows, before its trigger is submitted (core §4.5).
        pub fn publish_segment(&self, seg_seq: u64) {
            self.lock().seam.publish_segment(seg_seq);
        }

        /// The writer scope's state, `None` once retired.
        pub fn scope(&self) -> Option<record::ScopeState> {
            self.input().writer_scope().map(|s| s.state())
        }

        /// Whether the keymap sources still leave Ctrl+G on the external
        /// editor (O-20.7b), read again now. File I/O: call it with no lock
        /// held. No evidence (the permission never settled `Armable`) is
        /// [`crate::composer_probe::keymap::Hold::Unmeasured`].
        pub fn keymap(&self) -> Result<(), crate::composer_probe::keymap::Hold> {
            debug_assert!(crate::lock_rank::held_ranks().is_empty());
            match self.keymap.get() {
                Some(evidence) => evidence.check(),
                None => Err(crate::composer_probe::keymap::Hold::Unmeasured),
            }
        }

        /// Issue #2130: whether the frame a check is admitted on, `frame`,
        /// still shows a Codex generation working in the directory it was
        /// bound in, by Codex's status line
        /// ([`crate::composer_probe::keymap::CodexReads::session`]). Another
        /// directory holds this check and every later one as changed; a
        /// status line it can't read, or no frame, holds this one. A Claude
        /// generation has nothing to compare and passes; no evidence holds as
        /// unmeasured, as [`Self::keymap`] does. No I/O.
        pub fn session(
            &self,
            frame: Option<&crate::doorbell_screen::Grid>,
        ) -> Result<(), crate::composer_probe::keymap::Hold> {
            use crate::composer_probe::keymap::Hold;
            match self.keymap.get() {
                Some(KeymapEvidence::Codex { reads, .. }) => reads.session(
                    frame
                        .and_then(crate::doorbell_screen::codex_status_line)
                        .as_deref(),
                ),
                Some(KeymapEvidence::Claude { .. }) => Ok(()),
                Some(KeymapEvidence::Held(hold)) => Err(*hold),
                #[cfg(test)]
                Some(KeymapEvidence::ClearForTest) => Ok(()),
                None => Err(Hold::Unmeasured),
            }
        }

        /// The keymap evidence for `agent` under `probe` (O-20.7b), built
        /// from the sources read before the spawn (A-20d-1b), so a change
        /// made between the spawn and this settlement holds rather than
        /// becoming what later reads are compared with. The files are the
        /// ones the bound agent's own environment `environ` names (its
        /// `HOME`, `CLAUDE_CONFIG_DIR`, `CODEX_HOME`: the reva21 review's
        /// U1-1), which a command that sets its own (`CODEX_HOME=/x codex`)
        /// moves away from the spawn's: another file than the one read then
        /// holds as changed. Claude Code's `keybindings.json` read then, at
        /// the path the agent's environment still names. Codex's sources
        /// read then, only when the bound agent launched with the same
        /// ones: its own arguments `args` (a direct Codex's `-c` overrides
        /// and profile are on its argv), its own working directory `cwd`
        /// for the project files, and the home its environment names;
        /// otherwise it holds as changed. No baseline, an environment that
        /// couldn't be read (`environ` is `None`), or for Codex no `cwd` or
        /// arguments it couldn't read (`args` is `None`), holds as
        /// unmeasured. Variables outside these three, and Codex's system and
        /// managed layers, are not compared.
        fn keymap_evidence(
            &self,
            agent: &AgentType,
            probe: &EditorProbe<'static>,
            environ: Option<&[(OsString, OsString)]>,
            args: Option<&[OsString]>,
            cwd: Option<&std::path::Path>,
        ) -> KeymapEvidence {
            use crate::composer_probe::keymap;
            let Some(baseline) = self.keymap_baseline.as_ref() else {
                return KeymapEvidence::Held(keymap::Hold::Unmeasured);
            };
            let Some(environ) = environ else {
                return KeymapEvidence::Held(keymap::Hold::Unmeasured);
            };
            let env = match keymap::environ_lookup(environ) {
                Ok(env) => env,
                Err(hold) => return KeymapEvidence::Held(hold),
            };
            // The revcxfix3 review's NEW-1, through the agent's own
            // environment: the helper its Ctrl+G opens reads the
            // generation from there, so it must be this one.
            if let Err(hold) = keymap::generation_is_own(&env, &self.name()) {
                return KeymapEvidence::Held(hold);
            }
            match agent {
                // The revcxact review's HIGH-1, for both agents: the editor
                // its own environment selects, by its release's record, must
                // be the helper, or a probe would open another one in the
                // person's pane.
                // The revcxfix review's MEDIUM-A: Claude Code also copies
                // the `env` maps of its settings files into its environment
                // as it starts, which no environment read sees.
                AgentType::ClaudeCode => match baseline
                    .claude_bound(&env)
                    .and_then(|bound| {
                        keymap::editor_is_helper(probe.selection, &env, &self.helper_path)
                            .map(|()| bound)
                    })
                    .and_then(|bound| {
                        baseline
                            .claude_env_bound(&env, args, cwd)
                            .map(|settings| (bound, settings))
                    }) {
                    Ok(((path, read), settings)) => KeymapEvidence::Claude {
                        keymap: keymap::ClaudeKeymap::from_spawn_read(
                            path.to_path_buf(),
                            read.clone(),
                            probe,
                        ),
                        env: Box::new(keymap::ClaudeEnv::new(settings)),
                    },
                    Err(hold) => KeymapEvidence::Held(hold),
                },
                // Ruling Q227b: a Codex home inside a folder Codex may
                // write to is held before any check.
                AgentType::Codex => match baseline
                    .codex_bound(&env, args, cwd)
                    .and_then(|codex| {
                        keymap::editor_is_helper(probe.selection, &env, &self.helper_path)
                            .map(|()| codex)
                    })
                    // The revcxfix review's MEDIUM-B: Codex loads
                    // `$CODEX_HOME/.env` over its environment as it starts;
                    // its read before the spawn, which each check compares
                    // the file with.
                    .and_then(|codex| {
                        keymap::codex_dotenv_guard(&codex.read.dotenv).map(|()| codex)
                    })
                    // Issue #2127: and inside no root its launch adds.
                    .and_then(|codex| {
                        let (Some(home), Some(cwd), Some(args)) =
                            (keymap::codex_home(&env), cwd, args)
                        else {
                            return Err(keymap::Hold::Unmeasured);
                        };
                        let user_home = env("HOME")
                            .filter(|home| !home.is_empty())
                            .map(std::path::PathBuf::from);
                        let roots = keymap::codex_writable_roots(
                            &codex.sources,
                            &codex.read,
                            args,
                            cwd,
                            user_home.as_deref(),
                        )?;
                        keymap::codex_home_checkable(&home, cwd, env("TMPDIR").as_deref(), &roots)
                            .map(|()| codex)
                    }) {
                    // Issue #2130: the directory its status line is
                    // compared with at each admission, and the `HOME` Codex
                    // spells it from.
                    Ok(codex) => KeymapEvidence::Codex {
                        reads: Box::new(keymap::CodexReads::with_session(
                            codex,
                            cwd.map(|cwd| keymap::CodexSession {
                                cwd: cwd.to_path_buf(),
                                home: env("HOME")
                                    .filter(|home| !home.is_empty())
                                    .map(std::path::PathBuf::from),
                            }),
                        )),
                        precedence: probe.keymap_sources,
                    },
                    Err(hold) => KeymapEvidence::Held(hold),
                },
                _ => KeymapEvidence::Held(keymap::Hold::Unmeasured),
            }
        }

        /// A helper record whose decision opened the user's editor (core
        /// §4.6's `HumanG/Unarmed` row): its editor child, pinned as the
        /// helper's own ([`super::user_editor`], Q35-20d), is reported to the
        /// segments once, with its `(pid, start)`, which the segment keeps
        /// (A-20d-6). Run each pass, with no lock held for the reads.
        fn editors(&self) {
            let waiting: Vec<(RecordKey, Held)> = {
                let inner = self.lock();
                inner
                    .watch
                    .pins
                    .iter()
                    .filter(|(key, _)| {
                        inner.seam.input().record(**key).is_some_and(|r| {
                            r.decision == Some(record::Decision::Unarmed)
                                && r.exit_observed.is_none()
                        })
                    })
                    .filter(|(key, _)| !inner.watch.editors.contains(key))
                    .map(|(key, pin)| (*key, Arc::clone(&pin.fd)))
                    .collect()
            };
            for (key, helper) in waiting {
                let Some(editor) = super::user_editor(
                    key,
                    self.helper_id,
                    &children(key.pid),
                    child_facts,
                    || !exited(helper.pidfd()),
                ) else {
                    continue;
                };
                // Held by its pidfd from here (A-20d-6), opened and then
                // checked against the start read with it, so the release's
                // re-check polls this very process. One that exited or
                // whose pid was reused in between isn't reported, and the
                // next pass looks again.
                let Ok(pinned) = attest::pin(
                    &mut LinuxKernel::default(),
                    Sighting::Pid {
                        pid: editor.pid,
                        start: Some(editor.start),
                    },
                ) else {
                    continue;
                };
                let pidfd = pinned.into_pidfd();
                let pin = crate::composer_probe::segments::EditorPin::new(editor, move || {
                    !exited(&pidfd)
                });
                tracing::debug!(
                    target: "composer_probe",
                    helper = key.pid,
                    editor = editor.pid,
                    editor_start = editor.start,
                    "the user's editor runs"
                );
                let mut inner = self.lock();
                inner.watch.editors.push(key);
                if inner.watch.editors.len() > record::RECORD_CAP {
                    inner.watch.editors.remove(0);
                }
                let input = Arc::clone(inner.seam.input());
                drop(inner);
                // A-20d-6: the editor's pinned identity stays with the
                // segment, not only a boolean that one ran, with its pidfd,
                // which the release asks whether it still runs.
                input.segment_editor_pinned_with(key, pin, Instant::now());
            }
        }

        /// `A`, once the permission settled `Armable` with it bound.
        pub fn bound_agent(&self) -> Option<Identity> {
            self.lock().watch.agent.clone()
        }

        /// `key`'s exit facts once its record drained: the record's own while
        /// it stays, the kept copy once it went.
        pub fn exit_fact(&self, key: RecordKey) -> Option<ExitFact> {
            let inner = self.lock();
            inner.seam.input().record_fact(key).or_else(|| {
                inner
                    .watch
                    .facts
                    .iter()
                    .rev()
                    .find(|f| f.key == key)
                    .copied()
            })
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
            self.inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn name(&self) -> String {
            self.generation.to_string()
        }

        /// The bound agent `pid`'s environment as it was exec'd
        /// (`/proc/<pid>/environ`, which the agent's own later `setenv`
        /// doesn't change), or `None` when it can't be read or is longer
        /// than [`ENVIRON_BYTES`]. A test's stand-in replaces it.
        fn bound_environ(&self, pid: u32) -> Option<Vec<(OsString, OsString)>> {
            #[cfg(test)]
            if let Some(environ) = &self.bound_environ {
                return Some(environ.clone());
            }
            proc_environ(pid)
        }

        /// A variable as the agent sees it: the spawn's own, else the
        /// daemon's.
        fn env_value(&self, name: &str) -> Option<OsString> {
            match self.env.iter().rev().find(|(k, _)| k == name) {
                Some((_, v)) => Some(v.into()),
                None => std::env::var_os(name),
            }
        }

        /// Attest `helper` (core §2.3) with no lock held: one `gen-G` read,
        /// the attribution and, for an `Owned` helper, the read with its
        /// revalidation, both with the same pin and the same agent. `None`
        /// when the attestation budget is spent or no birth floor can be
        /// given: an identity refusal.
        fn attest(&self, helper: &Pinned<OwnedFd>, argv: Option<&[String]>) -> Option<Evidence> {
            debug_assert!(
                crate::lock_rank::held_ranks().is_empty(),
                "attestation runs with no ranked lock held"
            );
            if !ATTESTATIONS.take() {
                return None;
            }
            struct Give;
            impl Drop for Give {
                fn drop(&mut self) {
                    ATTESTATIONS.give();
                }
            }
            let _give = Give;
            let birth_floor = floor_of(helper.start())?;
            let identity = self.reader.identity(&self.name());
            let env = |name: &str| self.env_value(name);
            let agent = Agent {
                identity: identity.as_ref(),
                kind: self.kind(),
                env: &env,
                // SAFETY: `getuid(2)` has no failure mode.
                uid: unsafe { libc::getuid() },
                time_ns: daemon_time_ns(),
            };
            let mut kernel = LinuxKernel::default();
            let attributed = attribute(&mut kernel, &agent, helper, argv);
            let attested = read_export(
                &mut kernel,
                &mut crate::platform::fsperm::fs_view::LinuxFsView,
                &agent,
                helper,
                attributed,
            );
            Some(Evidence {
                key: key_of(helper),
                birth_floor,
                attribution: attested.attribution,
                read: attested.export.as_ref().map(attest::Export::read),
            })
        }

        /// A composer connection's capability question (Q81): pin its peer by
        /// `SO_PEERPIDFD`, and register it when the peer runs this
        /// instance's helper copy and the budgets allow. `None` gets no
        /// capability. A registered connection is always watched (Q87): it
        /// and the observer's `peers` share one hold on the helper, the one
        /// the observer already kept for that helper if there is one,
        /// otherwise this pin; nothing is duplicated, so nothing can fail
        /// between taking the slot and watching. A helper whose exit was
        /// already observed is departed from the start.
        pub fn connect(
            self: &Arc<Self>,
            peer: std::io::Result<Option<OwnedFd>>,
        ) -> Option<Connection> {
            self.connect_from(peer, None)
        }

        /// [`Self::connect`], naming `peer_pid` in the line a refusal logs:
        /// the pid the connection's socket gives
        /// ([`attest::peer_pid_to_log`]), never identity.
        pub fn connect_from(
            self: &Arc<Self>,
            peer: std::io::Result<Option<OwnedFd>>,
            peer_pid: Option<u32>,
        ) -> Option<Connection> {
            // A refusal is logged with the step that refused and the pid that
            // asked (`peer_pid`, for the log only), so a check whose helper
            // got no answer shows whether the deck refused it. Every hook of
            // the agent asks too, and is refused as not the helper.
            let refused = |step: &str| {
                tracing::debug!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    peer_pid = peer_pid.unwrap_or(0),
                    step,
                    "editor helper connection refused"
                );
            };
            let mut kernel = LinuxKernel::default();
            let Ok(pinned) = attest::pin(&mut kernel, Sighting::Peer(peer)) else {
                refused("pin");
                return None;
            };
            if exe_id(pinned.pid) != Some(self.helper_id) {
                refused("executable");
                return None;
            }
            let Some(slot) = Slot::take(&self.connections, &CONNECTIONS) else {
                refused("budget");
                return None;
            };
            let key = key_of(&pinned);
            let fresh: Held = Arc::new(pinned);
            let departure = Arc::new(Departure::default());
            let helper = {
                let mut inner = self.lock();
                if inner
                    .seam
                    .input()
                    .record(key)
                    .is_some_and(|r| r.exit_observed.is_some())
                {
                    departure.depart();
                }
                let helper = inner.watch.held(key).unwrap_or_else(|| Arc::clone(&fresh));
                inner
                    .watch
                    .open
                    .entry(key)
                    .or_default()
                    .push(Arc::clone(&departure));
                inner
                    .watch
                    .peers
                    .entry(key)
                    .or_insert_with(|| Arc::clone(&helper));
                helper
            };
            // An unused pin is closed with no lock held.
            drop(fresh);
            // Watched from the next pass on, at the scan's period rather
            // than the idle sweep's (Q85).
            self.bell.ring();
            Some(Connection {
                observer: Arc::clone(self),
                helper,
                departure,
                _slot: slot,
            })
        }

        /// An invocation on `conn` (core §2.3–§2.4): attested off the lock,
        /// then recorded and settled under it, the epoch moved for a
        /// non-`Armed` decision. The helper's pidfd is kept for its exit, and
        /// E2 may signal it: the connection's peer pidfd named this
        /// instance's helper copy.
        pub fn invocation(
            &self,
            conn: &Connection,
            request: &ComposerInvocationRequest,
        ) -> ComposerOutcome {
            if request.generation != self.generation {
                tracing::debug!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    pid = conn.helper.pid,
                    generation = request.generation,
                    "editor helper invocation for another generation: uncertain"
                );
                return ComposerOutcome::Uncertain;
            }
            let evidence = self.attest(&conn.helper, Some(&request.argv));
            let attested = evidence.is_some();
            let key = key_of(&conn.helper);
            let (outcome, late) = {
                let mut inner = self.lock();
                let late = evidence.is_some() && inner.seam.late(key);
                let outcome = inner.seam.invocation(request, evidence, Instant::now());
                if evidence.is_some() && unexited(&inner, key) {
                    hold(&mut inner.watch, key, Arc::clone(&conn.helper), true);
                }
                (outcome, late)
            };
            if late {
                self.log_late(key, Channel::Ipc, super::decision(request.decision));
            }
            // revact28: the IPC invocation's outcome, so a probe that never
            // settles shows whether its helper was answered at all. No path
            // or composer text: the outcome names only its class.
            tracing::debug!(
                target: "composer_probe",
                agent_id = %self.agent_id,
                pid = conn.helper.pid,
                decision = ?super::decision(request.decision),
                attested,
                ?outcome,
                "editor helper invocation answered"
            );
            self.bell.ring();
            outcome
        }

        /// The report a helper sent after its editor, on `conn`. A failed
        /// start is logged with its errno and no path (amendment 6 §2.2).
        pub fn report(&self, conn: &Connection, report: EditorReport) {
            if let EditorReport::SpawnFailed { errno } = report {
                tracing::info!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    pid = conn.helper.pid,
                    errno,
                    "editor helper couldn't start the editor"
                );
            }
            self.lock()
                .seam
                .report(key_of(&conn.helper), report, Instant::now());
        }

        /// The e2e control verb (OQ10): addressed to `addressed`, refused for
        /// any other generation, and while the permission is still pending
        /// it waits up to [`CONTROL_PERMISSION_WAIT`] for it to settle.
        pub fn control(&self, addressed: u64, op: ControlOp) -> Result<u32, ControlRefusal> {
            if addressed != self.generation {
                return Err(ControlRefusal::Generation);
            }
            let waited = Instant::now();
            while self.lock().seam.permission() == Permission::Pending
                && waited.elapsed() < CONTROL_PERMISSION_WAIT
            {
                self.settle_permission();
                if self.lock().seam.permission() == Permission::Pending {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            let result = self.lock().seam.control(addressed, op);
            self.bell.ring();
            result
        }

        /// `A` for generation's agent `agent`: a direct Claude's from the
        /// deck's own launch record ([`Self::bind_direct`]); every other
        /// installed class's through the shared discovery below the PTY
        /// child ([`Self::discover`], Q35-22). `Err(None)` while there is
        /// nothing to bind yet; `Err(Some(refusal))` when this generation's
        /// `A` can never be bound.
        fn bind(&self, agent: &AgentType) -> Result<Identity, Option<Refusal>> {
            match self.class {
                PaneClass::Direct(ProbeAgent::Claude) => self
                    .bind_direct()
                    .map_err(|exited| exited.then_some(Refusal::Exited)),
                PaneClass::Direct(_) | PaneClass::Launcher(_) | PaneClass::Wrapper => {
                    self.discover(agent)
                }
                PaneClass::Unprobed | PaneClass::Shell => Err(None),
            }
        }

        /// `A` for a direct Claude, from the deck's own launch record
        /// ([`bound_agent`], Q84): the PTY child, pinned by the pid and start
        /// ticks the deck spawned, or its one child when the deck's shell
        /// runs it; pinned, its facts read again after the pin and its
        /// family read from its executable. `Err(true)` when it, or the PTY
        /// child, exited.
        fn bind_direct(&self) -> Result<Identity, bool> {
            let (pty_pid, pty_start) = self.child.ok_or(false)?;
            let mut kernel = LinuxKernel::default();
            let pty_pin = attest::pin(
                &mut kernel,
                Sighting::Pid {
                    pid: pty_pid,
                    start: Some(pty_start),
                },
            )
            .map_err(|why| why == attest::Unpinned::Exited)?;
            let pty = proc_facts(pty_pid).ok_or(false)?;
            let below: Vec<(u32, ProcFacts)> = children(pty_pid)
                .into_iter()
                .filter(|c| kernel.stat(*c).is_ok_and(|stat| stat.ppid == pty_pid))
                .filter_map(|c| Some((c, proc_facts(c)?)))
                .collect();
            let path = self.env_value("PATH");
            let requests = LaunchRequests::of(&self.env);
            let chosen = bound_agent(&self.launch, &pty, &below, |program| {
                resolve_program(program, path.as_deref(), &requests)
            });
            // The reads were the PTY child's: it was alive after them.
            if kernel.exited(pty_pin.pidfd()).unwrap_or(true) {
                return Err(true);
            }
            let (pid, start, facts) = match chosen.ok_or(false)? {
                Bound::Pty => (pty_pid, pty_start, pty),
                Bound::Child(pid) => {
                    let facts = below
                        .into_iter()
                        .find_map(|(c, facts)| (c == pid).then_some(facts))
                        .ok_or(false)?;
                    (pid, kernel.stat(pid).map_err(|_| false)?.start, facts)
                }
            };
            let pinned = attest::pin(
                &mut kernel,
                Sighting::Pid {
                    pid,
                    start: Some(start),
                },
            )
            .map_err(|why| why == attest::Unpinned::Exited)?;
            // What was bound is what is pinned.
            if proc_facts(pid).as_ref() != Some(&facts) {
                return Err(false);
            }
            let identity = identity_of(pid, start, facts.exe, false).ok_or(false)?;
            // Read again after the pin is polled: the reads are `A`'s.
            if kernel.exited(pinned.pidfd()).unwrap_or(true) {
                return Err(true);
            }
            if exe_id(pid) != Some(identity.exe) {
                return Err(false);
            }
            Ok(identity)
        }

        /// Q35-22: `A` discovered below the PTY child ([`discovery`], Q31's
        /// D1 standard, Q102b's pin at spawn), for `agent`, which a declared
        /// pane's class names and an undeclared wrapper's hooks claimed: the
        /// first process below the PTY child named as an agent, validated
        /// against `agent`'s pin, held by its pidfd from before the
        /// validation's reads and read again after them. A name that
        /// resolved nothing at spawn is refused before any walk. The `e2e`
        /// build's barrier ([`Self::discovery_gate`]) sits between finding
        /// the candidate and validating it.
        fn discover(&self, agent: &AgentType) -> Result<Identity, Option<Refusal>> {
            let Some(expected) = ProbeAgent::of(agent) else {
                return Err(None);
            };
            let Some(pin) = self.pins.of(expected) else {
                return Err(Some(Refusal::NotResolved(expected)));
            };
            let Some((pty_pid, pty_start)) = self.child else {
                return Err(None);
            };
            let mut kernel = LinuxKernel::default();
            let pty_pin = attest::pin(
                &mut kernel,
                Sighting::Pid {
                    pid: pty_pid,
                    start: Some(pty_start),
                },
            )
            .map_err(|why| (why == attest::Unpinned::Exited).then_some(Refusal::PaneExited))?;
            let own_exe = std::fs::metadata("/proc/self/exe").ok().map(|m| FileId {
                dev: m.dev(),
                ino: m.ino(),
            });
            let walk = discovery::Walk { own_exe, pin };
            let Some(candidate) = discovery::find(&mut LinuxProcs, pty_pid, pty_start, &walk)
            else {
                if kernel.exited(pty_pin.pidfd()).unwrap_or(true) {
                    return Err(Some(Refusal::PaneExited));
                }
                return Err(None);
            };
            #[cfg(feature = "e2e")]
            let gate = self.discovery_gate(&candidate);
            #[cfg(feature = "e2e")]
            if let DiscoveryGate::Retired = gate {
                return Err(Some(Refusal::Retired));
            }
            let validated = if self.retired() {
                Err(Refusal::Retired)
            } else {
                self.validate_candidate(&mut kernel, &candidate, expected, pin)
            };
            // The refusal is recorded before the barrier says the
            // validation finished, so what it published is what it reports.
            if let Err(refusal) = &validated {
                self.refuse(*refusal);
            }
            #[cfg(feature = "e2e")]
            if let DiscoveryGate::Released(root) = gate {
                write_gate_marker(
                    &root,
                    &format!("{}.completed", self.generation),
                    &serde_json::json!({
                        "generation": self.generation,
                        "pid": candidate.pid,
                        "reason": validated.as_ref().err().map(Refusal::reason),
                    }),
                );
            }
            validated.map_err(Some)
        }

        /// [`discovery::validate_held`] for `candidate`, held by its pidfd
        /// from before the reads: its identity when it is `A`, built from
        /// the executable validation accepted, which the reads before and
        /// after the poll must both still see.
        fn validate_candidate(
            &self,
            kernel: &mut LinuxKernel,
            candidate: &Candidate,
            expected: ProbeAgent,
            pin: &discovery::Pin,
        ) -> Result<Identity, Refusal> {
            let pinned = attest::pin(
                kernel,
                Sighting::Pid {
                    pid: candidate.pid,
                    start: Some(candidate.start),
                },
            )
            .map_err(Refusal::unpinned)?;
            // SAFETY: `getuid(2)` has no failure mode.
            let uid = unsafe { libc::getuid() };
            discovery::validate_held(
                &mut LinuxProcs,
                candidate,
                expected,
                pin,
                uid,
                reject_uid_for_e2e(),
                |exe| identity_of(candidate.pid, candidate.start, exe, true),
                // Polled after the reads: they were `A`'s.
                || kernel.exited(pinned.pidfd()).unwrap_or(true),
            )
        }

        /// Whether the generation retired or its observer was stopped.
        fn retired(&self) -> bool {
            self.stopped.load(std::sync::atomic::Ordering::Acquire)
                || self.lock().seam.input().retired()
        }

        /// Keep the binding's first refusal, and log it: a direct Claude's
        /// comes from its launch record, which no discovery read.
        fn refuse(&self, refusal: Refusal) {
            let mut kept = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
            if kept.is_none() {
                *kept = Some(refusal);
                drop(kept);
                if self.class == PaneClass::Direct(ProbeAgent::Claude) {
                    tracing::info!(
                        target: "composer_probe",
                        agent_id = %self.agent_id,
                        reason = %refusal.reason(),
                        "editor probe's launch-record agent can't be bound"
                    );
                } else {
                    tracing::info!(
                        target: "composer_probe",
                        agent_id = %self.agent_id,
                        reason = %refusal.reason(),
                        "editor probe discovery refused its candidate"
                    );
                }
            }
        }

        /// The `e2e` build's candidate barrier (S-22's assumed interface):
        /// with `DOT_AGENT_DECK_E2E_DISCOVERY_GATE` naming one path component
        /// under the daemon's `HOME` and `<root>/phase` reading `candidate`,
        /// the first candidate this generation's discovery finds is reported
        /// in `<G>.arrived` before it is validated, and validation waits up
        /// to [`DISCOVERY_GATE_WAIT`] for `<G>.release` (`<G>.timed-out` if
        /// it never comes, then validates as usual). A retirement meanwhile
        /// ends the wait at once with `<G>.completed` naming it, and
        /// discovery publishes nothing. It grants nothing: validation runs
        /// whatever the barrier did.
        #[cfg(feature = "e2e")]
        fn discovery_gate(&self, candidate: &Candidate) -> DiscoveryGate {
            if self.gated.swap(true, std::sync::atomic::Ordering::AcqRel) {
                return DiscoveryGate::Off;
            }
            let Some(root) = discovery_gate_root() else {
                return DiscoveryGate::Off;
            };
            let g = self.generation;
            write_gate_marker(
                &root,
                &format!("{g}.arrived"),
                &serde_json::json!({"generation": g, "pid": candidate.pid}),
            );
            let until = Instant::now() + DISCOVERY_GATE_WAIT;
            loop {
                if self.retired() {
                    self.refuse(Refusal::Retired);
                    write_gate_marker(
                        &root,
                        &format!("{g}.completed"),
                        &serde_json::json!({
                            "generation": g,
                            "reason": Refusal::Retired.reason(),
                        }),
                    );
                    return DiscoveryGate::Retired;
                }
                if root.join(format!("{g}.release")).exists() {
                    return DiscoveryGate::Released(root);
                }
                if Instant::now() >= until {
                    write_gate_marker(&root, &format!("{g}.timed-out"), &serde_json::json!({}));
                    return DiscoveryGate::Released(root);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        /// Plan §1.2's permission, once the header latched: with the e2e
        /// assumption's records in the `e2e` build. An armable generation
        /// gets `gen-G`, and one whose file can't be written is inert. One
        /// settler at a time ([`SettleClaim`], Q84): it computes and writes
        /// with no lock held, and publishes the permission with `A` under
        /// the seam lock only if the permission was still pending, so the
        /// identity file is written once, by the one settlement that wins,
        /// and nothing replaces what it published.
        fn settle_permission(&self) {
            if let Some(settling) = self.settling.claim() {
                self.settle_claimed(settling);
            }
        }

        /// [`Self::settle_permission`] under a claim already taken, held
        /// until this returns.
        fn settle_claimed(&self, _settling: super::Settling<'_>) {
            if self.lock().seam.permission() != Permission::Pending {
                return;
            }
            // A wrapper's agent isn't learned yet (Q35-22): pending.
            let Some(agent) = self.agent() else {
                return;
            };
            let agent = &agent;
            let latch = (self.latch)(agent);
            let header = (latch != LatchedRelease::Unseen).then_some(latch);
            let (binding, identity) = match self.bind(agent) {
                Ok(identity) => (Binding::Bound, Some(identity)),
                Err(Some(refusal)) => {
                    self.refuse(refusal);
                    (Binding::Never, None)
                }
                Err(None) => (Binding::Waiting, None),
            };
            let facts = &crate::doorbell_activation::AGENT_FACTS;
            let mut permission = crate::composer_probe::permission(
                facts,
                self.assumed,
                agent,
                header.as_ref(),
                binding,
            );
            // An undeclared wrapper's kind goes in `kind-G` before `gen-G`
            // names its `A` (Q35-22: `kind = learned` to its agent's kind).
            let learned_kind = (self.kind == Kind::Learned)
                .then(|| ProbeAgent::of(agent))
                .flatten();
            if permission == Permission::Armable
                && identity.is_some()
                && let Some(kind) = learned_kind
                && let Err(cause) = self.reader.write_kind(&self.name(), kind)
            {
                tracing::warn!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    ?cause,
                    "editor probe kind not written; the generation stays inert"
                );
                permission = Permission::Inert(InertCause::Unbound);
            }
            if permission == Permission::Armable
                && let Some(identity) = &identity
                && let Err(cause) = self.reader.write_identity(&self.name(), identity)
            {
                tracing::warn!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    ?cause,
                    "editor probe identity not written; the generation stays inert"
                );
                permission = Permission::Inert(InertCause::Unbound);
            }
            // Q35-20 (O-20.7b): the generation's keymap evidence for its
            // release's record, from the sources read before its spawn
            // (A-20d-1b), checked with no lock held: what each admission and
            // settlement compares a fresh read with.
            if permission == Permission::Armable
                && let Some(LatchedRelease::Known(release)) = header.as_ref()
                && let crate::doorbell_activation::Measurement::Verified(probe) =
                    crate::doorbell_activation::editor_probe_for(
                        facts,
                        self.assumed,
                        agent,
                        release,
                    )
            {
                #[cfg(test)]
                self.stamp_park
                    .at(crate::composer_probe::stamp_park::StampPoint::SettleEvidence);
                // The bound agent's own arguments: a direct Codex's `-c`
                // overrides and profile are on its argv, not on the deck's
                // launch line.
                let args = identity
                    .as_ref()
                    .and_then(|a| proc_facts(a.pid))
                    .map(|f| f.argv.get(1..).unwrap_or_default().to_vec());
                // Its working directory, for Codex's project files.
                let cwd = identity
                    .as_ref()
                    .and_then(|a| std::fs::read_link(format!("/proc/{}/cwd", a.pid)).ok());
                // Its environment, which picks the key-binding files.
                let environ = identity.as_ref().and_then(|a| self.bound_environ(a.pid));
                let _ = self.keymap.set(self.keymap_evidence(
                    agent,
                    &probe,
                    environ.as_deref(),
                    args.as_deref(),
                    cwd.as_deref(),
                ));
            }
            let won = {
                let mut inner = self.lock();
                let won = inner.seam.set_permission(permission);
                if won && permission == Permission::Armable {
                    inner.watch.agent = identity;
                    if let Some(kind) = learned_kind {
                        let _ = self.learned_kind.set(kind);
                    }
                }
                won
            };
            if won {
                tracing::info!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    ?permission,
                    "editor probe permission settled"
                );
            }
        }

        /// A decision that came after its record's exit drained: ignored by
        /// the records, logged here with no lock held.
        fn log_late(&self, key: RecordKey, channel: Channel, decided: record::Decision) {
            tracing::warn!(
                target: "composer_probe",
                agent_id = %self.agent_id,
                pid = key.pid,
                ?channel,
                ?decided,
                "editor helper decision after its exit settled; ignored"
            );
        }

        /// Whether the next wait is a scan's period.
        fn active(&self) -> bool {
            let inner = self.lock();
            let count = inner.seam.input().liability_count().unwrap_or(0);
            count > 0
                || self.bell.scan_asked()
                || !inner.watch.pins.is_empty()
                || !inner.watch.exited.is_empty()
                || !inner.watch.open.is_empty()
        }

        /// One pass: permission, scans, markers, exits, drains and kills.
        fn pass(&self) {
            self.settle_permission();
            let (count, agent) = {
                let inner = self.lock();
                (
                    inner.seam.input().liability_count().unwrap_or(0),
                    inner.watch.agent.clone(),
                )
            };
            let mut budget = ATTESTATIONS_PER_PASS;
            if (count > 0 || self.bell.take_scan())
                && let Some(agent) = &agent
            {
                self.scan(agent.pid, &mut budget);
            }
            self.markers(&mut budget);
            self.editors();
            self.exits();
            self.drains(&mut budget);
            self.kills();
            self.recheck_keymap();
        }

        /// Q35-21 (A-20d-1a, O-20.7b): the keymap re-read an `Armed` empty
        /// read's settlement waits for. Which parked reads it settles is read
        /// under R6 first; the keymap is then read with no lock held, after
        /// every one of them parked; and the verdict goes back under R6,
        /// where it settles them only if this generation hasn't retired in
        /// between. Last in the pass, so a read its drains parked is settled
        /// in the same pass.
        fn recheck_keymap(&self) {
            let input = self.input();
            let Some(through) = input.keymap_recheck_due() else {
                return;
            };
            #[cfg(test)]
            self.stamp_park
                .at(crate::composer_probe::stamp_park::StampPoint::KeymapRecheck);
            let keymap = self.keymap();
            // Issue #2620: the screen as it stands now, after the reads
            // parked, which an empty read is bound against.
            let frame = self.screen.get().and_then(|read| read());
            input.settle_keymap_recheck(through, keymap, frame.as_ref(), Instant::now());
        }

        /// The child scan: this instance's helper copies among `A`'s
        /// children, each attested and observed once. A pin a marker made
        /// for one of them is replaced by the scan's, which E2 may signal.
        fn scan(&self, a: u32, budget: &mut u32) {
            for pid in children(a) {
                if exe_id(pid) != Some(self.helper_id) {
                    continue;
                }
                let mut kernel = LinuxKernel::default();
                let Ok(helper) = attest::pin(&mut kernel, Sighting::Pid { pid, start: None })
                else {
                    continue;
                };
                // Pinned, it is still this instance's helper below `A`.
                if helper.stat.ppid != a || exe_id(pid) != Some(self.helper_id) {
                    continue;
                }
                let key = key_of(&helper);
                {
                    let mut inner = self.lock();
                    if inner.seam.input().record(key).is_some() {
                        if inner.watch.pins.get(&key).is_some_and(|p| !p.killable) {
                            hold(&mut inner.watch, key, Arc::new(helper), true);
                        }
                        continue;
                    }
                }
                // A record takes its first attribution and keeps it, so a
                // helper caught before its exec published its argv would be
                // kept `NotOwned(Shape)`, and its `Armed` decision would
                // consume nothing (issue #2243). Look again next pass.
                if !argv_published(pid) {
                    self.bell.scan_later();
                    continue;
                }
                if *budget == 0 {
                    return;
                }
                *budget -= 1;
                let evidence = self.attest(&helper, None);
                let mut inner = self.lock();
                let now = Instant::now();
                match evidence {
                    Some(e) => {
                        let obs =
                            scan_observation(self.generation, e.key, e.attribution, e.birth_floor);
                        if inner.seam.observe(&obs, now).is_ok() && unexited(&inner, key) {
                            hold(&mut inner.watch, key, Arc::new(helper), true);
                        }
                    }
                    None => {
                        let _ = inner.seam.refused(Channel::Scan, None, None, now);
                    }
                }
            }
        }

        /// The markers in `inv/G/`: each one not yet seen is applied and
        /// renamed `.seen`; a name that isn't a marker is left alone.
        fn markers(&self, budget: &mut u32) {
            let name = self.name();
            let Ok((names, more)) = self.reader.markers(&name, MARKER_NAMES_PER_PASS) else {
                return;
            };
            if more {
                let first = !std::mem::replace(&mut self.lock().watch.marker_overflow, true);
                if first {
                    tracing::warn!(
                        target: "composer_probe",
                        agent_id = %self.agent_id,
                        "more editor helper markers than a pass reads"
                    );
                }
            }
            for file in names {
                let Some(marker) = record::parse_marker(&file) else {
                    continue;
                };
                if marker.renamed {
                    continue;
                }
                if *budget == 0 {
                    return;
                }
                self.apply_marker(&name, &file, &marker, budget);
            }
        }

        /// Apply one marker. A marker reports a decision for the process its
        /// name gives; it never makes that process one E2 may signal (Q84):
        /// a pin taken from its name only watches the exit.
        fn apply_marker(&self, name: &str, file: &str, marker: &record::Marker, budget: &mut u32) {
            let known = self.lock().seam.input().record(marker.key);
            let mut kernel = LinuxKernel::default();
            let pinned = attest::pin(
                &mut kernel,
                Sighting::Pid {
                    pid: marker.key.pid,
                    start: Some(marker.key.start),
                },
            );
            let evidence = match (&pinned, &known) {
                // An attributed record takes no second attribution.
                (_, Some(r)) if r.attribution != Attribution::Pending => Some(Evidence {
                    key: marker.key,
                    birth_floor: r.birth_floor,
                    attribution: r.attribution,
                    read: None,
                }),
                (Ok(helper), _) => {
                    *budget = budget.saturating_sub(1);
                    self.attest(helper, None)
                }
                // Exited, with a record: nothing attributed it while alive.
                (Err(_), Some(r)) => Some(Evidence {
                    key: marker.key,
                    birth_floor: r.birth_floor,
                    attribution: Attribution::Unattributable,
                    read: None,
                }),
                (Err(_), None) => None,
            };
            // Stamped before the observer's lock and the generation's: a
            // caller holding either may publish a later stamp first.
            let now = Instant::now();
            #[cfg(test)]
            self.stamp_park
                .at(crate::composer_probe::stamp_park::StampPoint::MarkerStamped);
            let late = {
                let mut inner = self.lock();
                let late = evidence.is_some() && inner.seam.late(marker.key);
                match evidence {
                    Some(e) => {
                        let obs = marker_observation(
                            self.generation,
                            marker,
                            e.attribution,
                            e.birth_floor,
                        );
                        let _ = inner.seam.observe(&obs, now);
                        if let Ok(helper) = pinned
                            && unexited(&inner, marker.key)
                        {
                            hold(&mut inner.watch, marker.key, Arc::new(helper), false);
                        }
                    }
                    None => {
                        let _ =
                            inner
                                .seam
                                .refused(Channel::Marker, Some(marker.decision), None, now);
                    }
                }
                late
            };
            if late {
                self.log_late(marker.key, Channel::Marker, marker.decision);
            }
            if let Err(error) = self.reader.mark_seen(name, file) {
                tracing::debug!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    %error,
                    "editor helper marker not renamed"
                );
            }
        }

        /// Exits: a pinned helper whose pidfd reads ready. Its connections
        /// are told, so each reads until its read deadline; so are those of
        /// a helper with no pin whose own pidfd reads ready (Q85).
        fn exits(&self) {
            let mut inner = self.lock();
            let gone: Vec<RecordKey> = inner
                .watch
                .pins
                .iter()
                .filter(|(_, pin)| exited(pin.fd.pidfd()))
                .map(|(k, _)| *k)
                .collect();
            for key in gone {
                inner.watch.pins.remove(&key);
                let at = Instant::now();
                if inner.seam.exit(key, at, at).is_ok() {
                    inner.watch.exited.insert(key, 0);
                    for departure in inner.watch.open.get(&key).into_iter().flatten() {
                        departure.depart();
                    }
                }
            }
            let Inner { seam, watch } = &mut *inner;
            for (key, peer) in &watch.peers {
                if watch.pins.contains_key(key) {
                    continue;
                }
                let departures = watch.open.get(key).into_iter().flatten();
                let waiting: Vec<&Arc<Departure>> = departures.filter(|d| !d.departed()).collect();
                if !waiting.is_empty() && exited(peer.pidfd()) {
                    for departure in waiting {
                        departure.depart();
                    }
                }
            }
            // A lost connection's mark goes only once nothing can still
            // need it (Q85, Q87): its record drained, or, with no record,
            // its helper exited with no connection open, so no channel can
            // make the record that would inherit it. Never while the helper
            // lives.
            watch
                .unread
                .retain(|key, lost| match seam.input().record(*key) {
                    Some(record) => !record.drained,
                    None => watch.open.contains_key(key) || !exited(lost.helper.pidfd()),
                });
        }

        /// This pass's read of `key`'s markers for its drain: complete only
        /// when the directory read neither failed nor overflowed and every
        /// marker of `key`'s not yet seen was applied within `budget`.
        fn drain_markers(
            &self,
            listing: &std::io::Result<(Vec<String>, bool)>,
            key: RecordKey,
            budget: &mut u32,
        ) -> MarkerRead {
            let name = self.name();
            let Ok((names, more)) = listing else {
                return MarkerRead {
                    mine: Vec::new(),
                    complete: false,
                };
            };
            let mine: Vec<(String, record::Marker)> = names
                .iter()
                .filter_map(|n| record::parse_marker(n).map(|m| (n.clone(), m)))
                .filter(|(_, m)| m.key == key)
                .collect();
            let mut complete = !more;
            for (file, marker) in mine.iter().filter(|(_, m)| !m.renamed) {
                if *budget == 0 {
                    complete = false;
                    break;
                }
                self.apply_marker(&name, file, marker, budget);
            }
            MarkerRead { mine, complete }
        }

        /// Drains (core §2.4, Q84): an exited record settles by its exit only
        /// once every composer connection of its helper finished and this
        /// pass read its markers completely. Otherwise it is rescheduled; a
        /// record still unread after [`super::DRAIN_RETRIES`] passes, or one
        /// a connection ended with bytes unread once its markers are read
        /// (Q85), or any of a generation whose loss overflowed (Q87), gives
        /// up to the uncertain outcome and keeps its markers and its record.
        /// The step is taken from the record's open connections, its loss
        /// and the generation's overflow as they are under the lock the
        /// settlement is committed under (Q91), not as the snapshot before
        /// the marker reads found them: another helper's loss can latch the
        /// overflow while those reads run with no lock held. A settled
        /// one's markers are deleted with no lock held, and it is pruned,
        /// its facts kept, once it may go.
        fn drains(&self, budget: &mut u32) {
            let name = self.name();
            let waiting: Vec<(RecordKey, u32, u32)> = {
                let inner = self.lock();
                inner
                    .watch
                    .exited
                    .iter()
                    .map(|(key, retries)| (*key, open_of(&inner.watch, *key), *retries))
                    .collect()
            };
            if waiting.is_empty() {
                return;
            }
            // The markers again, before any settles by its exit.
            let listing = waiting
                .iter()
                .any(|(_, open, _)| *open == 0)
                .then(|| self.reader.markers(&name, MARKER_NAMES_PER_PASS));
            for (key, open, retries) in waiting {
                let read = match &listing {
                    Some(listing) if open == 0 => self.drain_markers(listing, key, budget),
                    _ => MarkerRead {
                        mine: Vec::new(),
                        complete: false,
                    },
                };
                #[cfg(test)]
                self.parked(key);
                let now = Instant::now();
                let mut inner = self.lock();
                let open = open_of(&inner.watch, key);
                let unread = inner.watch.lost_overflow || inner.watch.unread.contains_key(&key);
                match drain_step(open, read.complete, unread, retries) {
                    DrainStep::Wait => {
                        if let Some(retries) = inner.watch.exited.get_mut(&key) {
                            *retries += 1;
                        }
                    }
                    DrainStep::GiveUp => {
                        inner.watch.exited.remove(&key);
                        inner.watch.unread.remove(&key);
                        let _ = inner.seam.drained_uncertain(key, now);
                        drop(inner);
                        tracing::warn!(
                            target: "composer_probe",
                            agent_id = %self.agent_id,
                            pid = key.pid,
                            open,
                            unread,
                            "editor helper's decision evidence not all read after its exit; \
                             settled as uncertain"
                        );
                    }
                    DrainStep::Settle => {
                        inner.watch.exited.remove(&key);
                        inner.watch.unread.remove(&key);
                        let drained = inner.seam.drained(key, now);
                        drop(inner);
                        let Ok(drained) = drained else {
                            continue;
                        };
                        let deleted = read.mine.iter().all(|(file, m)| {
                            let seen = if m.renamed {
                                file.clone()
                            } else {
                                format!("{file}.seen")
                            };
                            self.reader.remove_marker(&name, file).is_ok()
                                && self.reader.remove_marker(&name, &seen).is_ok()
                        });
                        let mut inner = self.lock();
                        let fact = match inner.seam.prune(key, deleted, Instant::now()) {
                            Ok(Some(last)) => last,
                            _ => inner.seam.input().record_fact(key).unwrap_or(drained.fact),
                        };
                        let facts = &mut inner.watch.facts;
                        facts.retain(|f| f.key != key);
                        if facts.len() == FACTS_KEPT {
                            facts.pop_front();
                        }
                        facts.push_back(fact);
                    }
                }
            }
        }

        /// E2 (core §5.4, Q84): an `Armed` helper alive past its bound, held
        /// by a pin E2 may signal, and still running this instance's helper
        /// copy (its executable read first, its liveness after, so the read
        /// was the pinned process's). Each check after the first is made
        /// with no lock held; one that no longer runs the helper copy is
        /// never signalled.
        fn kills(&self) {
            let due: Vec<(RecordKey, Held)> = {
                let inner = self.lock();
                let now = Instant::now();
                inner
                    .watch
                    .pins
                    .iter()
                    .filter(|(key, pin)| {
                        pin.killable
                            && inner
                                .seam
                                .input()
                                .record(**key)
                                .is_some_and(|r| e2_due(&r, now))
                    })
                    .map(|(key, pin)| (*key, Arc::clone(&pin.fd)))
                    .collect()
            };
            for (key, fd) in due {
                if exe_id(key.pid) != Some(self.helper_id) {
                    if exited(fd.pidfd()) {
                        continue;
                    }
                    if let Some(pin) = self.lock().watch.pins.get_mut(&key) {
                        pin.killable = false;
                    }
                    tracing::warn!(
                        target: "composer_probe",
                        agent_id = %self.agent_id,
                        pid = key.pid,
                        "editor helper alive after its armed bound no longer runs the helper; \
                         not killed"
                    );
                    continue;
                }
                if exited(fd.pidfd()) {
                    continue;
                }
                let killed = kill(fd.pidfd());
                tracing::warn!(
                    target: "composer_probe",
                    agent_id = %self.agent_id,
                    pid = key.pid,
                    killed,
                    "editor helper still alive after its armed bound; killed"
                );
            }
        }
    }

    /// Whether `key` has a record whose exit isn't observed yet: only such a
    /// helper is pinned, so an exit is observed, and drained, once.
    fn unexited(inner: &Inner, key: RecordKey) -> bool {
        inner
            .seam
            .input()
            .record(key)
            .is_some_and(|r| r.exit_observed.is_none())
    }

    /// `key`'s helper's composer connections not finished yet.
    fn open_of(watch: &Watch, key: RecordKey) -> u32 {
        u32::try_from(watch.open.get(&key).map_or(0, Vec::len)).unwrap_or(u32::MAX)
    }

    /// Pin `key`'s helper: a pin E2 may signal replaces one it may not, and
    /// nothing else replaces a pin. The pin is the hold already kept for the
    /// helper (Q87, Q91), its connections', its lost mark's or the pin it
    /// replaces, so a helper is held once however its pin is made; only a
    /// helper held by nothing yet is held by `fresh`.
    fn hold(watch: &mut Watch, key: RecordKey, fresh: Held, killable: bool) {
        match watch.pins.get(&key) {
            Some(pin) if pin.killable || !killable => {}
            _ => {
                let fd = watch.held(key).unwrap_or(fresh);
                watch.pins.insert(key, Pin { fd, killable });
            }
        }
    }

    /// The observer's thread: a pass, then a wait, until the observer goes
    /// or stops, or the generation retires.
    fn run(weak: Weak<Observer>) {
        loop {
            let Some(observer) = weak.upgrade() else {
                return;
            };
            if observer.stopped.load(std::sync::atomic::Ordering::Acquire)
                || observer.lock().seam.input().retired()
            {
                return;
            }
            #[cfg(any(test, feature = "e2e"))]
            let barrier = Arc::clone(&observer.barrier);
            #[cfg(any(test, feature = "e2e"))]
            let Some(running) = barrier.enter() else {
                // Held: wait for a go without keeping the observer alive,
                // then look again at its stop and retirement.
                drop(observer);
                barrier.wait_go(Duration::from_millis(10));
                continue;
            };
            observer.pass();
            #[cfg(any(test, feature = "e2e"))]
            running.finish();
            let wait = if observer.active() {
                SCAN_PERIOD
            } else {
                IDLE_SWEEP
            };
            drop(observer);
            std::thread::park_timeout(wait);
        }
    }

    /// The pin's own `/proc` reads against the real kernel (the audit's
    /// U3-3); the decision over them is `editor_identity_tests`'. Also the
    /// bound agent's environment read, `proc_environ` (the revb21 review's
    /// U3-5).
    #[cfg(test)]
    mod pin_reads {
        use super::*;
        use spec::spec;

        /// A child killed and reaped when it goes, so a failed assertion
        /// leaves nothing running or unreaped (R-DF-U3-02).
        struct Reaped(Option<std::process::Child>);

        impl Reaped {
            fn child(&mut self) -> &mut std::process::Child {
                self.0.as_mut().expect("not yet reaped")
            }
        }

        impl Drop for Reaped {
            fn drop(&mut self) {
                if let Some(child) = self.0.as_mut() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }

        /// How long the test waits for the child's exec, and for its kill to
        /// read as exited: generous, since only a stall reaches it.
        const CHILD_WAIT: Duration = Duration::from_secs(30);

        /// Scenario: The test process stands in for a helper and starts a real child, `sleep` found on `PATH` (the test needs one), killed and reaped by a guard whatever happens. The pin's own reads name it: the children list holds it, its pidfd stat reads the test as its parent and a start no earlier than the test's own, its executable is another file and its pidfd names a live process after the reads, so the decision over those real reads picks it as the editor. Killed and not yet reaped it reads exited and the decision picks nothing; once reaped, its pid no longer pins the process with its start ticks.
        #[spec("inbox/probe/027")]
        #[test]
        fn probe_027_the_pins_proc_reads_name_the_helpers_live_child() {
            let me = std::process::id();
            let mut kernel = LinuxKernel::default();
            let helper = attest::pin(
                &mut kernel,
                Sighting::Pid {
                    pid: me,
                    start: None,
                },
            )
            .expect("the test process pins");
            let helper_key = RecordKey {
                pid: me,
                start: helper.start(),
            };
            let helper_id = exe_id(me).expect("the test's executable");
            let mut child = Reaped(Some(
                std::process::Command::new("sleep")
                    .arg("600")
                    .spawn()
                    .expect("a child: this test needs `sleep` on PATH"),
            ));
            let pid = child.child().id();
            // `sleep` runs once its exec is done: wait for the child's
            // executable to leave the test's.
            let deadline = Instant::now() + CHILD_WAIT;
            while exe_id(pid) == Some(helper_id) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(children(me).contains(&pid), "the children file lists it");
            let facts = child_facts(pid).expect("a live child pins");
            assert_eq!(facts.ppid, me, "its parent, read through its pidfd");
            assert!(facts.start >= helper_key.start, "started after the helper");
            assert!(
                facts.exe.is_some_and(|exe| exe != helper_id),
                "another executable"
            );
            assert!(facts.alive_after, "alive after the reads");
            let alive = || !exited(helper.pidfd());
            assert_eq!(
                super::super::user_editor(helper_key, helper_id, &[pid], child_facts, alive),
                Some(RecordKey {
                    pid,
                    start: facts.start
                }),
                "the editor, by the real reads"
            );
            // Killed, not reaped: a zombie is exited.
            child.child().kill().expect("kill the child");
            let deadline = Instant::now() + CHILD_WAIT;
            while child_facts(pid).is_some_and(|f| f.alive_after) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                child_facts(pid).is_none_or(|f| !f.alive_after),
                "a zombie reads exited"
            );
            assert_eq!(
                super::super::user_editor(helper_key, helper_id, &[pid], child_facts, || {
                    !exited(helper.pidfd())
                }),
                None,
                "no editor once it exited"
            );
            child.0.take().unwrap().wait().expect("reap it");
            // Reaped, its pid is free: it pins nothing, or (reused) another
            // process, whose start ticks aren't the child's.
            assert!(
                child_facts(pid).is_none_or(|f| f.start != facts.start),
                "a reaped pid doesn't pin the reaped child"
            );
        }

        /// `sleep` exec'd with exactly `envp` as its environment: the
        /// arrays are built before the fork, and the child's `pre_exec`
        /// only calls `execve` with them, so the test controls what
        /// `std::process::Command` can't express (a name listed twice, an
        /// entry with no `=`).
        fn sleep_with_environ(envp: &[Vec<u8>]) -> std::io::Result<Reaped> {
            use std::ffi::CString;
            use std::os::unix::process::CommandExt;
            struct Exec {
                _owned: Vec<CString>,
                path: *const libc::c_char,
                argv: Vec<*const libc::c_char>,
                envp: Vec<*const libc::c_char>,
            }
            // SAFETY: the pointers point into `_owned`'s heap buffers, which
            // move with it and are never written; the child only reads them.
            unsafe impl Send for Exec {}
            unsafe impl Sync for Exec {}
            impl Exec {
                /// Returns only when the exec failed.
                fn exec(&self) -> std::io::Error {
                    // SAFETY: null-terminated arrays of NUL-terminated
                    // strings, alive in `self`.
                    unsafe { libc::execve(self.path, self.argv.as_ptr(), self.envp.as_ptr()) };
                    std::io::Error::last_os_error()
                }
            }
            let sleep = std::env::var_os("PATH")
                .and_then(|path| {
                    std::env::split_paths(&path)
                        .map(|dir| dir.join("sleep"))
                        .find(|p| p.is_file())
                })
                .expect("this test needs `sleep` on PATH");
            let path = CString::new(sleep.as_os_str().as_bytes()).unwrap();
            let args = [c"sleep".to_owned(), c"600".to_owned()];
            let vars: Vec<CString> = envp
                .iter()
                .map(|e| CString::new(e.clone()).unwrap())
                .collect();
            let null = std::iter::once(std::ptr::null());
            let exec = Exec {
                path: path.as_ptr(),
                argv: args
                    .iter()
                    .map(|a| a.as_ptr())
                    .chain(null.clone())
                    .collect(),
                envp: vars.iter().map(|v| v.as_ptr()).chain(null).collect(),
                _owned: std::iter::once(path).chain(args).chain(vars).collect(),
            };
            let mut command = std::process::Command::new(&sleep);
            // SAFETY: the hook calls only `execve`, which is
            // async-signal-safe, over arrays built before the fork; it
            // returns only when the exec failed.
            unsafe {
                command.pre_exec(move || Err(exec.exec()));
            }
            let mut child = Reaped(Some(command.spawn()?));
            // Until its exec the child still has the test's environment.
            // And `spawn` returns when the exec closes the CLOEXEC pipe,
            // which the kernel does before it sets the new image's
            // environment bounds: a read in that window sees an empty
            // environ (it failed `probe_014` under load, PR #2727). Every
            // caller passes a non-empty environment, so wait for it too.
            let me = exe_id(std::process::id()).expect("the test's executable");
            let pid = child.0.as_ref().unwrap().id();
            let environ_shown = || {
                let mut byte = [0u8; 1];
                std::fs::File::open(format!("/proc/{pid}/environ"))
                    .and_then(|mut file| file.read(&mut byte))
                    .is_ok_and(|read| read > 0)
            };
            let deadline = Instant::now() + CHILD_WAIT;
            // A child that exited shows no environment either: stop waiting
            // for it, and let the caller's read report what it finds.
            while (exe_id(pid) == Some(me) || !environ_shown())
                && Instant::now() < deadline
                && matches!(child.child().try_wait(), Ok(None))
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(child)
        }

        /// Scenario: Start real `sleep` children with environments the test writes byte for byte, and read each back through `proc_environ`, the read the deck takes of a bound agent's `/proc/<pid>/environ` (the revb21 review's U3-5). Entries come back in order, split at their first `=`, a name listed twice twice, and an entry with no `=` as an empty value, which `HOME` then reads as and Codex's home holds on; an environment of exactly `ENVIRON_BYTES` reads whole and one byte more reads as `None`.
        #[spec("inbox/probe/014")]
        #[test]
        fn probe_014_proc_environ_reads_a_real_childs_environment() {
            use crate::composer_probe::keymap::{Hold, codex_home, environ_lookup};
            let pairs = |environ: Vec<(OsString, OsString)>| -> Vec<(String, String)> {
                environ
                    .into_iter()
                    .map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap()))
                    .collect()
            };
            let owned = |entries: &[&str]| -> Vec<Vec<u8>> {
                entries.iter().map(|e| e.as_bytes().to_vec()).collect()
            };
            let child = sleep_with_environ(&owned(&[
                "DAD_KNOWN=v=1",
                "HOME=/h",
                "DAD_NOEQ",
                "HOME=/other",
                "DAD_EMPTY=",
            ]))
            .expect("spawn sleep");
            let environ = proc_environ(child.0.as_ref().unwrap().id()).expect("read whole");
            assert_eq!(
                pairs(environ.clone()),
                [
                    ("DAD_KNOWN", "v=1"),
                    ("HOME", "/h"),
                    ("DAD_NOEQ", ""),
                    ("HOME", "/other"),
                    ("DAD_EMPTY", ""),
                ]
                .map(|(k, v)| (k.to_string(), v.to_string())),
                "in order, split at the first `=`"
            );
            assert_eq!(
                environ_lookup(&environ).err(),
                Some(Hold::Unmeasured),
                "HOME listed twice with different values"
            );
            drop(child);

            let child = sleep_with_environ(&owned(&["HOME"])).expect("spawn sleep");
            let environ = proc_environ(child.0.as_ref().unwrap().id()).expect("read whole");
            assert_eq!(pairs(environ.clone()), [("HOME".into(), String::new())]);
            let env = environ_lookup(&environ).unwrap();
            assert_eq!(env("HOME"), Some(OsString::new()));
            assert_eq!(codex_home(&env), None, "an empty HOME names no Codex home");
            drop(child);

            // The bound: 16 entries of 64 KiB each, NULs included, is
            // exactly `ENVIRON_BYTES`; each stays under the kernel's
            // per-string limit.
            const ENTRIES: usize = 16;
            let entry = (ENVIRON_BYTES as usize) / ENTRIES;
            let environ_of = |extra: usize| -> Vec<Vec<u8>> {
                (0..ENTRIES)
                    .map(|i| {
                        let mut e = format!("DAD_BIG_{i:02}=").into_bytes();
                        let len = entry - 1 + if i == 0 { extra } else { 0 };
                        e.resize(len, b'x');
                        e
                    })
                    .collect()
            };
            for (extra, whole) in [(0, true), (1, false)] {
                let child = match sleep_with_environ(&environ_of(extra)) {
                    Err(e) if e.raw_os_error() == Some(libc::E2BIG) => {
                        eprintln!("SKIP: this host's argument limit refuses a 1 MiB environment");
                        return;
                    }
                    child => child.expect("spawn sleep"),
                };
                let read = proc_environ(child.0.as_ref().unwrap().id());
                if whole {
                    let read = read.expect("exactly ENVIRON_BYTES reads");
                    assert_eq!(read.len(), ENTRIES);
                    let bytes: usize = read.iter().map(|(k, v)| k.len() + 1 + v.len() + 1).sum();
                    assert_eq!(bytes as u64, ENVIRON_BYTES);
                } else {
                    assert_eq!(read, None, "one byte past ENVIRON_BYTES");
                }
            }
        }
    }

    /// The pass barrier's own hold, against a pass this test runs
    /// (the Q35-20c fix review's U3-2, its audit's U3-4).
    #[cfg(test)]
    mod barrier {
        use super::*;
        use spec::spec;

        /// Scenario: Start a pass on the barrier and, while it runs, ask for a hold from another thread: the hold has set itself but doesn't answer while the pass runs, and answers with it finished once the pass finishes; no pass can start until the go. Ask again while a second pass runs with a short bound: the hold is refused with the pass still running, and stays held.
        #[spec("inbox/probe/079")]
        #[test]
        fn probe_079_a_hold_waits_for_the_running_pass_and_refuses_at_its_bound() {
            let barrier = Arc::new(PassBarrier::default());
            let running = barrier.enter().expect("not held");
            let (answered, answer) = std::sync::mpsc::channel();
            let holder = {
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    answered
                        .send(barrier.hold(true, Duration::from_secs(60)))
                        .unwrap();
                })
            };
            while !barrier.lock().held {
                std::thread::yield_now();
            }
            assert!(
                matches!(
                    answer.recv_timeout(Duration::from_millis(100)),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                ),
                "no answer while the pass runs"
            );
            running.finish();
            let held = answer.recv().unwrap().expect("answered once it finished");
            assert_eq!(
                held,
                Passes {
                    held: true,
                    running: false,
                    finished: 1
                }
            );
            holder.join().unwrap();
            assert!(barrier.enter().is_none(), "no pass starts while held");

            assert_eq!(
                barrier.hold(false, Duration::ZERO),
                Ok(Passes {
                    held: false,
                    running: false,
                    finished: 1
                })
            );
            let _running = barrier.enter().expect("a go lets one start");
            assert_eq!(
                barrier.hold(true, Duration::from_millis(20)),
                Err(Passes {
                    held: true,
                    running: true,
                    finished: 1
                }),
                "refused at its bound, the pass still running"
            );
            assert!(barrier.lock().held, "the hold stays");
        }

        /// Scenario: Start a pass on the barrier and let it panic. It stops running without being counted finished, so a hold asked afterwards answers at once rather than waiting out its bound for a pass that will never finish.
        #[spec("inbox/probe/079")]
        #[test]
        fn probe_079_a_pass_that_panics_leaves_no_hold_waiting() {
            let barrier = PassBarrier::default();
            let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _running = barrier.enter().expect("not held");
                panic!("the pass panics");
            }));
            assert!(unwound.is_err());
            assert_eq!(
                barrier.hold(true, Duration::from_secs(60)),
                Ok(Passes {
                    held: true,
                    running: false,
                    finished: 0
                })
            );
        }
    }
}

#[cfg(test)]
mod editor_identity_tests {
    use super::*;
    use crate::composer_probe::classifier::FileId;
    use spec::spec;

    const HELPER: RecordKey = RecordKey {
        pid: 400,
        start: 1_000,
    };
    const HELPER_COPY: FileId = FileId { dev: 1, ino: 7 };
    const VIM: FileId = FileId { dev: 1, ino: 9 };

    fn child(ppid: u32, start: u64, exe: FileId) -> ChildFacts {
        ChildFacts {
            ppid,
            start,
            exe: Some(exe),
            alive_after: true,
        }
    }

    fn found(facts: ChildFacts, helper_alive: bool) -> Option<RecordKey> {
        user_editor(
            HELPER,
            HELPER_COPY,
            &[401],
            |_| Some(facts),
            || helper_alive,
        )
    }

    /// Scenario: The observer reads the children of a helper whose `Unarmed` decision opened the user's editor. Only a child pinned as the helper's own is the editor: one running another executable, whose parent is the helper and which started after it, read while the helper's pidfd still names it. A child still running the helper copy (forked, not yet exec'd), one read after the helper may have exited (its pid could name another process, whose children aren't the helper's), one whose own pid was reused between its reads, one whose parent isn't the helper and one started before the helper are none of the user's editor.
    #[spec("inbox/probe/027")]
    #[test]
    fn probe_027_the_users_editor_is_the_helpers_pinned_child() {
        let editor = RecordKey {
            pid: 401,
            start: 1_005,
        };
        assert_eq!(found(child(400, 1_005, VIM), true), Some(editor));
        assert_eq!(
            found(child(400, 1_005, HELPER_COPY), true),
            None,
            "forked, not yet exec'd"
        );
        assert_eq!(
            found(child(400, 1_005, VIM), false),
            None,
            "the helper's pid may have been reused while it was read"
        );
        assert_eq!(
            found(
                ChildFacts {
                    alive_after: false,
                    ..child(400, 1_005, VIM)
                },
                true
            ),
            None,
            "the child's executable may be another process's"
        );
        assert_eq!(
            found(child(77, 1_005, VIM), true),
            None,
            "not the helper's child"
        );
        assert_eq!(
            found(child(400, 999, VIM), true),
            None,
            "started before the helper"
        );
        assert_eq!(
            found(
                ChildFacts {
                    exe: None,
                    ..child(400, 1_005, VIM)
                },
                true
            ),
            None,
            "an executable that didn't read"
        );
        assert_eq!(
            user_editor(HELPER, HELPER_COPY, &[401], |_| None, || true),
            None,
            "a child that didn't pin"
        );
    }

    /// Scenario: The helper, a subreaper, has two children that both qualify as its editor: the editor it exec'd, and an orphaned descendant of that editor re-parented to it, which started later but has the lower pid. The observer takes the earliest-started one, the editor itself, whichever order the children are listed in; two that started in the same tick are taken by the lower pid (A-20d-6, the reva21 review's item 5).
    #[spec("inbox/probe/027")]
    #[test]
    fn probe_027_the_earliest_started_qualifying_child_is_the_editor() {
        let facts = |pid: u32| match pid {
            402 => Some(child(400, 1_005, VIM)),
            401 => Some(child(400, 1_050, VIM)),
            403 => Some(child(400, 1_005, VIM)),
            _ => None,
        };
        for children in [&[401, 402][..], &[402, 401]] {
            assert_eq!(
                user_editor(HELPER, HELPER_COPY, children, facts, || true),
                Some(RecordKey {
                    pid: 402,
                    start: 1_005
                }),
                "{children:?}"
            );
        }
        assert_eq!(
            user_editor(HELPER, HELPER_COPY, &[403, 402, 401], facts, || true),
            Some(RecordKey {
                pid: 402,
                start: 1_005
            }),
            "a tie in start goes to the lower pid"
        );
    }
}
