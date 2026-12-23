//! PRD #1666 part 3, round 5-wake (plan §4.6): reading an agent's release off
//! its start-up header.
//!
//! The doorbell's admission decides per release ([`crate::doorbell_activation`]),
//! so each generation needs its release. No hook or wrapper reports it today;
//! the agent's start-up screen shows it:
//! Codex draws `>_ OpenAI Codex (v0.164.0)`, Claude Code draws
//! `Claude Code` and `v2.1.310` beside its logo.
//!
//! A [`ReleaseScanner`] is a `vt100` parser of its own at the pane's size,
//! with no scrollback, fed every byte of the pane's output from the
//! generation's first byte. **After every byte** it checks the row the cursor
//! is on, and the row a byte moved it off, against each [`HeaderRecogniser`]:
//! the anchor cell first, the rest of the span only on an anchor hit. The row
//! left is what reads a header whose last cell the agent leaves with a bare
//! line feed (Antigravity, PRD #211): until then the cursor sits on the cell
//! after its version, which may still be written. The parser keeps
//! its state across calls, so the grid states the scanner passes through, and
//! with them what it latches, depend on the bytes alone and never on how the
//! PTY reader split them.
//!
//! Why the cursor's row is enough, operation by operation, for what `vt100`
//! 0.18.1 implements: a printed character lands on the cursor's row (a wrap
//! moves the cursor first); insert, delete and erase character and
//! erase-in-line change only the cursor's row; erase-in-display changes the
//! cursor's row in part and blanks other rows whole; scrolls and line moves
//! move whole rows without changing their cells; switching screens shows rows
//! that were checked when they were printed. So every change to a row's cells
//! is followed by a check of that row while the cursor is on it, and a row
//! blanked whole cannot match. A recogniser also names the row its header is
//! read on ([`HeaderRow`]): for Codex and Claude Code the one row every
//! measured launch draws it on, so a header-like text drawn on another row and
//! moved there whole (a scroll, an inserted line) is missed rather than read,
//! since a moved row is not checked again; for Antigravity, which draws its
//! start-up screen from wherever the cursor is, also any row that has its logo
//! where it draws it. Either way the header itself is read when it is drawn.
//! The scanner works to a budget ([`SCANNER_WORK_PER_PUSH`],
//! [`SCANNER_WORK_TOTAL`]) counted in [`crate::vt_work`]'s units before each
//! byte is parsed, so a pane that prints whole-grid operations without pause
//! at a very large size costs its push at most the per-push limit: the
//! scanner is dropped at the first byte that would pass a limit, and a
//! generation not yet latched reads as `scanner_budget`.
//!
//! Not seen: a repeat (`CSI b`) that prints across a wrap writes several rows
//! in one byte and only the row the cursor ends on is checked (none of the
//! 372 measured traces uses one); a resize that truncates a span. Either way
//! the header can be missed and the release stays unknown; a release is
//! latched only from a complete match on its row and column.

use semver::Version;

use crate::event::AgentType;

/// The most cells (rows × columns) a scanner's grid may hold. A `vt100`
/// 0.18.1 cell is 32 bytes (asserted below), so one grid's cells take at most
/// 8 MiB, and a pane's at most 16 MiB with the alternate screen. That is cell
/// storage, not a measured heap ceiling.
pub const SCANNER_CELLS_MAX: u32 = 1 << 18;

// `vt100` asserts this itself (`cell.rs`); repeating it here makes a crate
// update that changes the cell size fail this build, where the budget above
// is stated in it.
const _: () = assert!(std::mem::size_of::<vt100::Cell>() == 32);

/// How the end of a header's version is recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionEnd {
    /// The cell after the version holds this character.
    Char(char),
    /// The cell after the version is blank and the cursor is not on it: the
    /// agent has moved on from writing the version (Claude Code ends its
    /// version with a carriage return), so a version still being written,
    /// `2.1.3` on the way to `2.1.310`, does not match.
    BlankPassed,
}

/// One measured start-up header: `text` at `col` on `row`, then a SemVer
/// version, `MAJOR.MINOR.PATCH` with an optional pre-release (`-beta.1`) and
/// build (`+abc`), then `end`. A pre-release build latches like a release
/// (issue #2128): the doorbell's admission ([`crate::doorbell_activation`])
/// and the composer probe's permission read the agent's facts, not which
/// release latched, and `InputGrammar::of`'s measured grammar is for the bare
/// 2.1.310 and 2.1.312 only, so a tagged one reads strictly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderRecogniser {
    pub agent: AgentType,
    /// The row the header is drawn on ([`HeaderRow`]).
    pub row: HeaderRow,
    /// The cell column of `text`'s first character.
    pub col: u16,
    /// Everything from the anchor to the version, blanks included.
    pub text: &'static str,
    pub end: VersionEnd,
}

