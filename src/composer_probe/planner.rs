//! PRD #1666 part 3 (Q35-16; core §4.2–§4.3 and §4.8, A1 §3.3, A2 §4.4 and
//! §5, A3 §5, C1 rev 9 I-6 and I-9): the two framings of a pane's input, and
//! what each decides.
//!
//! **The logical planner** reads every op at acceptance, in acceptance order,
//! with the input epoch's framing (`super::epoch::GenerationInput`), and
//! decides there, once, what each Ctrl+G candidate in it is. That decision is
//! carried with the op's bytes and never made again from what the ledger
//! says later (A2 §5):
//! - while a segment is open, or a liability is out, a candidate **cuts** the
//!   op: the bytes through it go forward, and the rest is held behind the
//!   segment it opens ([`Cut`]). Only the first cut is found at acceptance;
//!   the rest is read lazily, from the planner's state at the cut, when what
//!   follows it is next released ([`next_cut`]), so a frame full of
//!   candidates costs one node at a time, not one per candidate;
//! - otherwise it is **native**: written as typed, numbered at acceptance,
//!   and the number published before the op reaches the writer ([`Natives`]);
//! - a BEL ending an OSC that is one whole colour reply to a query the ledger
//!   keeps is no candidate at all (D3′, recognised after saturation too).
//!
//! With no liability and no segment, which is every production generation
//! before activation, nothing is ever cut: the planner only numbers.
//!
//! **The physical tracker** ([`Physical`]) reads what the PTY took, one
//! `write(2)` return at a time, on the writer thread, and answers where the
//! written stream is ([`Boundary`], `physical_boundary` in core §12.1): in
//! ground, outside any paste, string or escape sequence; right after a lone
//! ESC; or inside one. A deck line starts only in ground or after a lone ESC
//! (the Escape key: see [`Boundary::Escape`]). It also reports each
//! native candidate to the hazard FIFO as the PTY takes it, by replaying the
//! planner's reading of that op ([`NativeRun`]), not by classifying it again.
//!
//! **The ground wake** ([`Physical::until_line`] for a deck line,
//! [`Physical::until_ground`] for ground itself; I-9) is check, register,
//! recheck, await: the [`Notified`](tokio::sync::futures::Notified) future is
//! pinned and enabled before the recheck, so a return to ground that lands
//! after the recheck and before the first poll still wakes it.
//!
//! Neither tracker is permission for anything: the tracker's agreement with
//! `vt100` on paste mode is this repository's own reading, not how xterm,
//! xterm.js or an agent's input reader treats the bytes (P-PASTE is
//! unmeasured), and this commit lets paste mode suppress no candidate.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use super::framing::{CandidateForm, Framing, Token};

/// Whether `token` is a Ctrl+G candidate, given whether its op was
/// classified at acceptance as one whole colour reply to a query the ledger
/// keeps (D3′): that op's ending BEL is no candidate, every other form
/// everywhere is (core §4.4's safe default).
pub fn is_candidate(token: &Token<'_>, solicited_reply: bool) -> bool {
    token
        .candidate()
        .is_some_and(|c| !(solicited_reply && c.form == CandidateForm::BelEndsOsc))
}

/// Where the planner cut an op: right after the candidate whose last byte is
/// at `at - 1`, with the planner's state there, from which the rest of the op
/// is read when it is next released. `start` is where the candidate began in
/// this op: the last offset before it at which the input framing was in
/// ground, or 0 when the candidate began in an earlier op (Q35-20: a release
/// goes as far as `start`, and the trigger from there through `at` is
/// written alone).
#[derive(Debug, Clone)]
pub struct Cut {
    pub at: usize,
    pub start: usize,
    pub resume: Framing,
}

/// The first cut in `bytes`, read from `start`, a state after a cut: every
/// candidate in the rest of a cut op cuts again (the op's whole-reply
/// classification was made for the op, and its rest is never one).
pub fn next_cut(start: &Framing, bytes: &[u8]) -> Option<Cut> {
    first_cut(start, bytes, false)
}

/// The first cut in `bytes` read from `start`, with `solicited_reply` the
/// op's classification at acceptance.
pub fn first_cut(start: &Framing, bytes: &[u8], solicited_reply: bool) -> Option<Cut> {
    let mut framing = start.clone();
    let mut ground = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        if framing.at_ground() {
            ground = i;
        }
        let mut cut = false;
        framing.feed(byte, |token| cut |= is_candidate(&token, solicited_reply));
        if cut {
            return Some(Cut {
                at: i + 1,
                start: ground,
                resume: framing,
            });
        }
    }
    None
}

