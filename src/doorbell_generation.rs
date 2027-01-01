//! PRD #1666 part 3, round 5-wake (plan §1.3, §3.4′, §4.4, §4.6): one
//! generation's doorbell state, and what the doorbell's admission reads from
//! it.
//!
//! A generation (an agent id) owns its [`LatchCell`], its checked attempt
//! numbers and its attempt ring for as long as it lives. The hook arm moves
//! the cell on receipt of exact ring evidence ([`GenerationDoorbell::evidence`]),
//! the user's own submit or clear lifts a suspension
//! ([`GenerationDoorbell::user_cleared`]), and retirement makes the cell
//! absorbing. A successor in the same pane is a new generation with its own.
//!
//! The admission's other inputs that belong to the generation are here too:
//! the input-mode evidence of an unwrapped pane, read from the deck's own PTY
//! master; the first-ring settle anchor; and the activation verdict for the
//! generation's effective agent type and latched release, against the
//! recorded measurements.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::composer_probe::ring_keys::CodexRingKeys;
use crate::doorbell_activation::{Activation, AgentFacts, LatchedRelease, NoGo, activation};
use crate::doorbell_switch::DoorbellSwitch;
use crate::doorbell_txn::{AttemptCounter, AttemptRing, Latch, LatchCell, Leftover, RingToken};
use crate::event::AgentType;

/// The verdict for a generation of `agent` whose header latched `latch`
/// (plan §4.6), under the generation's doorbell `switch`: with no effective
/// agent type yet there is no profile to type under (`unknown_agent`); an
/// agent the user turned the doorbell off for is `turned_off` whatever its
/// screen shows; otherwise the activation table over the agents' facts.
pub fn generation_activation<'a>(
    facts: &[AgentFacts<'a>],
    agent: Option<&AgentType>,
    latch: &LatchedRelease,
    switch: &DoorbellSwitch,
) -> Activation<'a> {
    let Some(agent) = agent.filter(|a| **a != AgentType::None) else {
        return Activation::NoGo(NoGo::UnknownAgent);
    };
    if !switch.allows(agent) {
        return Activation::NoGo(NoGo::TurnedOff);
    }
    activation(facts, agent, latch)
}

/// The clause a verdict holds a generation with, `None` for `Go`.
pub fn refused_clause(verdict: &Activation<'_>) -> Option<&'static str> {
    match verdict {
        Activation::NoGo(no_go) => Some(no_go.clause()),
        Activation::Go { .. } => None,
    }
}

/// PRD #2662 M3: a generation whose terminal is on an agent host, as its
/// doorbell reads it: the host attests the terminal's mode and the
/// keystrokes it wrote, since this machine has neither the PTY master nor
/// the PTY ([`crate::agent_link::remote_pty`] implements it).
pub trait RemoteTerminal: Send + Sync {
    /// The terminal's input-mode evidence now: `Ok` when a fresh answer of
    /// the host's reads `ICANON` and `ECHO` both clear.
    fn mode_now(&self) -> Result<(), crate::input_mode::ModeClause>;
    /// `ICANON` as a fresh answer read it.
    fn canonical(&self) -> Option<bool>;
    /// Where the keystrokes sent so far end, on the live connection; `None`
    /// while the link is down.
    fn input_mark(&self) -> Option<InputMark>;
    /// Whether the host has written everything up to `mark` into the
    /// agent's terminal, on the same connection.
    fn input_settled(&self, mark: InputMark) -> InputSettled;
    /// What the host finds of this generation's Codex key bindings when it
    /// is asked now; `None` where it gives no answer. It waits for one.
    fn ring_keys(&self) -> Option<crate::agent_link::frame::RingKeys>;
}

/// The keystrokes sent to a remote terminal so far, and the connection they
/// were sent on ([`RemoteTerminal::input_mark`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputMark {
    pub sent: u64,
    pub connection: u64,
    /// The host's count of keystrokes it discarded, unwritten, when these
    /// were sent: one past it means some of them may be among them.
    pub discarded: u64,
}

/// What became of keystrokes up to an [`InputMark`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSettled {
    /// The host wrote them to the agent's terminal.
    Done,
    /// Not confirmed yet.
    Pending,
    /// The link was cut, or the generation ended, before the host confirmed
    /// them, or the host discarded keystrokes since they were sent: whether
    /// they reach the agent is not known here.
    Cut,
}

/// How long Codex's empty ready composer must have stood since the last
/// frame that showed a dialog before the doorbell checks its box or rings
/// (PRD #2905, [`DialogQuiet`]).
pub const DIALOG_QUIET: Duration = Duration::from_secs(1);

/// What one Clean frame showed, for [`DialogQuiet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    /// A dialog, measured or not (Codex's hooks browser included).
    Dialog,
    /// The empty ready composer.
    Ready,
    /// Anything else: a frame that is not Clean, a working agent, a box
    /// showing text.
    Other,
}