/// Which rows a header is read on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderRow {
    /// This row only: every measured launch of the agent draws its header
    /// there, so a header-like text elsewhere is not one.
    At(u16),
    /// Any row whose logo is where the agent draws it: `glyph` at `col`, `up`
    /// rows above the header. For an agent that draws its start-up screen from
    /// wherever the cursor is, so that what a launcher printed first moves its
    /// header down (issue #2642). The same words without that glyph, as in a
    /// file or a reply that quotes a version, are not the header.
    BesideLogo { up: u16, col: u16, glyph: char },
}

impl HeaderRow {
    fn admits(self, screen: &vt100::Screen, row: u16) -> bool {
        match self {
            HeaderRow::At(at) => at == row,
            HeaderRow::BesideLogo { up, col, glyph } => row
                .checked_sub(up)
                .is_some_and(|logo| cell_char(screen, logo, col) == Some(glyph)),
        }
    }
}

/// Codex's header, measured on 0.160.0 and 0.164.0 at 50 × 200 and 24 × 80,
/// and through the deck's wrapper and `devbox run codex-big`:
/// `  >_ OpenAI Codex (v0.164.0)`, `OpenAI` at row 1, column 5.
pub const CODEX_HEADER: HeaderRecogniser = HeaderRecogniser {
    agent: AgentType::Codex,
    row: HeaderRow::At(1),
    col: 5,
    text: "OpenAI Codex (v",
    end: VersionEnd::Char(')'),
};

/// Claude Code's header, measured on 2.1.310: `Claude Code` at row 1,
/// column 11 beside the logo, one blank, then `v2.1.310` at column 23, ended
/// by a carriage return.
pub const CLAUDE_HEADER: HeaderRecogniser = HeaderRecogniser {
    agent: AgentType::ClaudeCode,
    row: HeaderRow::At(1),
    col: 11,
    text: "Claude Code v",
    end: VersionEnd::BlankPassed,
};

/// The same header on another row (issue #2916): Claude Code's classic
/// renderer draws it on row 0, and under the notice of a full-screen start
/// that failed it stands below that notice. Measured on 2.1.353 on
/// 2026-12-19 and 2026-12-20: row 0 with the classic renderer chosen, row 3
/// at 80 columns and row 2 at 145 and 200 after a failed start, and row 3 at
/// 80 columns once Claude has turned full screen off. Beside it, as on row 1,
/// its logo's first row starts with a `▐` at column 1. In the recorded
/// screens a transcript indents what it quotes, so a quoted header has none
/// there.
pub const CLAUDE_CLASSIC_HEADER: HeaderRecogniser = HeaderRecogniser {
    row: HeaderRow::BesideLogo {
        up: 0,
        col: 1,
        glyph: '▐',
    },
    ..CLAUDE_HEADER
};

/// The most characters a header's version may have, tags included. The
/// longest measured is Codex's `0.162.0-alpha.17.1` (18). The scanner reads a
/// header after every byte, and its work budget prices the byte's parse, not
/// that read, so the read must stay bounded: without a cap a row of
/// `OpenAI Codex (v0.1.0-aaaa…` would be re-read whole at each byte, across
/// a grid up to [`SCANNER_CELLS_MAX`] cells wide.
pub const VERSION_CHARS_MAX: usize = 64;

/// Antigravity's header (PRD #211), measured on `agy` 1.5.9 at 80 and 175
/// columns, in a fresh pane and in its redraws after two resizes: a blank
/// row, then `Antigravity CLI 1.5.9` at row 1, column 18, right of its logo,
/// left with a bare line feed (`agy` runs its terminal raw).
pub const ANTIGRAVITY_HEADER: HeaderRecogniser = HeaderRecogniser {
    agent: AgentType::Antigravity,
    row: HeaderRow::At(1),
    col: 18,
    text: "Antigravity CLI ",
    end: VersionEnd::BlankPassed,
};

/// The same header on another row (issue #2642): `agy` draws its start-up
/// screen from the cursor (`CR ESC[J LF`), so it lands on row 1 only when
/// nothing was printed before it. Measured on 1.5.21 on 2026-12-02: under
/// `devbox run agy-neon`, which prints its `Info:` line first, the header sits
/// on row 2, beside its logo's first row, a `▄` from column 6.
pub const ANTIGRAVITY_LAUNCHED_HEADER: HeaderRecogniser = HeaderRecogniser {
    agent: AgentType::Antigravity,
    row: HeaderRow::BesideLogo {
        up: 0,
        col: 6,
        glyph: '▄',
    },
    col: 18,
    text: "Antigravity CLI ",
    end: VersionEnd::BlankPassed,
};