/// The native candidates one op carried, numbered at acceptance from
/// `first` to `last`, with the planner's state at the op's start: what the
/// writer thread replays to report each one to the hazard FIFO as the PTY
/// takes it (A1 §3.3, A2 §4.4).
#[derive(Debug, Clone)]
pub struct Natives {
    pub first: u64,
    pub last: u64,
    pub start: Framing,
}

impl Natives {
    /// The run the writer feeds this op's written bytes to.
    pub fn run(self) -> NativeRun {
        NativeRun {
            next: (self.first <= self.last).then_some(self.first),
            last: self.last,
            framing: self.start,
        }
    }
}

/// [`Natives`] being written: the planner's reading of the op, replayed over
/// what the PTY takes.
#[derive(Debug, Clone)]
pub struct NativeRun {
    /// The next candidate's number, `None` once `last` was reported.
    next: Option<u64>,
    last: u64,
    framing: Framing,
}

impl NativeRun {
    /// The PTY took `written`, the op's next bytes: each candidate they
    /// complete, in order, by its number. A candidate past `last` (none,
    /// unless the planner's numbering ran out) isn't reported.
    pub fn written(&mut self, written: &[u8], mut taken: impl FnMut(u64)) {
        for &byte in written {
            let mut completed = 0usize;
            self.framing.feed(byte, |token| {
                completed += usize::from(is_candidate(&token, false))
            });
            for _ in 0..completed {
                if let Some(seq) = self.next {
                    taken(seq);
                    self.next = seq.checked_add(1).filter(|&n| n <= self.last);
                }
            }
        }
    }
}

/// Where [`Physical::until_pausing`] has got to, for a test that moves the
/// tracker between its steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeAt {
    /// The first check found the stream short of what was waited for;
    /// nothing is registered.
    Checked,
    /// The waiter is registered (enabled); the recheck is next.
    Registered,
    /// The recheck found the stream still short; the first poll is next.
    Rechecked,
}

/// Where the bytes the PTY took leave a pane's input (`physical_boundary`,
/// core §12.1), from least to most settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Boundary {
    /// Inside an escape sequence, a string or a paste.
    Inside,
    /// Right after a lone ESC: the Escape key, which an agent's reader takes
    /// as such once its own wait for a following byte runs out, or the start
    /// of a sequence the user hasn't finished. Not ground, so it admits no
    /// probe (core §4.8). A deck line may start here, as one could before
    /// Q35-16: users press Escape alone to interrupt an agent, and holding
    /// every ring until their next key would make the doorbell wait after
    /// each interrupt, not rarely (`inbox/doorbell/019`).
    ///
    /// **An accepted exception, with a residual (the Q35-16 review fix;
    /// both reviewers and the orchestrator accepted it).** A lone ESC isn't
    /// certainly the Escape key. It can be the first half of a key whose
    /// terminal sends ESC and the rest separately, an Alt+key (ESC then the
    /// key's byte, a multibyte character's included) or a sequence split
    /// across frames; and before the agent's own ESC timeout runs out, its
    /// reader can take the deck's first byte as Alt+that byte. So a deck line
    /// started here can lose its first byte to such a key, or turn it into
    /// one. That is the behaviour before Q35-16, kept for doorbell lines
    /// only: a probe never starts here, and Q35-19's probes use the strict
    /// ground predicate ([`Physical::until_ground`], [`Framing::at_ground`]),
    /// never [`Physical::until_line`] or [`Self::line_may_start`], which are
    /// no permission to probe. The one narrowing (issue #2385, the
    /// maintainer's decision of 2026-12-08): a lone ESC that has stood alone
    /// for [`LONE_ESCAPE_SETTLED`] admits a probe ([`Self::for_probe`]).
    Escape,
    /// In ground, outside any paste, string or escape sequence.
    Ground,
}

/// Issue #2385 (narrowing Q35-16, the maintainer's decision of 2026-12-08):
/// how long a lone ESC must stand with nothing written after it before a
/// probe may start behind it ([`Boundary::for_probe`]).
///
/// The hazard Q35-16 guards is a probe's Ctrl+G pairing with the ESC: the
/// agent's reader taking them as one key while it still waits for the rest
/// of a sequence the ESC may begin. Claude Code stops waiting after 50 ms, or
/// 2 s for what may be a terminal's reply ([`InputGrammar`]); a key's bytes
/// reach the pane in one write from a deck client. Ten seconds is five times
/// the longest of those waits, so by then the reader has long taken the ESC as
/// the Escape key. Without it, an Escape that interrupted a turn left the box
/// touched with no check able to read it, so the doorbell waited for the
/// user's next key. A sequence the user leaves open past the ESC is not
/// narrowed: it holds the deck's lines until a key ends it (Q87).
///
/// The residual (PR #2739 review): the bound is time since the PTY took the
/// ESC, not proof the reader drained it. A reader that hasn't read its input
/// for ten seconds is a stalled agent; there a Ctrl+G behind the ESC can still
/// arrive as one key, the probe then gets no editor request, and it fails
/// on its own schedule, typing nothing into the box.
pub const LONE_ESCAPE_SETTLED: Duration = Duration::from_secs(10);