impl Shown {
    /// What `frame` shows. Read from a frame whose `touched` is unset, it
    /// says what the screen shows alone: the hold after a dialog is about
    /// the screen, and the person's answer to a dialog is a key that touches
    /// the box.
    pub fn of(frame: &crate::doorbell_txn::Frame) -> Self {
        if !frame.clean {
            Self::Other
        } else if frame.dialog.is_some() {
            Self::Dialog
        } else if frame.empty_and_ready() {
            Self::Ready
        } else {
            Self::Other
        }
    }
}

/// The doorbell's hold after a Codex dialog (PRD #2905). Codex 0.178.0 draws
/// its ready composer for a moment between a start-up question and the hooks
/// browser that the question's **Review hooks** opens, so a box check, a ring
/// or a typed press admitted on that moment types into the browser as it
/// opens, where `t` trusts hooks and a space turns one off. So, for Codex,
/// none of them is admitted until the empty ready composer has stood for
/// [`DIALOG_QUIET`] since the last frame that showed a dialog; a dialog frame
/// in between starts the wait again. It is keyed on what the frames show, not
/// on one dialog's exit, so it also holds over a browser that opens, closes
/// and opens again.
///
/// Frames are read when the doorbell's tick looks while a message is queued,
/// when the typed driver looks while a press waits, and at the admission of
/// each ring, press and box check, so a dialog drawn and gone between two
/// looks is not seen. A composer is dated from the output that drew it: the
/// first time it is read after a dialog (or ever), its wait starts at the
/// pane's last output, so a composer that has stood still for a while waits
/// for nothing, and one drawn just now, right after the question was
/// answered, waits the full second, over twice the longest gap the review
/// read between that composer and the browser (20 to 440 ms). That is a
/// measurement, not a bound: a browser slower than the hold is not covered.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DialogQuiet {
    /// When the empty ready composer has been read since, with no dialog read
    /// after it; `None` after a dialog, and before the first read.
    ready_since: Option<u64>,
}

impl DialogQuiet {
    /// Notes a frame read at `now_ns` that showed `shown`, drawn by output
    /// pushed at `drawn_ns` (the pane's last output when the frame was read).
    /// `true` while the hold stands: on a dialog, and on the empty ready
    /// composer less than [`DIALOG_QUIET`] after it was first read. Any
    /// other frame holds nothing and leaves the wait as it was: whatever
    /// else keeps the doorbell off it does that.
    pub fn observe(&mut self, shown: Shown, drawn_ns: u64, now_ns: u64) -> bool {
        match shown {
            Shown::Dialog => {
                self.ready_since = None;
                true
            }
            Shown::Other => false,
            Shown::Ready => {
                let since = *self.ready_since.get_or_insert(drawn_ns.min(now_ns));
                let quiet = u64::try_from(DIALOG_QUIET.as_nanos()).unwrap_or(u64::MAX);
                now_ns.saturating_sub(since) < quiet
            }
        }
    }
}

/// How long after an attempt gave up the deck takes back what it left in the
/// box, and how long after each time that did not work; the last for every
/// later one.
const TAKE_BACK_AFTER: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(15),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
];

/// What the generation's last attempt left in the box, to be taken back.
#[derive(Debug, Clone)]
pub(crate) struct LeftInBox {
    pub(crate) left: Leftover,
    /// The box's input epoch at that attempt's admission, which the
    /// reconcile after a withdrawal compares with.
    pub(crate) admitted_epoch: u64,
    tries: usize,
    not_before: Instant,
}

/// One generation's doorbell state. See the module documentation.
pub struct GenerationDoorbell {
    cell: LatchCell,
    counter: AttemptCounter,
    ring: AttemptRing,
    /// The pane's child is the deck's wrapper, which reports the agent's
    /// input mode itself: the master's own termios say nothing about it.
    wrapped: bool,
    /// A duplicate of the pane's PTY master, for an unwrapped pane's
    /// input-mode reads (plan §1.3): the deck's PTY slave is the agent's
    /// terminal, so the master's line discipline is the agent's.
    #[cfg(unix)]
    master: Option<std::os::fd::OwnedFd>,
    /// Where the pane's input mode is read on Windows, once its program runs
    /// (PRD #2828).
    #[cfg(windows)]
    mode_pane: OnceLock<crate::console_mode::Pane>,
    /// An unwrapped generation's settle anchor: when its first Clean frame
    /// showed the empty ready composer, `CLOCK_MONOTONIC` nanoseconds. Set
    /// once.
    unwrapped_anchor: OnceLock<u64>,
    /// A first attempt was admitted: later rings do not wait for the settle
    /// window (plan §4.4).
    first_admitted: AtomicBool,
    /// PRD #211: the last ring that wrote used the misrendered-echo
    /// withdrawal ([`crate::doorbell_txn::Txn::allow_gap_withdrawal`]), so
    /// the next one may not: a second misrendered echo in a row stays
    /// suspended rather than withdrawing and ringing again.
    gap_withdrawn: AtomicBool,
    /// Where a terminal's reports reach a ring that holds the writer.
    pub(crate) reports: crate::agent_pty::ReportLane,
    /// The e2e build's stand-in editor's executable and the stand-in profile
    /// selected for this generation, when one was.
    #[cfg(feature = "e2e")]
    standin: Option<(
        std::path::PathBuf,
        &'static crate::doorbell_screen::ScreenProfile,
    )>,
    /// What to do when a move outside a transaction (the hook arm's
    /// evidence, the user's own clear) changed the cell: the registry asks
    /// for the generation's re-projection.
    on_moved: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// The per-agent doorbell switch as the daemon read it when it started
    /// this generation ([`crate::doorbell_switch::at_spawn`]).
    switch: DoorbellSwitch,
    /// PRD #2662 M3: the generation's terminal is on an agent host.
    remote: Option<std::sync::Arc<dyn RemoteTerminal>>,
    /// PRD #2905: the hold after a Codex dialog.
    dialog_quiet: Mutex<DialogQuiet>,
    /// What the last attempt may have left in the agent's box.
    left_in_box: Mutex<Option<LeftInBox>>,
    /// Issue #2956: the key bindings of the Codex this generation runs, if
    /// it runs one, as the ring checks them.
    ring_keys: Option<Arc<CodexRingKeys>>,
    /// Issue #2995: the claim of the job that writes the first byte of the
    /// ring now holding the writer, once that job is queued.
    first_job: Mutex<Option<Arc<crate::doorbell_txn::JobClaim>>>,
    /// Issue #2997: the paste of the typed press that has the writer, kept
    /// apart from a ring's [`Self::first_job`].
    press_paste: Mutex<Option<Arc<crate::doorbell_txn::JobClaim>>>,
}