/// Antigravity's header under its logo (issue #2642), measured on `agy`
/// 1.5.21 on 2026-12-02: with a folder too long to sit beside the logo it
/// draws the logo's five rows, the last a `▄` from column 2, then a blank row,
/// then `Antigravity CLI 1.5.21` from column 2, ended by `CR LF`. Seen with a
/// 122-character folder at 120 columns and a 52-character one at 65.
pub const ANTIGRAVITY_STACKED_HEADER: HeaderRecogniser = HeaderRecogniser {
    agent: AgentType::Antigravity,
    row: HeaderRow::BesideLogo {
        up: 2,
        col: 2,
        glyph: '▄',
    },
    col: 2,
    text: "Antigravity CLI ",
    end: VersionEnd::BlankPassed,
};

/// Every header the deck recognises.
pub const HEADER_RECOGNISERS: &[HeaderRecogniser] = &[
    CODEX_HEADER,
    CLAUDE_HEADER,
    CLAUDE_CLASSIC_HEADER,
    ANTIGRAVITY_HEADER,
    ANTIGRAVITY_LAUNCHED_HEADER,
    ANTIGRAVITY_STACKED_HEADER,
];

/// The headers read in a shell pane's output between hooks, which holds
/// whatever the shell printed: each on its one row.
pub const SHELL_HEADER_RECOGNISERS: &[HeaderRecogniser] =
    &[CODEX_HEADER, CLAUDE_HEADER, ANTIGRAVITY_HEADER];

/// A cell's text, with an untouched cell read as a blank.
fn cell_char(screen: &vt100::Screen, row: u16, col: u16) -> Option<char> {
    let cell = screen.cell(row, col)?;
    if cell.is_wide_continuation() {
        return None;
    }
    let mut chars = cell.contents().chars();
    match (chars.next(), chars.next()) {
        (None, _) => Some(' '),
        (Some(c), None) => Some(c),
        _ => None,
    }
}

impl HeaderRecogniser {
    /// The release this header shows on `row`, if the whole pattern is there.
    pub fn read(&self, screen: &vt100::Screen, row: u16) -> Option<Version> {
        if !self.row.admits(screen, row) {
            return None;
        }
        let mut text = self.text.chars();
        let first = text.next()?;
        if cell_char(screen, row, self.col)? != first {
            return None;
        }
        let mut col = self.col + 1;
        for expected in text {
            if cell_char(screen, row, col)? != expected {
                return None;
            }
            col += 1;
        }
        // MAJOR.MINOR.PATCH, digits only.
        let mut version = String::new();
        let mut dots = 0;
        let mut digits_in_part = 0;
        loop {
            let c = cell_char(screen, row, col)?;
            if c.is_ascii_digit() {
                digits_in_part += 1;
            } else if c == '.' && digits_in_part > 0 && dots < 2 {
                dots += 1;
                digits_in_part = 0;
            } else {
                break;
            }
            version.push(c);
            if version.len() > VERSION_CHARS_MAX {
                return None;
            }
            col += 1;
        }
        if dots != 2 || digits_in_part == 0 {
            return None;
        }
        // Then a SemVer pre-release (`-beta.1`, `-alpha.17.1`) and build
        // (`+abc`), each optional, in that order (issue #2128). Their cells
        // are read as SemVer's identifier characters and the whole version is
        // checked by `Version::parse` below, so `2.1.310-` or `-beta..1`
        // latches nothing.
        for marker in ['-', '+'] {
            if cell_char(screen, row, col)? != marker {
                continue;
            }
            version.push(marker);
            if version.len() > VERSION_CHARS_MAX {
                return None;
            }
            col += 1;
            loop {
                let c = cell_char(screen, row, col)?;
                if !(c.is_ascii_alphanumeric() || c == '.' || c == '-') {
                    break;
                }
                version.push(c);
                if version.len() > VERSION_CHARS_MAX {
                    return None;
                }
                col += 1;
            }
        }
        let end = cell_char(screen, row, col)?;
        let ended = match self.end {
            VersionEnd::Char(c) => end == c,
            VersionEnd::BlankPassed => {
                let (cursor_row, cursor_col) = screen.cursor_position();
                end == ' ' && !(cursor_row == row && cursor_col == col)
            }
        };
        if !ended {
            return None;
        }
        Version::parse(&version).ok()
    }
}