impl Boundary {
    /// The boundary a probe is admitted on (core §4.8, Q35-16 as narrowed by
    /// issue #2385): ground for a lone ESC that has stood alone since
    /// `escape_since` for [`LONE_ESCAPE_SETTLED`] at `now`, otherwise `self`.
    /// A doorbell line's own start ([`Self::line_may_start`]) is unchanged.
    pub fn for_probe(self, escape_since: Option<Instant>, now: Instant) -> Self {
        match (self, escape_since) {
            (Self::Escape, Some(since))
                if now.saturating_duration_since(since) >= LONE_ESCAPE_SETTLED =>
            {
                Self::Ground
            }
            _ => self,
        }
    }

    /// Where `framing`'s stream ends.
    pub fn of(framing: &Framing) -> Self {
        if framing.at_ground() {
            Self::Ground
        } else if framing.escape_pending() {
            Self::Escape
        } else {
            Self::Inside
        }
    }

    /// Whether one of the deck's own lines may start here (core §4.8, with
    /// the lone-ESC exception above).
    pub fn line_may_start(self) -> bool {
        self >= Self::Escape
    }
}

/// The physical boundary a pane's writer thread keeps: where the bytes the
/// PTY took so far leave the stream. Set only by the writer thread; read and
/// waited on by anyone.
#[derive(Debug)]
pub struct Physical {
    boundary: AtomicU8,
    /// Issue #2385: when the last write that left the stream at
    /// [`Boundary::Escape`] returned, while it still is; set and read under
    /// this lock together with the boundary ([`Self::probe_boundary`]).
    escape_since: Mutex<Option<Instant>>,
    wake: Notify,
}

impl Default for Physical {
    fn default() -> Self {
        Self {
            boundary: AtomicU8::new(Boundary::Ground as u8),
            escape_since: Mutex::new(None),
            wake: Notify::new(),
        }
    }
}

impl Physical {
    /// Where the written stream is now.
    pub fn boundary(&self) -> Boundary {
        match self.boundary.load(Ordering::SeqCst) {
            b if b == Boundary::Ground as u8 => Boundary::Ground,
            b if b == Boundary::Escape as u8 => Boundary::Escape,
            _ => Boundary::Inside,
        }
    }

    /// Whether the written stream is in ground.
    pub fn at_ground(&self) -> bool {
        self.boundary() == Boundary::Ground
    }

    /// The writer thread's report of where the stream is after a write
    /// returned. A move to a more settled boundary wakes every waiter
    /// registered before it.
    pub fn set(&self, boundary: Boundary) {
        self.set_at(boundary, Instant::now());
    }

    /// [`Self::set`] for a write that returned at `now`.
    pub fn set_at(&self, boundary: Boundary, now: Instant) {
        let was = {
            let mut since = self.escape_since.lock().unwrap_or_else(|e| e.into_inner());
            *since = (boundary == Boundary::Escape).then_some(now);
            self.boundary.swap(boundary as u8, Ordering::SeqCst)
        };
        if (boundary as u8) > was {
            self.wake.notify_waiters();
        }
    }

    /// Issue #2385: the boundary a probe is admitted on at `now`
    /// ([`Boundary::for_probe`]).
    pub fn probe_boundary(&self, now: Instant) -> Boundary {
        let since = self.escape_since.lock().unwrap_or_else(|e| e.into_inner());
        self.boundary().for_probe(*since, now)
    }

    /// Issue #2385: when a lone ESC the stream now sits after will have
    /// stood alone long enough to admit a probe
    /// ([`LONE_ESCAPE_SETTLED`]); `None` when the stream isn't after one.
    pub fn lone_escape_settles_at(&self) -> Option<Instant> {
        let since = self.escape_since.lock().unwrap_or_else(|e| e.into_inner());
        (self.boundary() == Boundary::Escape)
            .then_some(*since)
            .flatten()
            .map(|since| since + LONE_ESCAPE_SETTLED)
    }

    /// Resolve once the written stream is in ground: at once when it is
    /// already (I-9).
    pub async fn until_ground(&self) {
        self.until_pausing(|b| b == Boundary::Ground, |_| {}).await
    }