impl LeftInBox {
    /// Whether it is time to take it back.
    pub(crate) fn due(&self, now: Instant) -> bool {
        now >= self.not_before
    }
}

impl std::fmt::Debug for GenerationDoorbell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationDoorbell")
            .field("cell", &self.cell.load())
            .field("wrapped", &self.wrapped)
            .field("unwrapped_anchor", &self.unwrapped_anchor.get())
            .finish()
    }
}

impl GenerationDoorbell {
    /// A generation's state at spawn. `master` is the raw descriptor of the
    /// pane's PTY master, duplicated here so a read never races the master's
    /// close.
    pub fn new(wrapped: bool, #[cfg(unix)] master: Option<std::os::fd::RawFd>) -> Self {
        Self {
            cell: LatchCell::default(),
            counter: AttemptCounter::default(),
            ring: AttemptRing::default(),
            wrapped,
            #[cfg(unix)]
            master: master.and_then(duplicate),
            #[cfg(windows)]
            mode_pane: OnceLock::new(),
            unwrapped_anchor: OnceLock::new(),
            first_admitted: AtomicBool::new(false),
            gap_withdrawn: AtomicBool::new(false),
            reports: crate::agent_pty::ReportLane::default(),
            #[cfg(feature = "e2e")]
            standin: None,
            on_moved: OnceLock::new(),
            switch: DoorbellSwitch::default(),
            remote: None,
            dialog_quiet: Mutex::new(DialogQuiet::default()),
            left_in_box: Mutex::new(None),
            ring_keys: None,
            first_job: Mutex::new(None),
            press_paste: Mutex::new(None),
        }
    }

    /// Issue #2995: a ring took the writer and has written nothing.
    pub fn ring_took_writer(&self) {
        *self.first_job.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Issue #2995: the ring holding the writer is about to queue a job. The
    /// first one the writer starts is the ring's first byte.
    pub fn ring_queues(&self, claim: &Arc<crate::doorbell_txn::JobClaim>) {
        let mut first = self.first_job.lock().unwrap_or_else(|e| e.into_inner());
        if first.as_ref().is_none_or(|job| job.started_at().is_none()) {
            *first = Some(Arc::clone(claim));
        }
    }

    /// Issue #2995: when the ring holding the writer wrote its first byte, or
    /// the moment before; `None` while it has written nothing.
    pub fn ring_first_byte_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.first_job
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()?
            .started_at()
    }

    /// Issue #2997: a typed press took the writer and has written nothing
    /// (`None`), or is about to queue its paste.
    pub fn press_pastes(&self, claim: Option<&Arc<crate::doorbell_txn::JobClaim>>) {
        *self.press_paste.lock().unwrap_or_else(|e| e.into_inner()) = claim.cloned();
    }