/// What the scanner has latched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanLatch {
    /// No header seen yet.
    Pending,
    /// One release of `agent` seen, completed at stream offset `at` (bytes
    /// from the generation's first byte, the completing byte included).
    Latched {
        agent: AgentType,
        release: Version,
        at: u64,
    },
    /// A second, different header seen after the first: another release, or
    /// another agent's header.
    Conflict {
        first: (AgentType, Version),
        second: (AgentType, Version),
        at: u64,
    },
}

/// The grid is over [`SCANNER_CELLS_MAX`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverBudget {
    pub rows: u16,
    pub cols: u16,
}

/// The most work, in [`crate::vt_work`] units, the scanner may do for one
/// generation (Q25): 48 ms of CPU at the dearest cost per unit measured
/// (0.57 ns, `src/agent_pty_scanner_budget.rs`, on the recorded launches and
/// fifteen pathological traces). The most any recorded launch uses, at
/// 50 × 200 or 80 × 300, is 12.6 million.
pub const SCANNER_WORK_TOTAL: u64 = 85_000_000;

/// The most work the scanner may do inside one push (Q25): 2.9 ms of CPU at
/// the same cost per unit, so that with the evidence parser's bound
/// ([`crate::evidence_state::EVIDENCE_WORK_PER_PUSH`]) a push's added lock
/// hold stays under plan §4.6's 10 ms with room for a slower machine. The
/// largest push of any recorded launch uses 0.56 million.
pub const SCANNER_WORK_PER_PUSH: u64 = 5_000_000;

/// Which of the scanner's work limits a byte would have passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkLimit {
    /// [`SCANNER_WORK_PER_PUSH`].
    Push,
    /// [`SCANNER_WORK_TOTAL`].
    Total,
}

impl WorkLimit {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkLimit::Push => "push",
            WorkLimit::Total => "total",
        }
    }
}

/// A generation's own header parser. See the module documentation.
pub struct ReleaseScanner {
    parser: crate::vt_work::MeteredParser,
    recognisers: &'static [HeaderRecogniser],
    fed: u64,
    latch: ScanLatch,
    /// The limit a byte would have passed. Set once; the scanner is fed
    /// nothing after it.
    over: Option<WorkLimit>,
    /// The cursor's row at the last check, so the row a byte moves the cursor
    /// off is checked once more as it is left.
    cursor_row: u16,
}

fn within_budget(rows: u16, cols: u16) -> Result<(), OverBudget> {
    if u32::from(rows.max(1)) * u32::from(cols.max(1)) > SCANNER_CELLS_MAX {
        Err(OverBudget { rows, cols })
    } else {
        Ok(())
    }
}

impl ReleaseScanner {
    /// A scanner at the spawn geometry, or none when the grid would be over
    /// [`SCANNER_CELLS_MAX`].
    pub fn new(
        rows: u16,
        cols: u16,
        recognisers: &'static [HeaderRecogniser],
    ) -> Result<Self, OverBudget> {
        within_budget(rows, cols)?;
        Ok(Self {
            parser: crate::vt_work::MeteredParser::new(rows, cols, 0),
            recognisers,
            fed: 0,
            latch: ScanLatch::Pending,
            over: None,
            cursor_row: 0,
        })
    }