    /// Resolve once a deck line may start ([`Boundary::line_may_start`]): at
    /// once when it may already (I-9).
    pub async fn until_line(&self) {
        self.until_pausing(Boundary::line_may_start, |_| {}).await
    }

    /// Wait until `ok` holds of the boundary: check, register (the
    /// `Notified` future pinned and enabled), recheck, then await; calling
    /// `at` at each step, for tests.
    pub async fn until_pausing(&self, ok: impl Fn(Boundary) -> bool, mut at: impl FnMut(WakeAt)) {
        loop {
            if ok(self.boundary()) {
                return;
            }
            at(WakeAt::Checked);
            let notified = self.wake.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            at(WakeAt::Registered);
            if ok(self.boundary()) {
                return;
            }
            at(WakeAt::Rechecked);
            notified.await;
        }
    }
}

/// How an agent's own input reader frames what it reads, as far as the
/// physical tracker follows it (Q83).
///
/// Only bytes the agent's reader ends a sequence on are followed, never its
/// clock. Claude Code also drops an unfinished sequence by itself once no
/// input comes for 50 ms (2 s for one that may be a terminal's reply), but
/// the deck sees only its own write return, not the agent's reader take the
/// bytes: no margin on that clock bounds a reader, relay or timer running
/// late, and a deck byte written after it could still land inside the
/// sequence. So a sequence the user leaves open holds the deck's lines until
/// a key ends it, under either grammar (Q87, the user's decision).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InputGrammar {
    /// The tracker's own framing: a sequence stays open until a byte ends it.
    /// Every agent and release whose reader wasn't read from source.
    #[default]
    Strict,
    /// Claude Code 2.1.310 and 2.1.312's key tokenizer, read from their
    /// bundled source (the Q83 source study):
    /// - a C0 other than ESC inside a CSI aborts it, and is read from ground
    ///   (an SS3 already ends at one in the strict framing);
    /// - a BEL ends a DCS or APC string, as it ends an OSC in both grammars.
    ///
    /// Its other string endings (ST, CAN, SUB, an ESC opening another
    /// sequence) are the strict framing's too, and an ordinary C0 stays
    /// inside a string in both. The tokenizer takes `ESC ^` and `ESC X` as
    /// whole keys and drops an APC early unless its prefix is a graphics
    /// reply; the tracker keeps those strings open, the conservative
    /// direction.
    ClaudeMeasured,
}

impl InputGrammar {
    /// The grammar of `agent`'s `release`: the measured one only for the
    /// releases read from source. `Version`'s equality includes its
    /// pre-release and build, so a tagged 2.1.310 (`-beta.1`, `+abc`) is
    /// none of them and reads strictly (issue #2128).
    pub fn of(agent: &crate::event::AgentType, release: &semver::Version) -> Self {
        let measured = [
            semver::Version::new(2, 1, 310),
            semver::Version::new(2, 1, 312),
        ];
        if *agent == crate::event::AgentType::ClaudeCode && measured.contains(release) {
            Self::ClaudeMeasured
        } else {
            Self::Strict
        }
    }

    /// The grammar of a generation spawned as `agent`, from what its release
    /// capture latched for that agent: [`Self::of`] for a release known for
    /// it, and strict for anything else, a conflicting header, another
    /// agent's header or none included.
    ///
    /// The latch is about the process that drew the header, at capture time.
    /// It is no proof that the same parser reads the input later: a
    /// generation that replaces its process in place after the window closed
    /// keeps the grammar its first process latched.
    pub fn latched(
        agent: Option<&crate::event::AgentType>,
        latched: impl FnOnce(&crate::event::AgentType) -> crate::doorbell_activation::LatchedRelease,
    ) -> Self {
        match agent.map(|agent| (agent, latched(agent))) {
            Some((agent, crate::doorbell_activation::LatchedRelease::Known(release))) => {
                Self::of(agent, &release)
            }
            _ => Self::Strict,
        }
    }
}

/// The writer thread's own tracker: the input framing over the bytes the PTY
/// took, publishing its boundary to [`Physical`].
#[derive(Debug, Default)]
pub struct PhysicalTracker {
    framing: Framing,
    /// Issue #2385: when the last write that left the stream at a lone ESC
    /// returned, while it still is.
    escape_since: Option<Instant>,
}

impl PhysicalTracker {
    /// The PTY took `written`, read with the strict grammar.
    pub fn written(&mut self, written: &[u8], physical: &Physical) {
        self.written_as(written, physical, InputGrammar::Strict);
    }