    /// Issue #2997: when the typed press holding the writer wrote its first
    /// byte, or the moment before; `None` while it has written nothing, and
    /// when the lock is held at this instant: the writer thread asks.
    pub fn press_first_byte_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.press_paste.try_lock().ok()?.as_ref()?.started_at()
    }

    /// This generation with the key-binding check of its launch.
    pub fn with_ring_keys(mut self, keys: Arc<CodexRingKeys>) -> Self {
        self.ring_keys = Some(keys);
        self
    }

    /// The key-binding check a ring of a Codex runs first; `None` for a
    /// generation built without one, whose bindings nobody can read.
    pub fn ring_keys(&self) -> Option<&Arc<CodexRingKeys>> {
        self.ring_keys.as_ref()
    }

    /// PRD #2662 M3: this generation's terminal is `remote`'s, on an agent
    /// host: its input-mode evidence and its writes are the host's, and the
    /// key bindings its Codex loads are read there.
    pub fn with_remote(mut self, remote: Option<std::sync::Arc<dyn RemoteTerminal>>) -> Self {
        if let Some(remote) = remote.clone() {
            let keys = CodexRingKeys::of_host(move || remote.ring_keys());
            self.ring_keys = Some(Arc::new(keys));
        }
        self.remote = remote;
        self
    }

    /// The agent host's terminal, for a generation that runs on one.
    pub fn remote(&self) -> Option<&std::sync::Arc<dyn RemoteTerminal>> {
        self.remote.as_ref()
    }

    /// This generation with the doorbell switch the daemon read at its spawn.
    pub fn with_switch(mut self, switch: DoorbellSwitch) -> Self {
        self.switch = switch;
        self
    }

    /// The doorbell switch this generation was started under.
    pub fn switch(&self) -> &DoorbellSwitch {
        &self.switch
    }

    /// Call `moved` whenever the hook arm's evidence or the user's own clear
    /// moves the cell. Set once.
    pub fn on_moved(&self, moved: impl Fn() + Send + Sync + 'static) {
        let _ = self.on_moved.set(Box::new(moved));
    }

    fn moved(&self) {
        if let Some(moved) = self.on_moved.get() {
            moved();
        }
    }

    /// An e2e build's stand-in profile was selected for this generation,
    /// for its executable.
    #[cfg(feature = "e2e")]
    pub fn with_standin(
        self,
        standin: Option<(
            std::path::PathBuf,
            &'static crate::doorbell_screen::ScreenProfile,
        )>,
    ) -> Self {
        Self { standin, ..self }
    }

    /// The stand-in's executable, when a stand-in profile was selected.
    #[cfg(feature = "e2e")]
    pub fn standin(&self) -> Option<&std::path::Path> {
        self.standin.as_ref().map(|(binary, _)| binary.as_path())
    }

    /// The stand-in profile selected, when one was.
    #[cfg(feature = "e2e")]
    pub fn standin_profile(&self) -> Option<&'static crate::doorbell_screen::ScreenProfile> {
        self.standin.as_ref().map(|(_, profile)| *profile)
    }

    /// A generation whose attempt numbers start at `next` (tests reach the
    /// reserved number).
    #[cfg(test)]
    pub fn starting_at(next: u32) -> Self {
        Self {
            counter: AttemptCounter::starting_at(next),
            ..Self::new(
                false,
                #[cfg(unix)]
                None,
            )
        }
    }

    pub fn cell(&self) -> &LatchCell {
        &self.cell
    }

    pub fn counter(&self) -> &AttemptCounter {
        &self.counter
    }

    pub fn ring(&self) -> &AttemptRing {
        &self.ring
    }

    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Exact hook evidence for `token`, applied to the cell on receipt
    /// (plan §3.4′): the ring maps the token to its attempt and the cell's
    /// exact-attempt guard decides. `Some` with the cell's state when it
    /// moved.
    pub fn evidence(&self, token: &str, exact: bool) -> Option<Latch> {
        let token = RingToken::parse(token)?;
        let moved = crate::doorbell_txn::hook_evidence(&self.cell, &self.ring, token, exact)?;
        self.moved();
        Some(moved)
    }

    /// The user's own submit or clear, read from their bytes: a suspended
    /// attempt is resolved as the user's. `Some` with the cell's state when
    /// it moved.
    pub fn user_cleared(&self) -> Option<Latch> {
        self.cell.user_cleared().ok()?;
        self.moved();
        Some(self.cell.load())
    }

    /// An attempt ended at `now` and left `left` in the box, or nothing. One
    /// that leaves the same attempt's text again is tried later each time.
    pub(crate) fn note_left_in_box(&self, left: Option<Leftover>, epoch: u64, now: Instant) {
        let mut held = self.left_in_box.lock().unwrap_or_else(|e| e.into_inner());
        *held = left.map(|left| {
            let tries = held
                .as_ref()
                .filter(|before| before.left.attempt() == left.attempt())
                .map_or(0, |before| before.tries + 1);
            LeftInBox {
                left,
                admitted_epoch: epoch,
                tries,
                not_before: now + TAKE_BACK_AFTER[tries.min(TAKE_BACK_AFTER.len() - 1)],
            }
        });
    }

    /// What was left in the box is no longer the deck's to take back.
    pub(crate) fn forget_left_in_box(&self) {
        *self.left_in_box.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// What the attempt the doorbell is suspended on left in the box.
    /// Forgotten once the suspension was lifted: by the user, or by evidence
    /// that the line was submitted.
    pub(crate) fn left_in_box(&self) -> Option<LeftInBox> {
        let mut held = self.left_in_box.lock().unwrap_or_else(|e| e.into_inner());
        held.take_if(
            |held| !matches!(self.cell.load(), Latch::Suspended(a, _) if a == held.left.attempt()),
        );
        held.clone()
    }

    /// The generation retired: its cell refuses every later move.
    pub fn retire(&self) {
        self.cell.retire();
    }

    /// Whether the doorbell is suspended for the generation (plan §3.4′).
    pub fn suspended(&self) -> bool {
        self.cell.load().suspended()
    }

    /// An unwrapped pane's input-mode evidence (plan §1.3): both `ICANON` and
    /// `ECHO` clear on the deck's own PTY master, read now. A wrapped pane's
    /// evidence comes from its wrapper's reports instead.
    pub fn unwrapped_mode(&self) -> Result<(), &'static str> {
        // PRD #2662 M3: the agent host's PTY master, as the host read it.
        if let Some(remote) = self.remote.as_ref().filter(|_| !self.wrapped) {
            return remote
                .mode_now()
                .map_err(crate::input_mode::ModeClause::as_str);
        }
        #[cfg(unix)]
        {
            if self.wrapped {
                return Err(crate::input_mode::ModeClause::Unverified.as_str());
            }
            let Some(master) = &self.master else {
                return Err(crate::input_mode::ModeClause::Unverified.as_str());
            };
            use std::os::fd::AsRawFd;
            // SAFETY: zeroed `termios` is a valid out-parameter, and the
            // descriptor is owned by this generation for the call.
            let mut termios: libc::termios = unsafe { std::mem::zeroed() };
            if unsafe { libc::tcgetattr(master.as_raw_fd(), &mut termios) } != 0 {
                return Err(crate::input_mode::ModeClause::Unverified.as_str());
            }
            if termios.c_lflag & (libc::ICANON | libc::ECHO) != 0 {
                Err(crate::input_mode::ModeClause::Cooked.as_str())
            } else {
                Ok(())
            }
        }
        #[cfg(windows)]
        {
            self.newest_mode(crate::console_mode::WHILE_WAITING, false)
                .unwrap_or(Err(crate::input_mode::ModeClause::Unverified.as_str()))
        }
    }

    /// Read the pane's input mode from `pane` from now on.
    #[cfg(windows)]
    pub fn read_mode_from(&self, pane: crate::console_mode::Pane) {
        let _ = self.mode_pane.set(pane);
    }

    /// The newest reading of the pane's input mode, and another asked for when
    /// it is older than `every`; `None` before the first. For what types
    /// nothing: a card's reason, and whether to go on with a ring. `pastes` as
    /// in [`crate::console_mode::Reading::evidence`].
    #[cfg(windows)]
    pub fn newest_mode(
        &self,
        every: std::time::Duration,
        pastes: bool,
    ) -> Option<Result<(), &'static str>> {
        match self.mode_pane.get() {
            Some(pane) => pane.newest(every, pastes),
            None => Some(Err(crate::input_mode::ModeClause::Unverified.as_str())),
        }
    }

    /// The input mode for one step that writes: `None` until a reading that
    /// started after the step was first asked for is in
    /// ([`crate::console_mode::Pane::for_step`], which says what `step` is).
    #[cfg(windows)]
    pub fn mode_for_step(
        &self,
        step: &mut Option<std::time::Instant>,
        pastes: bool,
    ) -> Option<Result<(), &'static str>> {
        match self.mode_pane.get() {
            Some(pane) => pane.for_step(step, pastes),
            None => Some(Err(crate::input_mode::ModeClause::Unverified.as_str())),
        }
    }

    /// Whether the first-ring window is counted from the agent's first empty
    /// box on screen. Elsewhere than on Windows a wrapped agent's is counted
    /// from its wrapper's input-mode report, and on Windows no wrapper sends
    /// one.
    pub fn settles_from_screen(&self) -> bool {
        !self.wrapped || cfg!(windows)
    }

    /// The first empty box [`Self::note_ready_frame`] noted.
    #[cfg(windows)]
    pub fn screen_anchor(&self) -> Option<u64> {
        self.unwrapped_anchor.get().copied()
    }

    /// PRD #1666 part 3 (Q160b, revact29 finding 1): whether the pane's
    /// terminal is canonical (`ICANON` set) now, read from the deck's own
    /// PTY master. A pty has one termios, so the master reads what the
    /// slave's last `tcsetattr` set: Claude Code's cooked mode while it runs
    /// an editor, or the raw mode a terminal editor it ran took
    /// (`master_canonical_reads_the_slaves_termios` checks it on a real
    /// pty). `None` for a wrapped pane, whose master is the wrapper's, with
    /// no master, or when the read fails.
    #[cfg(target_os = "linux")]
    pub fn canonical(&self) -> Option<bool> {
        use std::os::fd::AsRawFd;
        if self.wrapped {
            return None;
        }
        if let Some(remote) = &self.remote {
            return remote.canonical();
        }
        master_canonical(self.master.as_ref()?.as_raw_fd())
    }

    /// An unwrapped generation's first Clean frame showing the empty ready
    /// composer, at `now_ns`: the settle anchor, set once.
    pub fn note_ready_frame(&self, now_ns: u64) {
        let _ = self.unwrapped_anchor.set(now_ns);
    }

    /// The settle anchor (plan §4.4): a wrapped generation's is its first
    /// accepted both-clear sample's after-read stamp (`store_anchor`); an
    /// unwrapped one's, its first Clean empty-composer frame.
    pub fn settle_anchor(&self, store_anchor: Option<u64>) -> Option<u64> {
        if self.wrapped {
            store_anchor
        } else {
            store_anchor.or_else(|| self.unwrapped_anchor.get().copied())
        }
    }

    /// Whether the first ring still waits for the settle window to end at
    /// `now_ns`: before the anchor, or inside `settle` after it. Later rings
    /// do not wait.
    pub fn settling(
        &self,
        store_anchor: Option<u64>,
        settle: std::time::Duration,
        now_ns: u64,
    ) -> bool {
        if self.first_admitted.load(Ordering::Acquire) || settle.is_zero() {
            return false;
        }
        match self.settle_anchor(store_anchor) {
            None => true,
            Some(anchor) => {
                let end =
                    anchor.saturating_add(u64::try_from(settle.as_nanos()).unwrap_or(u64::MAX));
                now_ns < end
            }
        }
    }

    /// PRD #2905: notes a frame for the hold after a dialog
    /// ([`DialogQuiet::observe`]); `true` while it stands. Called with the
    /// pane's bus state held, the frame just read from it, so a reader that
    /// saw an earlier composer can't note it after another noted a dialog,
    /// which would end the wait early.
    pub fn after_dialog(&self, shown: Shown, drawn_ns: u64, now_ns: u64) -> bool {
        self.dialog_quiet
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .observe(shown, drawn_ns, now_ns)
    }

    /// An attempt was admitted.
    pub fn admitted(&self) {
        self.first_admitted.store(true, Ordering::Release);
    }

    /// PRD #211: the next ring may use the misrendered-echo withdrawal: the
    /// last ring that wrote did not.
    pub fn gap_withdrawal_allowed(&self) -> bool {
        !self.gap_withdrawn.load(Ordering::Acquire)
    }

    /// A ring that wrote ended; `used` when it started the misrendered-echo
    /// withdrawal. A ring that wrote nothing leaves this as it was.
    pub fn ring_wrote(&self, used: bool) {
        self.gap_withdrawn.store(used, Ordering::Release);
    }
}