    /// Feed one push's bytes in stream order, checking the cursor's row after
    /// each. Returns whether the latch changed.
    ///
    /// Each byte is priced before it is parsed ([`crate::vt_work`]). The
    /// first byte that would take this push past [`SCANNER_WORK_PER_PUSH`],
    /// or the generation past [`SCANNER_WORK_TOTAL`], is not parsed, and
    /// neither is anything after it, in this push or a later one
    /// ([`Self::over_budget`]); the latch keeps what it had.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        let before = self.latch.clone();
        if self.over.is_some() {
            return false;
        }
        let push_limit = self.parser.spent().saturating_add(SCANNER_WORK_PER_PUSH);
        let (limit, which) = if push_limit < SCANNER_WORK_TOTAL {
            (push_limit, WorkLimit::Push)
        } else {
            (SCANNER_WORK_TOTAL, WorkLimit::Total)
        };
        for &byte in bytes {
            if !self.parser.feed_byte(byte, limit) {
                self.over = Some(which);
                break;
            }
            self.fed += 1;
            self.check();
        }
        self.latch != before
    }

    /// The work limit a byte would have passed, once one has.
    pub fn over_budget(&self) -> Option<WorkLimit> {
        self.over
    }

    /// The work done so far, in [`crate::vt_work`] units.
    pub fn work(&self) -> u64 {
        self.parser.spent()
    }

    fn check(&mut self) {
        if matches!(self.latch, ScanLatch::Conflict { .. }) {
            return;
        }
        let screen = self.parser.screen();
        let (row, _) = screen.cursor_position();
        let left = std::mem::replace(&mut self.cursor_row, row);
        let rows = [Some(row), (left != row).then_some(left)];
        for (recogniser, row) in self
            .recognisers
            .iter()
            .flat_map(|r| rows.into_iter().flatten().map(move |row| (r, row)))
        {
            let Some(release) = recogniser.read(screen, row) else {
                continue;
            };
            match &self.latch {
                ScanLatch::Pending => {
                    self.latch = ScanLatch::Latched {
                        agent: recogniser.agent.clone(),
                        release,
                        at: self.fed,
                    };
                }
                ScanLatch::Latched {
                    agent,
                    release: first,
                    ..
                } if *agent != recogniser.agent || *first != release => {
                    self.latch = ScanLatch::Conflict {
                        first: (agent.clone(), first.clone()),
                        second: (recogniser.agent.clone(), release),
                        at: self.fed,
                    };
                    return;
                }
                _ => {}
            }
        }
    }

    /// Resize the grid at this place in the stream, or report the new size
    /// over budget (the caller then drops the scanner).
    pub fn resize(&mut self, rows: u16, cols: u16) -> Result<(), OverBudget> {
        within_budget(rows, cols)?;
        crate::vt_grid::set_size(self.parser.screen_mut(), rows, cols);
        Ok(())
    }

    pub fn latch(&self) -> &ScanLatch {
        &self.latch
    }

    /// Bytes fed so far.
    pub fn fed(&self) -> u64 {
        self.fed
    }

    /// The rows of scrollback the parser keeps: none.
    pub fn scrollback_capacity(&self) -> usize {
        self.parser.screen().scrollback_capacity()
    }
}

/// The reference the scanner must equal: `trace` fed one byte per call at
/// `rows` × `cols`.
pub fn latch_byte_at_a_time(trace: &[u8], rows: u16, cols: u16) -> Option<ScanLatch> {
    let mut scanner = ReleaseScanner::new(rows, cols, HEADER_RECOGNISERS).ok()?;
    for byte in trace {
        scanner.feed(std::slice::from_ref(byte));
    }
    Some(scanner.latch().clone())
}

/// How many bytes of a generation's output the header window covers.
pub const RELEASE_WINDOW_BYTES: u64 = 262_144;

/// Why a generation's header window closed, in the words the `pane release`
/// log line uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowClose {
    /// The generation's first `UserPromptSubmit` hook.
    FirstPrompt,
    /// [`RELEASE_WINDOW_BYTES`] fed.
    ByteLimit,
    /// The PTY reader ended.
    AgentExit,
    /// The generation was retired.
    Retired,
    /// The pane's geometry went over [`SCANNER_CELLS_MAX`].
    Geometry,
    /// A byte would have taken the scanner past one of its work limits
    /// (Q25).
    WorkBudget,
}

impl WindowClose {
    pub fn as_str(self) -> &'static str {
        match self {
            WindowClose::FirstPrompt => "closed at first prompt",
            WindowClose::ByteLimit => "closed at byte limit",
            WindowClose::AgentExit => "closed at agent exit",
            WindowClose::Retired => "closed at retirement",
            WindowClose::Geometry => "scanner dropped: geometry over budget",
            WindowClose::WorkBudget => "scanner dropped: work over budget",
        }
    }
}

/// A change to a generation's release capture, for the `pane release` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    Latched(ScanLatch),
    Closed {
        reason: WindowClose,
        latch: ScanLatch,
        /// What the scanner cost the generation while its window was open,
        /// for the `release scanner timing` line.
        cost: ScanCost,
    },
}

/// What a generation's scanner cost while its window was open (plan §9.1):
/// the time each push spent in the scanner, which is time the push holds the
/// pane's output lock for, and the scanner's own CPU time. Resizes are kept
/// apart and charged to no push.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanCost {
    /// Pushes the scanner was fed.
    pub pushes: u64,
    /// Wall time inside the scanner, over every push.
    pub push_ns_total: u64,
    /// The longest single push inside the scanner.
    pub push_ns_max: u64,
    /// The scanner's CPU time (`CLOCK_THREAD_CPUTIME_ID` around its calls),
    /// summed; 0 where the platform has no thread clock.
    pub cpu_ns: u64,
    pub resizes: u64,
    /// The longest resize of the scanner's grid.
    pub resize_ns_max: u64,
    /// The scanner's work, in [`crate::vt_work`] units, over every push.
    pub work: u64,
    /// The most work any one push gave it.
    pub push_work_max: u64,
    /// The work limit a byte would have passed, if one did.
    pub over: Option<WorkLimit>,
}