    /// The PTY took `written`, read as `grammar` reads it (Q83). A grammar
    /// that moves between writes reads only the bytes after the move its way:
    /// what was taken before stays as it was read. So input typed before the
    /// release latched was read strictly, and an `ESC [` then Ctrl+U typed
    /// before Claude Code drew its header holds the deck's lines until a key
    /// ends the CSI, as for every release but 2.1.310 and 2.1.312 (the strict
    /// grammar): the conservative direction, left so on purpose.
    pub fn written_as(&mut self, written: &[u8], physical: &Physical, grammar: InputGrammar) {
        if written.is_empty() {
            return;
        }
        let measured = grammar == InputGrammar::ClaudeMeasured;
        for &byte in written {
            if measured && byte < 0x20 && byte != 0x1b && self.framing.in_csi() {
                self.framing.abandon();
            } else if measured && byte == 0x07 && self.framing.in_dcs_or_apc() {
                // The BEL is the string's last byte.
                self.framing.abandon();
                continue;
            }
            self.framing.feed(byte, |_| {});
        }
        let boundary = Boundary::of(&self.framing);
        let now = Instant::now();
        self.escape_since = (boundary == Boundary::Escape).then_some(now);
        physical.set_at(boundary, now);
    }

    /// Where the bytes taken so far end.
    pub fn boundary(&self) -> Boundary {
        Boundary::of(&self.framing)
    }

    /// Issue #2385: when the last write that left the stream at a lone ESC
    /// returned, while it still is ([`Boundary::for_probe`]).
    pub fn escape_since(&self) -> Option<Instant> {
        self.escape_since
    }
}

#[cfg(test)]
mod lone_escape_tests {
    use super::*;

    /// Issue #2385 (Q35-16 as narrowed): a lone ESC admits a probe only once
    /// it has stood alone for [`LONE_ESCAPE_SETTLED`]; ground and an open
    /// sequence read as they are, and a doorbell line's start is unchanged.
    #[test]
    fn a_lone_escape_admits_a_probe_only_once_it_has_stood_alone() {
        let t0 = Instant::now();
        let settled = t0 + LONE_ESCAPE_SETTLED;
        let just_before = settled - Duration::from_millis(1);
        assert_eq!(
            Boundary::Escape.for_probe(Some(t0), just_before),
            Boundary::Escape
        );
        assert_eq!(
            Boundary::Escape.for_probe(Some(t0), settled),
            Boundary::Ground
        );
        assert_eq!(
            Boundary::Escape.for_probe(None, settled),
            Boundary::Escape,
            "no time known, no narrowing"
        );
        assert_eq!(
            Boundary::Inside.for_probe(Some(t0), settled),
            Boundary::Inside,
            "an open sequence is never narrowed (Q87)"
        );
        assert_eq!(Boundary::Ground.for_probe(None, t0), Boundary::Ground);

        // The physical boundary: an ESC written, then nothing.
        let physical = Physical::default();
        physical.set_at(Boundary::Escape, t0);
        assert_eq!(physical.boundary(), Boundary::Escape);
        assert!(physical.boundary().line_may_start());
        assert_eq!(physical.probe_boundary(just_before), Boundary::Escape);
        assert_eq!(physical.probe_boundary(settled), Boundary::Ground);
        assert_eq!(
            physical.lone_escape_settles_at(),
            Some(settled),
            "a check refused before then is due again then"
        );
        // Another write that ends at a lone ESC starts the wait again.
        physical.set_at(Boundary::Escape, settled);
        assert_eq!(
            physical.probe_boundary(settled + Duration::from_secs(1)),
            Boundary::Escape
        );
        // Ground forgets the ESC; an open sequence is never narrowed.
        physical.set_at(Boundary::Ground, settled);
        assert_eq!(physical.lone_escape_settles_at(), None);
        physical.set_at(Boundary::Inside, settled);
        assert_eq!(
            physical.probe_boundary(settled + LONE_ESCAPE_SETTLED * 2),
            Boundary::Inside
        );

        // The writer thread's tracker records when the ESC was written.
        let mut tracker = PhysicalTracker::default();
        let physical = Physical::default();
        tracker.written(b"\x1b", &physical);
        assert_eq!(tracker.boundary(), Boundary::Escape);
        let since = tracker.escape_since().expect("a lone ESC records its time");
        assert_eq!(
            Boundary::Escape.for_probe(Some(since), since + LONE_ESCAPE_SETTLED),
            Boundary::Ground
        );
        tracker.written(b"a", &physical);
        assert_eq!(tracker.escape_since(), None);
        assert_eq!(physical.probe_boundary(Instant::now()), Boundary::Ground);
    }
}