/// Whether the terminal behind PTY descriptor `fd` is canonical: its
/// termios has `ICANON` set. `None` when the read fails.
#[cfg(target_os = "linux")]
fn master_canonical(fd: std::os::fd::RawFd) -> Option<bool> {
    // SAFETY: zeroed `termios` is a valid out-parameter, and the caller
    // holds the descriptor open for the call.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut termios) } != 0 {
        return None;
    }
    Some(termios.c_lflag & libc::ICANON != 0)
}

#[cfg(unix)]
fn duplicate(fd: std::os::fd::RawFd) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::BorrowedFd;
    // SAFETY: the descriptor is the pane's PTY master, open for the duration
    // of this call (the caller holds the master); the duplicate is owned here.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    borrowed.try_clone_to_owned().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doorbell_txn::{Cause, Resolution};
    use semver::Version;

    #[test]
    fn evidence_on_receipt_resolves_the_open_attempt_by_its_token() {
        let generation = GenerationDoorbell::starting_at(1);
        let token = RingToken::parse("abcdfg").unwrap();
        let attempt = generation.counter().allocate().unwrap();
        generation.ring().record(attempt, token);
        generation.cell().open(attempt).unwrap();
        assert_eq!(generation.evidence("abcdfg", false), None, "not exact");
        assert_eq!(generation.evidence("zzzzzz", true), None, "another token");
        assert_eq!(generation.evidence("ABCDFG", true), None, "not a token");
        assert_eq!(
            generation.evidence("abcdfg", true),
            Some(Latch::Resolved(attempt, Resolution::Submitted))
        );
    }

    #[test]
    fn a_users_clear_lifts_only_a_suspension() {
        let generation = GenerationDoorbell::starting_at(1);
        assert_eq!(generation.user_cleared(), None, "nothing suspended");
        let attempt = generation.counter().allocate().unwrap();
        generation.cell().open(attempt).unwrap();
        generation
            .cell()
            .suspend(attempt, Cause::NoSubmitEvidence)
            .unwrap();
        assert!(generation.suspended());
        assert_eq!(
            generation.user_cleared(),
            Some(Latch::Resolved(attempt, Resolution::User))
        );
        assert!(!generation.suspended());
        generation.retire();
        assert_eq!(generation.cell().load(), Latch::Retired);
        assert_eq!(generation.user_cleared(), None);
    }

    #[test]
    fn the_first_ring_waits_out_the_window_and_later_ones_do_not() {
        let generation = GenerationDoorbell::new(
            false,
            #[cfg(unix)]
            None,
        );
        let settle = std::time::Duration::from_secs(10);
        assert!(generation.settling(None, settle, 5), "no anchor yet");
        generation.note_ready_frame(1_000);
        generation.note_ready_frame(9_000_000_000);
        assert_eq!(generation.settle_anchor(None), Some(1_000), "set once");
        assert!(generation.settling(None, settle, 1_000 + 9_999_999_999));
        assert!(!generation.settling(None, settle, 1_000 + 10_000_000_000));
        let wrapped = GenerationDoorbell::new(
            true,
            #[cfg(unix)]
            None,
        );
        wrapped.note_ready_frame(1_000);
        assert_eq!(
            wrapped.settle_anchor(None),
            None,
            "a wrapper's report anchors it"
        );
        assert!(wrapped.settling(Some(5), settle, 6));
        wrapped.admitted();
        assert!(
            !wrapped.settling(None, settle, 6),
            "a later ring does not wait"
        );
    }

    #[test]
    fn a_wrapped_panes_master_is_no_evidence_and_no_master_is_unverified() {
        let wrapped = GenerationDoorbell::new(
            true,
            #[cfg(unix)]
            None,
        );
        assert_eq!(wrapped.unwrapped_mode(), Err("input_mode_unverified"));
        let unwrapped = GenerationDoorbell::new(
            false,
            #[cfg(unix)]
            None,
        );
        assert_eq!(unwrapped.unwrapped_mode(), Err("input_mode_unverified"));
    }

    /// Q160b: the release driver reads Claude's terminal mode from the
    /// deck's PTY master, so this pins, on a real pty, that the master's
    /// `tcgetattr` reads what the slave's `tcsetattr` set, raw and cooked,
    /// through the generation's duplicate of the master; a wrapped pane's
    /// master and a missing one read nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn master_canonical_reads_the_slaves_termios() {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let (mut master, mut slave) = (-1, -1);
        // SAFETY: out-parameters for two descriptors, no name, termios or
        // window size asked for.
        let opened = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(opened, 0, "openpty");
        // SAFETY: both descriptors were just opened and are owned here.
        let (master, slave) =
            unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let set_canonical = |on: bool| {
            // SAFETY: as in `master_canonical`, on the slave held above.
            let mut termios: libc::termios = unsafe { std::mem::zeroed() };
            assert_eq!(
                unsafe { libc::tcgetattr(slave.as_raw_fd(), &mut termios) },
                0
            );
            if on {
                termios.c_lflag |= libc::ICANON;
            } else {
                termios.c_lflag &= !libc::ICANON;
            }
            assert_eq!(
                unsafe { libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &termios) },
                0
            );
        };
        let generation = GenerationDoorbell::new(false, Some(master.as_raw_fd()));
        let wrapped = GenerationDoorbell::new(true, Some(master.as_raw_fd()));
        drop(master);
        set_canonical(true);
        assert_eq!(generation.canonical(), Some(true), "a cooked slave");
        set_canonical(false);
        assert_eq!(generation.canonical(), Some(false), "a raw slave");
        set_canonical(true);
        assert_eq!(generation.canonical(), Some(true), "cooked again");
        assert_eq!(wrapped.canonical(), None, "a wrapper's master");
        assert_eq!(
            GenerationDoorbell::new(false, None).canonical(),
            None,
            "no master"
        );
    }

    #[test]
    fn codex_reads_a_paste_on_windows_from_0_175_0() {
        use crate::doorbell_activation::codex_reads_pastes_on_windows;
        for minor in [141, 144, 174] {
            assert!(!codex_reads_pastes_on_windows(&Version::new(0, minor, 0)));
        }
        for minor in [175, 178, 199] {
            assert!(codex_reads_pastes_on_windows(&Version::new(0, minor, 0)));
        }
    }

    #[test]
    fn a_generation_with_no_agent_type_has_no_profile_to_type_under() {
        let facts = &crate::doorbell_activation::AGENT_FACTS;
        let on = DoorbellSwitch::default();
        let latch = LatchedRelease::Known(Version::new(2, 1, 310));
        assert_eq!(
            refused_clause(&generation_activation(facts, None, &latch, &on)),
            Some("unknown_agent")
        );
        assert_eq!(
            refused_clause(&generation_activation(
                facts,
                Some(&AgentType::None),
                &latch,
                &on
            )),
            Some("unknown_agent")
        );
        assert_eq!(
            refused_clause(&generation_activation(
                facts,
                Some(&AgentType::ClaudeCode),
                &latch,
                &on
            )),
            None
        );
    }

    #[test]
    fn an_agent_type_with_no_facts_is_not_supported_whatever_its_latch() {
        let facts = &crate::doorbell_activation::AGENT_FACTS;
        let on = DoorbellSwitch::default();
        for agent in [AgentType::OpenCode, AgentType::Pi] {
            for latch in [
                LatchedRelease::Unseen,
                LatchedRelease::Known(Version::new(1, 0, 0)),
            ] {
                assert_eq!(
                    refused_clause(&generation_activation(facts, Some(&agent), &latch, &on)),
                    Some("agent_not_supported"),
                    "{agent:?} {latch:?}"
                );
            }
        }
        // An agent type with facts still reads an unseen header as such.
        assert_eq!(
            refused_clause(&generation_activation(
                facts,
                Some(&AgentType::ClaudeCode),
                &LatchedRelease::Unseen,
                &on
            )),
            Some("unknown_release")
        );
    }

    /// Scenario: Ask a generation's verdict for Claude Code and Codex at a latched release no one measured, with the doorbell switch on, with each agent's switch off, and with both off. On, both are Go; an agent's switch off makes that agent `turned_off` whatever its latch, an unseen header included, and leaves the other agent's verdict alone; agents without a switch keep their own verdicts.
    #[spec::spec("inbox/doorbell/059")]
    #[test]
    fn doorbell_059_a_switched_off_agent_is_turned_off_whatever_its_latch() {
        let facts = &crate::doorbell_activation::AGENT_FACTS;
        let unmeasured = |agent: &AgentType| match agent {
            AgentType::Codex => Version::new(0, 199, 3),
            _ => Version::new(2, 9, 1),
        };
        for (switch, off) in [
            (DoorbellSwitch::default(), vec![]),
            (
                DoorbellSwitch {
                    claude: false,
                    codex: true,
                    antigravity: true,
                },
                vec![AgentType::ClaudeCode],
            ),
            (
                DoorbellSwitch {
                    claude: true,
                    codex: false,
                    antigravity: true,
                },
                vec![AgentType::Codex],
            ),
            (
                DoorbellSwitch {
                    claude: false,
                    codex: false,
                    antigravity: true,
                },
                vec![AgentType::ClaudeCode, AgentType::Codex],
            ),
        ] {
            for agent in [AgentType::ClaudeCode, AgentType::Codex] {
                let known = LatchedRelease::Known(unmeasured(&agent));
                let verdict = generation_activation(facts, Some(&agent), &known, &switch);
                let unseen =
                    generation_activation(facts, Some(&agent), &LatchedRelease::Unseen, &switch);
                if off.contains(&agent) {
                    assert_eq!(refused_clause(&verdict), Some("turned_off"), "{agent:?}");
                    assert_eq!(refused_clause(&unseen), Some("turned_off"), "{agent:?}");
                } else {
                    assert_eq!(refused_clause(&verdict), None, "{agent:?} {switch:?}");
                    assert_eq!(refused_clause(&unseen), Some("unknown_release"));
                }
            }
            for agent in [AgentType::OpenCode, AgentType::Pi] {
                assert_eq!(
                    refused_clause(&generation_activation(
                        facts,
                        Some(&agent),
                        &LatchedRelease::Known(Version::new(1, 0, 0)),
                        &switch
                    )),
                    Some("agent_not_supported")
                );
            }
        }
    }

    const MS: u64 = 1_000_000;

    #[test]
    fn a_composer_waits_a_second_after_a_dialog() {
        let mut quiet = DialogQuiet::default();
        // The question, then the composer drawn as it is answered.
        assert!(quiet.observe(Shown::Dialog, 0, 100 * MS));
        assert!(quiet.observe(Shown::Ready, 2_000 * MS, 2_010 * MS));
        assert!(quiet.observe(Shown::Ready, 2_000 * MS, 2_999 * MS));
        assert!(!quiet.observe(Shown::Ready, 2_000 * MS, 3_000 * MS));
        // A dialog in between starts the wait again.
        assert!(quiet.observe(Shown::Dialog, 3_000 * MS, 3_100 * MS));
        assert!(quiet.observe(Shown::Ready, 3_200 * MS, 3_300 * MS));
        assert!(!quiet.observe(Shown::Ready, 3_400 * MS, 4_200 * MS));
    }

    #[test]
    fn a_composer_that_stood_still_waits_for_nothing() {
        // Read for the first time a minute after it was drawn.
        let mut quiet = DialogQuiet::default();
        assert!(!quiet.observe(Shown::Ready, 1_000 * MS, 61_000 * MS));
        // Read for the first time just after it was drawn: the dialog
        // before it may not have been read at all.
        let mut quiet = DialogQuiet::default();
        assert!(quiet.observe(Shown::Ready, 1_000 * MS, 1_100 * MS));
        assert!(!quiet.observe(Shown::Ready, 1_000 * MS, 2_000 * MS));
    }

    #[test]
    fn other_frames_hold_nothing_and_keep_the_wait() {
        let mut quiet = DialogQuiet::default();
        assert!(quiet.observe(Shown::Dialog, 0, 0));
        assert!(quiet.observe(Shown::Ready, 100 * MS, 200 * MS));
        // A working turn holds nothing here and doesn't restart the wait.
        assert!(!quiet.observe(Shown::Other, 500 * MS, 600 * MS));
        assert!(!quiet.observe(Shown::Ready, 900 * MS, 1_100 * MS));
        // Nor does it end the wait a dialog started.
        assert!(quiet.observe(Shown::Dialog, 1_200 * MS, 1_200 * MS));
        assert!(!quiet.observe(Shown::Other, 1_300 * MS, 1_300 * MS));
        assert!(quiet.observe(Shown::Ready, 1_400 * MS, 1_500 * MS));
    }
}