/// The calling thread's CPU time, in nanoseconds.
#[cfg(unix)]
pub fn thread_cpu_ns() -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a stack-allocated `timespec` the call writes into.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    (rc == 0).then(|| ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

/// No thread clock off Unix: the CPU figure reads 0.
#[cfg(not(unix))]
pub fn thread_cpu_ns() -> Option<u64> {
    None
}

/// A generation's release, latched from its start-up header, and the scanner
/// that reads it while the header window is open (plan §4.6). The latch lives
/// as long as the generation; the scanner is dropped at the first of the
/// window's close (first prompt, byte limit), the generation's retirement,
/// the end of its PTY reader, a geometry over [`SCANNER_CELLS_MAX`], or a byte
/// over its work budget (Q25).
pub struct ReleaseCapture {
    scanner: Option<ReleaseScanner>,
    latch: ScanLatch,
    closed: Option<WindowClose>,
    cost: ScanCost,
    /// The last push's wall and CPU time inside the scanner, while it was
    /// alive: what the budget measurement reads push by push.
    last_push: Option<(u64, u64)>,
}

impl std::fmt::Debug for ReleaseCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReleaseCapture")
            .field("scanner", &self.scanner.is_some())
            .field("latch", &self.latch)
            .field("closed", &self.closed)
            .field("cost", &self.cost)
            .finish()
    }
}

impl ReleaseCapture {
    /// A capture for a generation spawned at `rows` × `cols`.
    pub fn start(rows: u16, cols: u16) -> Self {
        match ReleaseScanner::new(rows, cols, HEADER_RECOGNISERS) {
            Ok(scanner) => Self {
                scanner: Some(scanner),
                latch: ScanLatch::Pending,
                closed: None,
                cost: ScanCost::default(),
                last_push: None,
            },
            Err(_) => Self {
                scanner: None,
                latch: ScanLatch::Pending,
                closed: Some(WindowClose::Geometry),
                cost: ScanCost::default(),
                last_push: None,
            },
        }
    }

    /// A capture with no scanner and no window: what the budget measurement
    /// compares a scanning push against.
    pub fn disabled() -> Self {
        Self {
            scanner: None,
            latch: ScanLatch::Pending,
            closed: None,
            cost: ScanCost::default(),
            last_push: None,
        }
    }

    /// Bytes the agent wrote, in stream order: fed to the scanner up to the
    /// window's byte limit.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<CaptureEvent> {
        let mut events = Vec::new();
        self.last_push = None;
        let Some(scanner) = &mut self.scanner else {
            return events;
        };
        let room = RELEASE_WINDOW_BYTES.saturating_sub(scanner.fed()) as usize;
        let take = room.min(bytes.len());
        let started = std::time::Instant::now();
        let cpu_before = thread_cpu_ns();
        let work_before = scanner.work();
        let changed = scanner.feed(&bytes[..take]);
        let cpu = thread_cpu_ns()
            .zip(cpu_before)
            .map_or(0, |(after, before)| after.saturating_sub(before));
        let wall = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let work = scanner.work() - work_before;
        self.cost.pushes += 1;
        self.cost.push_ns_total = self.cost.push_ns_total.saturating_add(wall);
        self.cost.push_ns_max = self.cost.push_ns_max.max(wall);
        self.cost.cpu_ns = self.cost.cpu_ns.saturating_add(cpu);
        self.cost.work = scanner.work();
        self.cost.push_work_max = self.cost.push_work_max.max(work);
        self.cost.over = scanner.over_budget();
        self.last_push = Some((wall, cpu));
        if changed {
            self.latch = scanner.latch().clone();
            events.push(CaptureEvent::Latched(self.latch.clone()));
        }
        if scanner.over_budget().is_some() {
            events.extend(self.close(WindowClose::WorkBudget));
        } else if scanner.fed() >= RELEASE_WINDOW_BYTES {
            events.extend(self.close(WindowClose::ByteLimit));
        }
        events
    }

    /// A layout edge to `rows` × `cols` at this place in the stream.
    pub fn resize(&mut self, rows: u16, cols: u16) -> Option<CaptureEvent> {
        let scanner = self.scanner.as_mut()?;
        let started = std::time::Instant::now();
        let over = scanner.resize(rows, cols).is_err();
        let wall = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.cost.resizes += 1;
        self.cost.resize_ns_max = self.cost.resize_ns_max.max(wall);
        if over {
            return self.close(WindowClose::Geometry);
        }
        None
    }

    /// Close the window: the scanner is dropped; the latch stays.
    pub fn close(&mut self, reason: WindowClose) -> Option<CaptureEvent> {
        self.scanner.take()?;
        self.closed = Some(reason);
        Some(CaptureEvent::Closed {
            reason,
            latch: self.latch.clone(),
            cost: self.cost,
        })
    }

    /// What the scanner has cost the generation so far.
    pub fn cost(&self) -> ScanCost {
        self.cost
    }

    /// The last push's wall and CPU nanoseconds inside the scanner, if the
    /// scanner was alive for it.
    pub fn last_push(&self) -> Option<(u64, u64)> {
        self.last_push
    }

    pub fn latch(&self) -> &ScanLatch {
        &self.latch
    }

    pub fn closed(&self) -> Option<WindowClose> {
        self.closed
    }

    pub fn scanner_alive(&self) -> bool {
        self.scanner.is_some()
    }

    /// The live scanner's scrollback rows, while it is alive.
    pub fn scanner_scrollback(&self) -> Option<usize> {
        self.scanner
            .as_ref()
            .map(ReleaseScanner::scrollback_capacity)
    }

    /// The generation's release for the activation table, as `agent`'s: a
    /// header of another agent is no release of this one.
    pub fn latched_for(&self, agent: &AgentType) -> crate::doorbell_activation::LatchedRelease {
        use crate::doorbell_activation::LatchedRelease;
        match &self.latch {
            ScanLatch::Latched {
                agent: seen,
                release,
                ..
            } if seen == agent => LatchedRelease::Known(release.clone()),
            ScanLatch::Conflict { .. } => LatchedRelease::Conflict,
            ScanLatch::Pending if self.closed == Some(WindowClose::Geometry) => {
                LatchedRelease::ScannerGeometry
            }
            ScanLatch::Pending if self.closed == Some(WindowClose::WorkBudget) => {
                LatchedRelease::ScannerBudget
            }
            _ => LatchedRelease::Unseen,
        }
    }
}

#[cfg(test)]
mod antigravity_tests {
    use super::*;

    /// PRD #211: Antigravity 1.5.9's start-up header, as measured at 175
    /// columns (a blank row, its logo, then the bold header ended by a line
    /// feed), latches its release.
    #[test]
    fn the_measured_antigravity_header_latches_its_release() {
        let mut scanner = ReleaseScanner::new(48, 175, HEADER_RECOGNISERS).unwrap();
        scanner.feed(
            "\x1b[J\n\x1b[6C\u{2584}\u{2580}\u{2580}\u{2584}\x1b[m        \x1b[94;1mAntigravity CLI 1.5.9\x1b[m\n\x1b[34D\u{2580}"
                .as_bytes(),
        );
        assert!(
            matches!(
                scanner.latch(),
                ScanLatch::Latched { agent: AgentType::Antigravity, release, .. }
                    if *release == Version::new(1, 5, 9)
            ),
            "{:?}",
            scanner.latch()
        );
    }

    /// The same words in a column neither layout draws them in, or off row 1
    /// with no logo, are not the header.
    #[test]
    fn antigravity_words_that_are_not_the_header_latch_nothing() {
        let mut scanner = ReleaseScanner::new(48, 175, HEADER_RECOGNISERS).unwrap();
        scanner.feed(b"\r\n\r\n\r\n      Antigravity CLI 1.5.9\r\n");
        scanner.feed(b"\x1b[H Antigravity CLI 1.5.9\r\n");
        scanner.feed(b"\x1b[9;20HAntigravity CLI 1.5.9\r\n");
        // In each layout's column, but with no logo: quoted text.
        scanner.feed(b"\x1b[12;19HAntigravity CLI 1.5.9\r\n");
        scanner.feed(b"\x1b[14;3HAntigravity CLI 1.5.9\r\n");
        assert_eq!(scanner.latch(), &ScanLatch::Pending);
    }

    fn latched_release(scanner: &ReleaseScanner) -> Option<Version> {
        match scanner.latch() {
            ScanLatch::Latched {
                agent: AgentType::Antigravity,
                release,
                ..
            } => Some(release.clone()),
            _ => None,
        }
    }

    /// Issue #2642: `agy` 1.5.21 started by `devbox run agy-neon`, measured
    /// at 153 × 38 on 2026-12-02. Devbox prints its `Info:` line first, and
    /// `agy` draws its header inline from the cursor, so the header sits
    /// beside the logo on row 2, not row 1. These are the captured bytes, its
    /// sign-in screen on the alternate screen shortened to a clear.
    #[test]
    fn a_header_a_launcher_pushed_down_latches_its_release() {
        let mut scanner = ReleaseScanner::new(38, 153, HEADER_RECOGNISERS).unwrap();
        scanner.feed(
            b"\x1b[33mInfo: \x1b[0mRunning script \"agy-neon\" on /home/user/project\r\n\
              \x1b[>c\x1b[>q\x1b[c\x1b[?2026$p\x1b[?2027$p\x1b]11;?\x07\x1b[>4m\
              \x1b[?1049h\x1b[H\x1b[2J\x1b[?1049l\x1b[>4;2m\x1b[>5u\x1b[?u\x1b[0 q\
              \x1b]7501;state=idle:app=antigravity\x07\r\x1b[J\n\x1b[6C\
              \x1b[38;5;179m\xe2\x96\x84\x1b[38;5;208;48;5;208m\xe2\x96\x80\
              \x1b[38;5;203;48;5;209m\xe2\x96\x80\x1b[49m\xe2\x96\x84\x1b[m        \
              \x1b[94;1mAntigravity CLI 1.5.21\x1b[m\n",
        );
        assert_eq!(
            latched_release(&scanner),
            Some(Version::new(1, 5, 21)),
            "{:?}",
            scanner.latch()
        );
    }

    /// Issue #2642: `agy` 1.5.21 draws its header under its logo, from
    /// column 2 on row 7, when the folder line does not fit beside the logo,
    /// measured at 120 × 40 with a 122-character folder on 2026-12-02. These
    /// are the captured bytes up to the header's end.
    #[test]
    fn the_header_under_the_logo_latches_its_release() {
        let mut scanner = ReleaseScanner::new(40, 120, HEADER_RECOGNISERS).unwrap();
        scanner.feed(
            b"\x1b[>c\x1b[>q\x1b[c\x1b[?2026$p\x1b[?2027$p\x1b]11;?\x07\x1b[?5W\x1b[?2004h\
              \x1b[>4;2m\x1b[>5u\x1b[?u\x1b[0 q\x1b]7501;state=idle:app=antigravity\x07\
              \r\x1b[J\n\x1b[6C\x1b[38;5;179m\xe2\x96\x84\x1b[38;5;208;48;5;208m\xe2\x96\x80\
              \x1b[38;5;203;48;5;209m\xe2\x96\x80\x1b[49m\xe2\x96\x84\x1b[m\n\x1b[5D\
              \x1b[38;5;149;48;5;113m\xe2\x96\x80\x1b[38;5;143;48;5;107m\xe2\x96\x80\
              \x1b[38;5;173;48;5;173m\xe2\x96\x80\x1b[38;5;209;48;5;209m\xe2\x96\x80\
              \x1b[38;5;203;48;5;167m\xe2\x96\x80\xe2\x96\x80\x1b[m\n\x1b[7D\
              \x1b[38;5;107;48;5;113m\xe2\x96\x80\x1b[38;5;71;48;5;72m\xe2\x96\x80\
              \x1b[38;5;72;48;5;68m\xe2\x96\x80\x1b[38;5;67;49m\xe2\x96\x80\x1b[38;5;103m\xe2\x96\x80\
              \x1b[38;5;98;48;5;68m\xe2\x96\x80\x1b[38;5;97;48;5;62m\xe2\x96\x80\
              \x1b[38;5;132;48;5;97m\xe2\x96\x80\x1b[m\n\x1b[9D\x1b[38;5;78m\xe2\x96\x84\
              \x1b[48;5;74m\xe2\x96\x80\x1b[38;5;73m\xe2\x96\x80\x1b[m    \
              \x1b[38;5;68;48;5;69m\xe2\x96\x80\xe2\x96\x80\x1b[49m\xe2\x96\x84\x1b[m\r\n  \
              \x1b[38;5;75m\xe2\x96\x84\x1b[38;5;79;48;5;75m\xe2\x96\x80\x1b[38;5;75;49m\xe2\x96\x80\
              \x1b[m      \x1b[38;5;69m\xe2\x96\x80\x1b[48;5;69m\xe2\x96\x80\x1b[49m\xe2\x96\x84\
              \x1b[m\r\n\n  \x1b[94;1mAntigravity CLI 1.5.21\x1b[m\r\n",
        );
        assert_eq!(
            latched_release(&scanner),
            Some(Version::new(1, 5, 21)),
            "{:?}",
            scanner.latch()
        );
    }
}
