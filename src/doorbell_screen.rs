//! PRD #1666 part 3, round 5-wake: what an agent's screen shows, read
//! losslessly, and the measured recognisers the doorbell's admission asks.
//!
//! [`crate::pane_screen_text`] reduces a screen to trimmed, collapsed text rows,
//! which is right for a notice and wrong for a proof: it drops the dim
//! attribute that separates Codex's placeholder from typed text, collapses the
//! spaces inside a line, and loses where a row's text ends. [`Grid`] keeps every
//! cell of the screen with the attributes the profiles read, each row's
//! soft-wrap flag, the cursor, and the stream position it was taken at.
//!
//! The recognisers below each answer one question about one agent's screen,
//! from shapes measured on real launches (M1, M2): the empty ready composer,
//! the placeholder an agent draws while its input is empty, the deck's
//! own line held exactly in the composer, the dialogs that can open after the
//! agent is ready, and the rows that tie a redraw to the terminal width. None
//! of them authenticates a screen: a process that controls what the pane
//! draws can draw any of these frames.

/// One cell of the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridCell {
    /// The cell's text; empty for a cell nothing was written to, and for the
    /// second half of a wide character.
    pub text: String,
    pub bold: bool,
    pub dim: bool,
    pub inverse: bool,
    pub fg: vt100::Color,
    pub bg: vt100::Color,
}

impl GridCell {
    /// The cell's text, with an empty cell read as a blank.
    pub fn shown(&self) -> &str {
        if self.text.is_empty() {
            " "
        } else {
            &self.text
        }
    }

    /// Whether nothing visible is drawn in the cell.
    pub fn blank(&self) -> bool {
        self.text.trim().is_empty() && self.bg == vt100::Color::Default && !self.inverse
    }
}

/// A screen, cell by cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    pub rows: u16,
    pub cols: u16,
    pub cells: Vec<Vec<GridCell>>,
    /// Whether each row continues on the next (the agent's text ran past the
    /// right edge rather than ending with a line feed).
    pub wrapped: Vec<bool>,
    /// The cursor's row and column.
    pub cursor: (u16, u16),
    pub cursor_hidden: bool,
    pub alternate_screen: bool,
    /// How many bytes of the stream the screen was parsed from.
    pub out_seq: u64,
}

impl Grid {
    /// Read `screen` cell by cell.
    pub fn of(screen: &vt100::Screen, out_seq: u64) -> Self {
        let (rows, cols) = crate::vt_grid::size(screen);
        let mut cells = Vec::with_capacity(rows as usize);
        let mut wrapped = Vec::with_capacity(rows as usize);
        for r in 0..rows {
            let mut row = Vec::with_capacity(cols as usize);
            for c in 0..cols {
                let cell = screen.cell(r, c);
                row.push(match cell {
                    Some(cell) => GridCell {
                        text: if cell.is_wide_continuation() {
                            String::new()
                        } else {
                            cell.contents().to_string()
                        },
                        bold: cell.bold(),
                        dim: cell.dim(),
                        inverse: cell.inverse(),
                        fg: cell.fgcolor(),
                        bg: cell.bgcolor(),
                    },
                    None => GridCell {
                        text: String::new(),
                        bold: false,
                        dim: false,
                        inverse: false,
                        fg: vt100::Color::Default,
                        bg: vt100::Color::Default,
                    },
                });
            }
            cells.push(row);
            wrapped.push(screen.row_wrapped(r));
        }
        Self {
            rows,
            cols,
            cells,
            wrapped,
            cursor: screen.cursor_position(),
            cursor_hidden: screen.hide_cursor(),
            alternate_screen: screen.alternate_screen(),
            out_seq,
        }
    }

    /// Parse `bytes` from a fresh terminal at `rows` × `cols` and read the
    /// result: how a recorded trace becomes a fixture screen.
    pub fn parse(bytes: &[u8], rows: u16, cols: u16) -> Self {
        let mut parser = crate::vt_grid::parser(rows, cols, 0);
        parser.process(bytes);
        Self::of(parser.screen(), bytes.len() as u64)
    }

    pub fn cell(&self, row: u16, col: u16) -> Option<&GridCell> {
        self.cells.get(row as usize)?.get(col as usize)
    }

    /// Row `row` as drawn, every cell included: untouched cells as blanks,
    /// nothing trimmed.
    pub fn row_text(&self, row: u16) -> String {
        self.cells
            .get(row as usize)
            .map(|cells| cells.iter().map(GridCell::shown).collect())
            .unwrap_or_default()
    }

    /// The text of `len` cells of `row` from `col`.
    pub fn span_text(&self, row: u16, col: u16, len: u16) -> String {
        (col..col.saturating_add(len))
            .filter_map(|c| self.cell(row, c))
            .map(GridCell::shown)
            .collect()
    }

    /// The column just past the last non-blank cell of `row` (0 for a blank
    /// row).
    pub fn row_extent(&self, row: u16) -> u16 {
        self.cells
            .get(row as usize)
            .and_then(|cells| cells.iter().rposition(|c| !c.blank()))
            .map(|i| i as u16 + 1)
            .unwrap_or(0)
    }

    /// Whether every cell of `row` from `col` on is blank.
    pub fn blank_from(&self, row: u16, col: u16) -> bool {
        self.cells
            .get(row as usize)
            .is_some_and(|cells| cells.iter().skip(col as usize).all(GridCell::blank))
    }

    /// The last row with anything visible on it.
    pub fn last_drawn_row(&self) -> Option<u16> {
        (0..self.rows).rev().find(|&r| self.row_extent(r) > 0)
    }
}

impl Grid {
    /// The column just past the last cell anything was written to on `row`,
    /// written blanks included: a row an agent pads to the edge reaches
    /// [`Grid::cols`], while erased cells hold nothing.
    pub fn written_extent(&self, row: u16) -> u16 {
        self.cells
            .get(row as usize)
            .and_then(|cells| cells.iter().rposition(|c| !c.text.is_empty()))
            .map(|i| i as u16 + 1)
            .unwrap_or(0)
    }

    /// The text of `row` from `col`, trailing blanks removed.
    pub fn text_from(&self, row: u16, col: u16) -> String {
        let text: String = self
            .cells
            .get(row as usize)
            .map(|cells| {
                cells
                    .iter()
                    .skip(col as usize)
                    .map(GridCell::shown)
                    .collect()
            })
            .unwrap_or_default();
        text.trim_end().to_string()
    }
}

/// A dialog a recogniser found on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialog {
    /// One of the release's measured post-ready dialogs, by the name the
    /// key-effect measurements use (`update`, `trust`, `hooks`).
    Measured(&'static str),
    /// A screen with the dialog shape the profile knows (a highlighted
    /// numbered choice) but a title it does not.
    Unrecognised,
}

/// What the composer holds, against the line the deck typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposerText {
    /// Nothing typed: blank, or the agent's placeholder (`placeholder`).
    Empty { placeholder: bool },
    /// Exactly the line, with the cursor right after it.
    Exact,
    /// A strict prefix of the line, cursor at its end: still arriving.
    Prefix { chars: usize },
    /// Anything else, the line with the cursor elsewhere included.
    Other,
}

/// The composer a profile located.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Composer {
    /// The row holding the prompt glyph.
    pub prompt_row: u16,
    /// The last row the composer's text reaches.
    pub last_row: u16,
    /// The composer's text, its rows joined by the profile's wrap rule.
    pub text: String,
    /// The text is drawn in the agent's placeholder style: every visible
    /// cell dim, or for Claude Code also the tinted placeholder its profile
    /// describes ([`claude_composer`]).
    pub dim: bool,
    /// The cursor sits right after the text.
    pub cursor_at_end: bool,
    /// The composer's region holds something its text does not show: a
    /// line with nothing visible on it among others, or a blank the agent
    /// wrote into an otherwise empty box. Never empty, never the deck's line.
    pub hidden: bool,
}

/// How an agent's redraw after a size change reads through ConPTY, which
/// first repaints the old screen at the new size (PRD #2828,
/// [`crate::evidence_state`]).
#[derive(Clone, Copy)]
pub enum ConptyRedraw {
    /// Not measured: only the rules for a Unix PTY apply.
    Unmeasured,
    /// The profile's redraw marker comes through. A repaint after it is
    /// ConPTY's and ends what the marker allowed.
    Marker,
    /// The marker does not come through: after a whole repaint, whether the
    /// screen shows it was drawn for exactly this size. It must refuse every
    /// screen drawn for another size and cut or padded to this one.
    Repaint(fn(&vt100::Screen) -> bool),
}

/// The measured screen of one agent, across the releases its record lists.
#[derive(Clone, Copy)]
pub struct ScreenProfile {
    pub id: &'static str,
    /// The composer, wherever it is drawn, or `None` when the screen shows
    /// none (a dialog, another screen).
    pub composer: fn(&Grid) -> Option<Composer>,
    /// The ready screen: the composer, plus whatever the agent draws only
    /// while it waits for input.
    pub ready: fn(&Grid) -> bool,
    /// Whether the agent may still be starting, in a way that keeps an Enter
    /// until it has started and drops it on the next edit. `false` for an
    /// agent not known to do so.
    pub starting: fn(&Grid) -> bool,
    /// Whether a dim text in the composer is the agent's placeholder, which it
    /// showed while its input was empty and never over typed text in the
    /// measurements.
    pub placeholder: fn(&str) -> bool,
    pub dialog: fn(&Grid) -> Option<Dialog>,
    /// Whether the transcript shows `line` as a submitted user message.
    pub transcript_user_line: fn(&Grid, &str) -> bool,
    /// The bytes the agent writes first when it redraws its whole screen
    /// after a resize.
    pub redraw_marker: &'static [u8],
    /// The bytes another renderer of the same agent writes first instead,
    /// for a terminal that many rows high (issue #2916): one entry for each
    /// form that renderer has been measured to write, none when it has none.
    pub rows_redraw_markers: &'static [fn(u16) -> Vec<u8>],
    /// Whether a frame, read straight off the parser's screen, ties itself to
    /// the terminal's width, given every width the terminal has had.
    pub width_witness: fn(&vt100::Screen, &WidthsSeen) -> bool,
    /// What its redraw looks like through ConPTY.
    pub conpty: ConptyRedraw,
    /// Whether a frame, read straight off the parser's screen, ties itself
    /// to the two widths of the current width's pair (the even width `2k`
    /// and `2k + 1`) without telling them apart. The evidence state counts
    /// it, once the terminal has had both widths, only while the bytes since
    /// the parser started read the same at both widths
    /// ([`crate::evidence_state`]), so the screen is the agent's whichever of
    /// the two it drew for.
    pub pair_witness: fn(&vt100::Screen) -> bool,
    /// Whether a frame with no witness counts, once the bytes since the
    /// parser started read the same at every width the terminal has had in
    /// the generation, at one row count (issue #2262,
    /// [`crate::evidence_state`]). For an agent whose screen can show no
    /// witness for a long time: Codex in a pane under 32 rows draws no logo
    /// before its first prompt.
    pub agreement: bool,
    /// The narrowest pane the measurements cover; a narrower one refuses.
    pub min_cols: u16,
    /// How the agent ends a wait for a cursor position report, which decides
    /// when the generation's `B` turns false (PRD #1666 part 3, Q35-06; A2
    /// §4.2).
    pub cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd,
    /// How long the agent may take to redraw by itself after a size change,
    /// and which of its queries it waits on (PRD #1666 part 3, Q35-18a; A1
    /// §4.1). Advice for when to nudge or probe, never a safety fact.
    pub redraw: crate::composer_probe::query_wait::RedrawTiming,
}

impl ScreenProfile {
    /// The composer's content against `line`.
    pub fn holds(&self, grid: &Grid, line: &str) -> Option<ComposerText> {
        let composer = (self.composer)(grid)?;
        if composer.hidden {
            return Some(ComposerText::Other);
        }
        if composer.text.is_empty() || (composer.dim && (self.placeholder)(&composer.text)) {
            return Some(ComposerText::Empty {
                placeholder: !composer.text.is_empty(),
            });
        }
        if composer.dim {
            return Some(ComposerText::Other);
        }
        if !composer.cursor_at_end {
            return Some(ComposerText::Other);
        }
        if composer.text == line {
            return Some(ComposerText::Exact);
        }
        if line.starts_with(&composer.text) {
            return Some(ComposerText::Prefix {
                chars: composer.text.chars().count(),
            });
        }
        Some(ComposerText::Other)
    }

    /// The empty ready composer, with no dialog over it, as far as the screen
    /// shows: its placeholder or a blank one, with the cursor where an empty
    /// composer keeps it and nothing hidden in its region, as
    /// [`crate::doorbell_txn::Frame::empty_and_ready`] reads it, which says
    /// why the placeholder needs the cursor too. Not what the doorbell admits on alone: blanks the agent does
    /// not draw look the same, so the frame's input proof decides with it.
    pub fn empty_and_ready(&self, grid: &Grid) -> bool {
        grid.cols >= self.min_cols
            && (self.dialog)(grid).is_none()
            && (self.ready)(grid)
            && matches!(self.holds(grid, "\u{0}"), Some(ComposerText::Empty { .. }))
            && (self.composer)(grid).is_some_and(|c| c.cursor_at_end)
    }

    /// The agent's placeholder in the composer: drawn while its input is
    /// empty, so it confirms a withdrawal where a blank composer cannot.
    pub fn placeholder_empty(&self, grid: &Grid) -> bool {
        matches!(
            self.holds(grid, "\u{0}"),
            Some(ComposerText::Empty { placeholder: true })
        )
    }
}

/// The widths a generation's terminal has had (plan §2.2): an agent can only
/// draw for a width its terminal reported, so a witness that two widths draw
/// alike can still tell them apart while one of them never occurred.
#[derive(Clone, PartialEq, Eq)]
pub struct WidthsSeen {
    bits: Box<[u64; 1024]>,
}

impl std::fmt::Debug for WidthsSeen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("WidthsSeen").field(&self.list()).finish()
    }
}

impl WidthsSeen {
    /// Every width in `widths`.
    pub fn of(widths: impl IntoIterator<Item = u16>) -> Self {
        let mut seen = Self {
            bits: Box::new([0; 1024]),
        };
        for cols in widths {
            seen.record(cols);
        }
        seen
    }

    pub fn record(&mut self, cols: u16) {
        self.bits[cols as usize / 64] |= 1 << (cols % 64);
    }

    pub fn had(&self, cols: u16) -> bool {
        self.bits[cols as usize / 64] & (1 << (cols % 64)) != 0
    }

    /// Every width recorded, ascending.
    pub fn list(&self) -> Vec<u16> {
        (0..=u16::MAX).filter(|&w| self.had(w)).collect()
    }
}

/// Whether row `row` of `screen` was drawn to the right edge as one padded
/// row for this width, and ended there: its last cell holds a written blank
/// (padding, which an agent writes up to the width it believes in), the row
/// did not run on to the next one, it is not itself the run-on of the row
/// above, and the stream has moved the cursor off it ([`row_ended`]). A row
/// padded for a wider terminal runs past this edge, so the parser (which
/// always wraps at the edge) marks it wrapped once the cell past the edge
/// arrives; one padded for a narrower terminal stops short of the edge.
///
/// This holds for a row the agent draws in one run, as every witness row in
/// the measured redraws was, however the PTY splits its reads. A row drawn in
/// pieces with a cursor move between them, the first piece ending exactly at
/// the new edge, is not always told apart: a move off the row, or back along
/// the same row away from its last cell, reads as the row's end, and a move
/// the parser clamps to the last cell lets a one-cell next piece overwrite
/// that cell instead of running past it.
fn padded_edge_row(screen: &vt100::Screen, row: u16) -> bool {
    let (_, cols) = crate::vt_grid::size(screen);
    let padded = screen
        .cell(row, cols - 1)
        .is_some_and(|c| c.has_contents() && c.contents().trim().is_empty());
    padded
        && !screen.row_wrapped(row)
        && (row == 0 || !screen.row_wrapped(row - 1))
        && row_ended(screen, row)
}

/// Whether the stream shows that row `row` ended at this width: the cursor is
/// off the row's last cell. Writing that cell leaves the parser's cursor on
/// it, waiting to wrap, so a PTY read that ends there has delivered a row
/// that a wider redraw continues past the edge in the next read; a carriage
/// return, a line feed, a cursor move or the next row drawn takes the cursor
/// away and ends the row. Until one arrives the row is not a witness, however
/// the screen looks.
fn row_ended(screen: &vt100::Screen, row: u16) -> bool {
    let (_, cols) = crate::vt_grid::size(screen);
    let (cursor_row, cursor_col) = screen.cursor_position();
    cursor_row != row || cursor_col < cols - 1
}

/// Whether row `row` of `screen` holds `N.` from column `col`.
fn screen_numbered(screen: &vt100::Screen, row: u16, col: u16) -> bool {
    let (_, cols) = crate::vt_grid::size(screen);
    let mut digits = 0;
    for c in col..cols {
        let text = screen.cell(row, c).map(vt100::Cell::contents).unwrap_or("");
        if text.len() == 1 && text.as_bytes()[0].is_ascii_digit() {
            digits += 1;
            continue;
        }
        return digits > 0 && text == ".";
    }
    false
}

/// Whether row `row` of `screen` reads `prefix` from column `col`, one
/// character per cell.
fn screen_text_starts(screen: &vt100::Screen, row: u16, col: u16, prefix: &str) -> bool {
    prefix.chars().enumerate().all(|(i, ch)| {
        screen.cell(row, col + i as u16).is_some_and(|c| {
            let mut text = c.contents().chars();
            text.next() == Some(ch) && text.next().is_none()
        })
    })
}

/// Where the first `needle` sits in `bytes`.
pub fn find_marker(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    bytes.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// Codex (measured on 0.160.0 and 0.164.0, M2, 2026-10-24)
// ---------------------------------------------------------------------------

/// Codex's composer indent: text starts two cells in, after `› `.
const CODEX_INDENT: u16 = 2;

/// The texts Codex shows, dim, in an empty composer.
fn codex_placeholder(text: &str) -> bool {
    matches!(
        text,
        "Ask Codex to do anything" | "Ask a follow-up question"
    )
}

fn codex_glyph(grid: &Grid, row: u16) -> Option<&GridCell> {
    grid.cell(row, 0).filter(|c| c.text == "›")
}

/// A numbered choice after the glyph: `› 1. …`.
fn codex_numbered(grid: &Grid, row: u16) -> bool {
    let text = grid.text_from(row, CODEX_INDENT);
    let digits = text.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && text[digits..].starts_with('.')
}

/// Append Codex's next wrapped row to the text read so far. Codex wraps a
/// long line at a space, which the row break replaces, or right after a
/// hyphen or a slash, which keeps its place with no space after it. Its
/// composer wraps with `textwrap`'s default options (`Options::new(width)`,
/// `tui/src/bottom_pane/textarea/wrapping.rs` at `rust-v0.164.0`), whose
/// Unicode line-break word separator allows a break after `-` and after `/`
/// inside a word. Both were measured on live Codex 0.164.0, drawing the
/// deck's line naming its absolute path: `…/dad-tests-3260328-` over
/// `xsMumn/…` (`inbox/codex/009`, 2026-11-10, issue #1730), and
/// `…/deck-under-test/` over `dot-agent-deck inbox fetch`
/// (`inbox/probe/043`, 2026-11-20). So a row that ends in `-` or `/` joins
/// the next with nothing between them, and any other row with one space.
/// The reading is the deck's own line exactly when the rows came from
/// wrapping it; a draft whose own text has a hyphen or slash before a space
/// at the wrap point reads without that space, as text the deck did not type.
pub fn codex_join_wrapped(text: &mut String, next: &str) {
    if !(text.ends_with('-') || text.ends_with('/')) {
        text.push(' ');
    }
    text.push_str(next);
}

/// The composer: the lowest row whose first cell is a bold `›` that is
/// neither dim (a submitted message in the transcript, whose glyph Codex
/// draws dim) nor inverse (a dialog's highlighted choice), with its text from column 2 and the rows
/// below it at the same indent until a blank row, joined as Codex wrapped
/// them ([`codex_join_wrapped`]).
fn codex_composer(grid: &Grid) -> Option<Composer> {
    let prompt_row = (0..grid.rows).rev().find(|&r| {
        codex_glyph(grid, r).is_some_and(|c| c.bold && !c.dim && !c.inverse)
            && !codex_numbered(grid, r)
    })?;
    let mut text = grid.text_from(prompt_row, CODEX_INDENT);
    let mut last_row = prompt_row;
    let mut row = prompt_row + 1;
    while row < grid.rows {
        let next = grid.text_from(row, CODEX_INDENT);
        if next.is_empty() || !grid.text_from(row, 0).starts_with("  ") {
            break;
        }
        // A row below the composer that is not its continuation: the model
        // line and the footer sit after a blank row.
        codex_join_wrapped(&mut text, next.trim_start());
        last_row = row;
        row += 1;
    }
    let mut dim = true;
    let mut any = false;
    for r in prompt_row..=last_row {
        let from = if r == prompt_row { CODEX_INDENT } else { 0 };
        for cell in grid.cells[r as usize].iter().skip(from as usize) {
            if !cell.text.trim().is_empty() {
                any = true;
                dim &= cell.dim;
            }
        }
    }
    let end_col = if last_row == prompt_row {
        CODEX_INDENT + grid.text_from(prompt_row, CODEX_INDENT).chars().count() as u16
    } else {
        grid.text_from(last_row, 0).chars().count() as u16
    };
    let cursor_at_end = if text.is_empty() || (any && dim) {
        grid.cursor == (prompt_row, CODEX_INDENT)
    } else {
        grid.cursor == (last_row, end_col)
    };
    Some(Composer {
        prompt_row,
        last_row,
        text,
        dim: any && dim,
        cursor_at_end,
        hidden: false,
    })
}

/// What Codex's input box shows of a text the deck pasted into it (issue
/// #2997).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PastedText {
    /// The box shows that text and nothing else, with the cursor after it, or
    /// `[Pasted Content N chars]` alone, `N` being its number of characters.
    Exact,
    /// It shows something else, or part of the text.
    Other,
    /// The box can't be read against the text: Codex scrolled it, the pane is
    /// narrower than the measurements cover, or the text has characters that
    /// take no cell of their own.
    Unreadable,
}

/// The blank Codex keeps at the right of its box, where it draws the arrows of
/// a box it scrolled.
const CODEX_RIGHT_MARGIN: u16 = 1;

/// The longest paste, in characters, Codex shows as it is.
const CODEX_PASTE_SHOWN: usize = 1000;

/// Read Codex's input box against `text`, pasted into it with line breaks as
/// LF and no blanks at its end (issue #2997, measured on 0.180.0 at 40 × 100
/// and 24 × 80).
///
/// Codex starts a row at each line break, a blank line included, and wraps a
/// longer line at a blank, which the row's end replaces, or inside a word. So
/// a row's end is a line break unless the next word didn't fit on the row.
/// What the screen can't tell is how many blanks stood at a row's end, and
/// whether a line that happens to fill its row ended there. A tab takes one
/// blank cell. A paste of more than 1000 characters shows as `[Pasted Content
/// N chars]`: only its length is read.
pub fn codex_box_against(grid: &Grid, text: &str) -> PastedText {
    use unicode_width::UnicodeWidthChar;
    if grid.cols < CODEX_PROFILE.min_cols {
        return PastedText::Unreadable;
    }
    let Some(prompt_row) = (0..grid.rows)
        .rev()
        .find(|&r| codex_glyph(grid, r).is_some_and(|c| c.bold && !c.dim && !c.inverse))
    else {
        return PastedText::Other;
    };
    let chars = text.chars().count();
    if codex_box_shows(grid, prompt_row, text)
        || (chars > CODEX_PASTE_SHOWN
            && codex_box_shows(grid, prompt_row, &format!("[Pasted Content {chars} chars]")))
    {
        return PastedText::Exact;
    }
    let scrolled = (prompt_row..grid.rows).any(|r| {
        grid.cell(r, grid.cols - CODEX_RIGHT_MARGIN)
            .is_some_and(|c| matches!(c.text.as_str(), "↑" | "↓"))
    });
    let unmeasured = text
        .chars()
        .any(|c| !matches!(c, '\n' | '\t') && c.width().unwrap_or(0) == 0);
    if scrolled || unmeasured {
        PastedText::Unreadable
    } else {
        PastedText::Other
    }
}

/// Whether the box at `prompt_row` shows exactly `text`
/// ([`codex_box_against`]).
fn codex_box_shows(grid: &Grid, prompt_row: u16, text: &str) -> bool {
    use unicode_width::UnicodeWidthStr;
    let blank = [' ', '\t'];
    let width = grid.cols - CODEX_INDENT - CODEX_RIGHT_MARGIN;
    let mut rest = text;
    let mut row = prompt_row;
    loop {
        if row >= grid.rows
            || (row > prompt_row
                && (0..CODEX_INDENT).any(|c| grid.cell(row, c).is_none_or(|cell| !undrawn(cell))))
        {
            return false;
        }
        let drawn = grid.cells[row as usize]
            .iter()
            .skip(CODEX_INDENT as usize)
            .filter(|cell| !undrawn(cell));
        if drawn.clone().any(|cell| cell.dim || cell.inverse) {
            return false;
        }
        let cells = drawn_extent(grid, row).saturating_sub(CODEX_INDENT);
        let Some(after) = after_drawn(rest, &codex_box_row(grid, row)) else {
            return false;
        };
        let next = after.trim_start_matches(blank);
        // A line that fills its row leaves the cursor, and Codex a blank row
        // for it, on the next.
        let filled = cells == width;
        if next.is_empty() {
            let cursor = if filled {
                (row + 1, CODEX_INDENT)
            } else {
                (row, CODEX_INDENT + cells)
            };
            return !text.is_empty()
                && grid.cursor == cursor
                && codex_box_ends(grid, cursor.0, row);
        }
        if let Some(line) = next.strip_prefix('\n') {
            rest = line;
            let blank_line = line.trim_start_matches(blank).starts_with('\n');
            if filled
                && drawn_extent(grid, row + 1) == 0
                && (!blank_line || drawn_extent(grid, row + 2) == 0)
            {
                row += 1;
            }
        } else {
            let gap = after.chars().count() - next.chars().count();
            let word = next.split_whitespace().next().unwrap_or_default();
            if cells as usize + gap + word.width() <= width as usize {
                return false;
            }
            rest = next;
        }
        row += 1;
    }
}

/// Whether `cell` shows no character. Its colours don't count, unlike in
/// [`GridCell::blank`]: Codex tints its whole box once the terminal has told
/// it its colours.
fn undrawn(cell: &GridCell) -> bool {
    cell.text.trim().is_empty()
}

/// The column just past the last character on `row`, a wide one's second cell
/// included; 0 for a row with none, or past the screen.
fn drawn_extent(grid: &Grid, row: u16) -> u16 {
    use unicode_width::UnicodeWidthStr;
    let Some(cells) = grid.cells.get(row as usize) else {
        return 0;
    };
    cells
        .iter()
        .rposition(|cell| !undrawn(cell))
        .map_or(0, |last| (last + cells[last].text.width().max(1)) as u16)
}

/// The text Codex drew on `row` of its box: a wide character once, trailing
/// blanks removed.
fn codex_box_row(grid: &Grid, row: u16) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut text = String::new();
    let mut col = CODEX_INDENT;
    while let Some(cell) = grid.cell(row, col) {
        text.push_str(cell.shown());
        col += if cell.text.width() == 2 { 2 } else { 1 };
    }
    text.truncate(text.trim_end().len());
    text
}

/// What is left of `text` after the characters `drawn` shows of it, a tab
/// drawn as a blank; `None` when `drawn` isn't its start.
fn after_drawn<'t>(text: &'t str, drawn: &str) -> Option<&'t str> {
    let mut rest = text.chars();
    for shown in drawn.chars() {
        let typed = rest.next()?;
        if typed != shown && !(typed == '\t' && shown == ' ') {
            return None;
        }
    }
    Some(rest.as_str())
}

/// Whether Codex's box ends at `last`, or at the blank row `cursor_row` below
/// it where the cursor stands: a blank row follows, or the rule Codex draws
/// from edge to edge where the terminal didn't tell it its colours, then at
/// most one block of rows (its status line), and nothing after that starts where the box's text
/// does.
fn codex_box_ends(grid: &Grid, cursor_row: u16, last: u16) -> bool {
    let blank = |r: u16| drawn_extent(grid, r) == 0;
    if cursor_row > last && !blank(cursor_row) {
        return false;
    }
    if cursor_row + 1 < grid.rows && !blank(cursor_row + 1) && !claude_rule(grid, cursor_row + 1) {
        return false;
    }
    let status = (cursor_row + 1..grid.rows).find(|&r| !blank(r));
    let below = status.and_then(|s| (s..grid.rows).find(|&r| blank(r)));
    below.is_none_or(|below| {
        (below..grid.rows)
            .all(|r| blank(r) || (0..=CODEX_INDENT).all(|c| grid.cell(r, c).is_some_and(undrawn)))
    })
}

/// The ready screen: the composer, and `? for shortcuts` on the last drawn
/// row, which Codex hid while its composer held text in the measurements.
fn codex_ready(grid: &Grid) -> bool {
    let Some(composer) = codex_composer(grid) else {
        return false;
    };
    let Some(footer) = grid.last_drawn_row() else {
        return false;
    };
    let footer_text = grid.text_from(footer, 0);
    let footer_text = footer_text.trim_start();
    footer > composer.last_row
        && (footer_text.starts_with("? for shortcuts") || footer_text.contains("· ? for shortcuts"))
}

/// The most rows [`codex_status_line`] reads: Codex 0.178.0 wrapped its
/// status line over at most three, and cut a longer one with `…` on the
/// third (measured in panes 40 to 60 columns wide, PRD #2828).
const CODEX_STATUS_ROWS: usize = 3;

/// Codex's status line on its ready screen (issue #2130): the rows just above
/// the `? for shortcuts` row, up to the blank row or the rule below the
/// composer, each read from Codex's indent with its trailing blanks removed
/// and joined with a `\n` (`<model> <reasoning> · <directory>` by default).
/// 0.164.0 drew it on one row (measured at 50 × 200 and 24 × 80, with and
/// without a `/cd` or `/worktree`); 0.178.0 wraps it once the thread's name
/// makes it wider than the pane (PRD #2828). No row holds a `\n` of its own,
/// so each one is where Codex broke the line, and what stood there (a blank,
/// several, or nothing after a hyphen or a slash) isn't known. A wide
/// character, or one joined from several, reads as
/// [`crate::composer_probe::keymap::CODEX_UNREADABLE`]
/// ([`codex_status_row`]).
///
/// `None` when the screen isn't [`codex_ready`], there is no such row or more
/// than [`CODEX_STATUS_ROWS`], or a row can't be read.
pub fn codex_status_line(grid: &Grid) -> Option<String> {
    if !codex_ready(grid) {
        return None;
    }
    let composer = codex_composer(grid)?;
    let footer = grid.last_drawn_row()?;
    let mut lines = Vec::new();
    for row in (composer.last_row + 1..footer).rev() {
        let text = grid.row_text(row);
        let text = text.trim();
        if text.is_empty() || text.chars().all(|c| c == '─') {
            break;
        }
        if lines.len() == CODEX_STATUS_ROWS {
            return None;
        }
        lines.push(codex_status_row(grid, row)?);
    }
    lines.reverse();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The footer's words while Codex keeps an Enter pressed before its session
/// existed (0.164.0's recording; `codex-rs/tui/src/startup_draft_input.rs` and
/// `chatwidget/startup_submission.rs` at 0.179.0).
const CODEX_KEEPS_ENTER: &str = "Waiting for startup";

/// Codex may still be starting: it says that it keeps an Enter, or its ready
/// screen has no status line yet, which it draws once it knows its session. A
/// Codex whose status line is turned off reads as starting for good, so this
/// may only ever make the deck wait longer.
fn codex_starting(grid: &Grid) -> bool {
    let keeps_enter =
        codex_composer(grid)
            .zip(grid.last_drawn_row())
            .is_some_and(|(composer, footer)| {
                footer > composer.last_row
                    && grid
                        .text_from(footer, 0)
                        .trim_start()
                        .starts_with(CODEX_KEEPS_ENTER)
            });
    keeps_enter || (codex_ready(grid) && codex_status_line(grid).is_none())
}

/// One row of [`codex_status_line`]. `None` when something is drawn in its
/// indent, a cell holds a control character, a wide character isn't followed
/// by the empty cell that is its second half, or a mark joined a `/`, `~`, `·`
/// or blank: reading that as unreadable would hide that a folder starts
/// there.
///
/// A cell that isn't one printable character one column wide reads as
/// [`CODEX_UNREADABLE`], and a wide one's second half as nothing, so the text
/// around it stands as Codex drew it: Codex moves the cursor after each wide
/// character (measured on 0.178.0, PRD #2828). It doesn't after one it takes
/// for narrow, so if this parser takes that one for wide, the rest of the row
/// stands further right and its end may be gone. A row holding such a cell
/// and drawn to its last column therefore ends with a [`CODEX_UNREADABLE`],
/// and isn't read when it ends in a `·`, which that would hide.
fn codex_status_row(grid: &Grid, row: u16) -> Option<String> {
    use crate::composer_probe::keymap::CODEX_UNREADABLE;
    use unicode_width::UnicodeWidthChar;
    if (0..CODEX_INDENT).any(|c| grid.cell(row, c).is_none_or(|cell| !cell.blank())) {
        return None;
    }
    let cells = grid.cells.get(row as usize)?;
    let mut line = String::new();
    let mut unreadable = false;
    let mut cells_left = cells.iter().skip(CODEX_INDENT as usize);
    while let Some(cell) = cells_left.next() {
        let Some(first) = cell.text.chars().next() else {
            line.push(' ');
            continue;
        };
        let joined = cell.text.chars().nth(1).is_some();
        if cell.text.chars().any(char::is_control)
            || (joined && (matches!(first, '/' | '~' | '·') || first.is_whitespace()))
        {
            return None;
        }
        let wide = first.width() == Some(2);
        if wide && !cells_left.next().is_some_and(|half| half.text.is_empty()) {
            return None;
        }
        if wide || first.width() != Some(1) || joined {
            unreadable = true;
            line.push(CODEX_UNREADABLE);
        } else {
            line.push(first);
        }
    }
    let mut line = line.trim_end().to_string();
    if unreadable && grid.row_extent(row) + 1 >= grid.cols {
        if line.ends_with('·') {
            return None;
        }
        line.push(CODEX_UNREADABLE);
    }
    Some(line)
}

/// Issue #2385: how far above the composer's prompt row [`turn_running`]
/// looks for the block its hint sits in.
const TURN_HINT_ROWS: u16 = 16;

/// Issue #2385: whether `grid` shows a turn still running: the parenthesised
/// `(… esc to interrupt)` Claude Code and Codex draw on their spinner line, in
/// the block of rows drawn right above the composer `profile` finds (its
/// spinner, and a task list under it), not in the transcript above that
/// block's first blank row, where an agent's own text could say it. Claude
/// Code 2.1.358 draws those words under its composer instead, and only while
/// the composer is empty (measured 2026-12-25, issue #2985), so for Claude Code
/// they also count there, and so does a spinner line without them
/// ([`claude_spinner`]). It draws neither while it writes its reply with text
/// in the composer. `false` with no composer. A ring past the busy bound waits
/// while it shows: the card's busy status went unrefreshed, but the screen says
/// the agent is still working.
pub fn turn_running(profile: &ScreenProfile, grid: &Grid) -> bool {
    let Some(composer) = (profile.composer)(grid) else {
        return false;
    };
    let claude = profile.id == CLAUDE_PROFILE.id;
    if claude && claude_footer_hint(grid, &composer) {
        return true;
    }
    let rule = |text: &str| !text.trim().is_empty() && text.trim().chars().all(|c| c == '─');
    let mut in_block = false;
    for row in (composer.prompt_row.saturating_sub(TURN_HINT_ROWS)..composer.prompt_row).rev() {
        let text = grid.row_text(row);
        if text.trim().is_empty() || (!in_block && rule(&text)) {
            if in_block {
                return false;
            }
            continue;
        }
        in_block = true;
        if claude && claude_spinner(&text) {
            return true;
        }
        let text = text.to_lowercase();
        if let Some(at) = text.find("esc to interrupt")
            && text[..at].contains('(')
            && text[at..].contains(')')
        {
            return true;
        }
    }
    false
}

/// Codex's dialogs (update, folder trust, hooks review, measured): a bold
/// title at row 1, column 2, and a highlighted choice — `›` at column 0,
/// bold and inverse, then `N.` — drawn to the right edge. Text that merely
/// mentions a dialog's words in the transcript has neither.
/// Without such a choice, Codex 0.178.0's hooks browser
/// ([`codex_hooks_browser`]) is an unrecognised dialog.
fn codex_dialog(grid: &Grid) -> Option<Dialog> {
    let choice = (0..grid.rows).any(|r| {
        codex_glyph(grid, r).is_some_and(|c| c.inverse && c.bold)
            && codex_numbered(grid, r)
            && grid.written_extent(r) == grid.cols
    });
    if !choice {
        return codex_hooks_browser(grid).then_some(Dialog::Unrecognised);
    }
    let title_bold = grid.cell(1, 2).is_some_and(|c| c.bold);
    let title = grid.text_from(1, 2);
    Some(match title.as_str() {
        t if title_bold && t.starts_with("Update available") => Dialog::Measured("update"),
        "Folder access" if title_bold => Dialog::Measured("trust"),
        "Hooks need review" if title_bold => Dialog::Measured("hooks"),
        _ => Dialog::Unrecognised,
    })
}

/// Codex 0.178.0's hooks browser, which its hooks question's **Review hooks**
/// opens: the list of hook events (footer `t trust all · enter review · esc
/// close`) and one event's hooks (`t trust · esc back`), measured in a deck
/// pane's terminal (`codex-0.178.0-hooks-list-50x200`). A highlighted row, `›`
/// at column 0 bold and inverse with no `N.` after it, and a last drawn row
/// that ends in `esc close` or `esc back`. Read as an unrecognised dialog:
/// keys typed there go to the browser, where `t` trusts hooks, and Codex draws
/// its ready composer for a moment before the browser opens, so no guard
/// should rest on the box having been touched.
fn codex_hooks_browser(grid: &Grid) -> bool {
    let highlighted = (0..grid.rows).any(|r| {
        codex_glyph(grid, r).is_some_and(|c| c.inverse && c.bold) && !codex_numbered(grid, r)
    });
    let footer = grid.last_drawn_row().is_some_and(|r| {
        let text = grid.text_from(r, 0);
        text.ends_with("esc close") || text.ends_with("esc back")
    });
    highlighted && footer
}

/// A submitted user message in Codex's transcript: `›` at column 0 drawn
/// dim (Codex writes it bold then dim, which leaves it dim; the composer's
/// glyph is bold and not dim), its text from column 2 with continuation
/// rows at the same indent, above the composer.
fn codex_transcript_user_line(grid: &Grid, line: &str) -> bool {
    let composer_row = codex_composer(grid)
        .map(|c| c.prompt_row)
        .unwrap_or(grid.rows);
    (0..composer_row).any(|r| {
        if !codex_glyph(grid, r).is_some_and(|c| c.dim && !c.inverse) {
            return false;
        }
        let mut text = grid.text_from(r, CODEX_INDENT);
        let mut row = r + 1;
        while row < composer_row {
            let next = grid.text_from(row, 0);
            if next.trim().is_empty() || !next.starts_with("  ") {
                break;
            }
            codex_join_wrapped(&mut text, next.trim());
            row += 1;
        }
        text == line
    })
}

/// Whether a frame ties itself to the width it was drawn at (`seen`: every
/// width the generation's terminal has had). Either a padded edge row
/// ([`padded_edge_row`]) of a shape Codex pads to the edge: a dialog's
/// highlighted choice (`›` bold and inverse, then `N.`), or the dim
/// `Worked for …` row under a finished turn, every cell dim. Or a rule of `─`
/// from edge to edge that ended there ([`ended_rule_row`]), as 0.178.0 draws
/// above and below its input box. Or the notice at the right edge of the last
/// row ([`codex_notice_at_edge`]). Or Codex's start-up logo ([`codex_logo`])
/// while the terminal has never had the other width of the pair that draws it
/// in the same place; once it has, the logo is the profile's pair witness
/// instead.
///
/// The rule and the notice are what a just-started 0.178.0 shows after a
/// size change (issue #2940): it has no choice row and no finished turn, and
/// once the terminal has had two widths its rule reads differently at each,
/// so nothing else made such a frame Clean.
fn codex_width_witness(screen: &vt100::Screen, seen: &WidthsSeen) -> bool {
    let (rows, cols) = crate::vt_grid::size(screen);
    let edge_row = (0..rows).any(|r| {
        padded_edge_row(screen, r) && {
            let glyph = screen.cell(r, 0);
            let choice = glyph.is_some_and(|c| c.contents() == "›" && c.bold() && c.inverse())
                && screen_numbered(screen, r, CODEX_INDENT);
            let turn = screen_text_starts(screen, r, CODEX_INDENT, "Worked for ")
                && (0..cols).all(|c| screen.cell(r, c).is_some_and(vt100::Cell::dim));
            choice || turn
        }
    });
    if edge_row || (0..rows).any(|r| ended_rule_row(screen, r)) || codex_notice_at_edge(screen) {
        return true;
    }
    codex_logo(screen) && !seen.had(cols ^ 1)
}

/// The notice Codex aligns right on the terminal's last row, `⚠ 1 warning ·
/// f2 to view`, whole and one written blank short of the right edge: where
/// 0.160.0, 0.164.0 and 0.169.0 drew it in every recorded frame that has one,
/// and 0.179.0 through ConPTY (measured 2026-12-20 at 109, 110 and 120
/// columns). It ties a screen ConPTY repainted to the size Codex drew for:
/// shown in a wider pane the old notice ends further left, in a narrower one
/// its end is cut off, and in a taller one it is not on the last row. A row
/// that runs on from the one above is the end of a wider one, so it is no
/// sign either.
///
/// **The deck relies on it, and Codex may stop drawing it**: it shows the
/// notice only while it has a warning the user has not dismissed. In a deck's
/// pane 0.179.0 has one because `wrap` starts it with `-c`. In the
/// recordings of a Windows pane no other sign followed a size change, so
/// without the notice the doorbell did not become ready there again.
fn codex_notice_at_edge(screen: &vt100::Screen) -> bool {
    let (rows, cols) = crate::vt_grid::size(screen);
    let row = rows - 1;
    let padded = screen
        .cell(row, cols - 1)
        .is_some_and(|c| c.contents() == " ");
    if !padded || !row_ended(screen, row) || (row > 0 && screen.row_wrapped(row - 1)) {
        return false;
    }
    let text: String = (0..cols - 1)
        .filter_map(|c| screen.cell(row, c))
        .map(|c| if c.has_contents() { c.contents() } else { " " })
        .collect();
    text.strip_suffix(" · f2 to view")
        .and_then(|t| {
            t.strip_suffix(" warnings")
                .or_else(|| t.strip_suffix(" warning"))
        })
        .map(|t| t.trim_end_matches(|c: char| c.is_ascii_digit()))
        .is_some_and(|t| t.ends_with("  ⚠ "))
}

/// Codex's logo before the first prompt, centred with its top row starting
/// at column `cols / 2 - 5` (measured at eleven widths from 90 to 200 on
/// 0.160.0 and 0.164.0). That formula puts the logo of the two widths `2k`
/// and `2k + 1` in the same place, so it ties a frame to the pair, not to
/// one width of it: Codex's width witness while the terminal has had only
/// one width of the pair, and its pair witness after that.
fn codex_logo(screen: &vt100::Screen) -> bool {
    let (rows, cols) = crate::vt_grid::size(screen);
    let braille = |r: u16, c: u16| {
        screen.cell(r, c).is_some_and(|cell| {
            cell.contents()
                .chars()
                .next()
                .is_some_and(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch))
        })
    };
    let Some((_, first)) =
        (0..rows).find_map(|r| (0..cols).find(|&c| braille(r, c)).map(|c| (r, c)))
    else {
        return false;
    };
    (cols / 2).checked_sub(5) == Some(first)
}

/// A profile with no sign that two widths draw alike.
fn no_pair_witness(_screen: &vt100::Screen) -> bool {
    false
}

/// Codex 0.160.0 and 0.164.0: alternate screen; after a resize Codex waits
/// about two seconds, then redraws the whole screen at the new width
/// (`ESC[?2026h ESC[1;1H ESC[J`; after each of 10 resizes and 10 nudges on
/// each release, before and after a first prompt).
pub static CODEX_PROFILE: ScreenProfile = ScreenProfile {
    id: "codex-2026-10",
    composer: codex_composer,
    ready: codex_ready,
    starting: codex_starting,
    placeholder: codex_placeholder,
    dialog: codex_dialog,
    transcript_user_line: codex_transcript_user_line,
    redraw_marker: b"\x1b[?2026h\x1b[1;1H\x1b[J",
    rows_redraw_markers: &[],
    width_witness: codex_width_witness,
    conpty: ConptyRedraw::Repaint(codex_notice_at_edge),
    pair_witness: codex_logo,
    agreement: true,
    min_cols: 80,
    // P-WE: every production CPR wait in `codex-rs/tui` ends before the next
    // `?2026h` its own control flow writes (M-WE checks it on the binaries).
    cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd::SyncBegin,
    // crossterm's `position()` polls for its reply for 2000 ms on the draw
    // path (`crossterm-ed1cdab.md:342–371`), the "about two seconds, then
    // redraws" above, and M41's slope; only the CPR wait blocks its input
    // loop (DA1 and OSC 10/11 are read before it starts).
    redraw: crate::composer_probe::query_wait::RedrawTiming {
        per_size_change: std::time::Duration::from_millis(2000),
        margin: std::time::Duration::from_millis(500),
        cap: std::time::Duration::from_secs(120),
        waits_on: &[crate::composer_probe::query_ledger::QueryKind::Cpr],
    },
};

// ---------------------------------------------------------------------------
// Claude Code (measured on 2.1.310, M1, 2026-10-24)
// ---------------------------------------------------------------------------

/// Claude Code's composer indent: text starts two cells in, after `❯` and a
/// no-break space.
const CLAUDE_INDENT: u16 = 2;

/// A rule Claude Code draws across the whole width above and below its
/// composer.
fn claude_rule(grid: &Grid, row: u16) -> bool {
    grid.written_extent(row) == grid.cols
        && grid
            .cells
            .get(row as usize)
            .is_some_and(|cells| cells.iter().all(|c| c.text == "─"))
}

/// The composer: `❯` at column 0 on the row below a full-width rule, its text
/// from column 2 and the rows below it at the same indent up to the next
/// full-width rule, joined at single spaces (Claude Code wraps at word
/// boundaries). A user message in the transcript is painted on a background
/// colour; the composer's glyph is not.
fn claude_composer(grid: &Grid) -> Option<Composer> {
    let prompt_row = (1..grid.rows).rev().find(|&r| {
        grid.cell(r, 0)
            .is_some_and(|c| c.text == "❯" && c.bg == vt100::Color::Default)
            && claude_rule(grid, r - 1)
    })?;
    let close = (prompt_row + 1..grid.rows).find(|&r| claude_rule(grid, r))?;
    let mut text = grid.text_from(prompt_row, CLAUDE_INDENT);
    let mut last_row = prompt_row;
    // Every row up to the closing rule: Claude Code draws one row or more
    // for each line of its input, and a line with nothing visible on it
    // (blank, or only spaces, which it does not draw) is a row of nothing,
    // with whatever follows it still below. So a blank row is hidden content
    // when text follows it, or when nothing else is drawn; a blank row after
    // the text is read as before.
    let mut blank_line = text.is_empty() && close > prompt_row + 1;
    let mut gap = text.is_empty();
    for row in prompt_row + 1..close {
        let next = grid.text_from(row, 0);
        if next.trim().is_empty() {
            gap = true;
            continue;
        }
        blank_line |= gap;
        // Claude Code 2.1.356 wraps its input right after a `/` as well as
        // at a space, so the deck's line naming a long path runs on with no
        // space there (recorded 2026-12-23, `claude-2.1.356-long-path-24x80`).
        // As for Codex ([`codex_join_wrapped`]), a draft with a space right
        // after a `/` at the wrap point reads without it.
        if !(text.is_empty() || text.ends_with('/')) {
            text.push(' ');
        }
        text.push_str(next.trim());
        last_row = row;
    }
    // Blanks written as cells on the prompt row say nothing either way:
    // Claude Code writes typed spaces after a repaint, and clearing them
    // with `End` then `Ctrl+U` writes blanks over them (measured on 2.1.310,
    // 2026-10-26), so an empty box can draw them. The input epoch decides
    // (`crate::doorbell_txn::Frame::touched`).
    let mut dim = true;
    let mut any = false;
    let mut shown = Vec::new();
    for r in prompt_row..=last_row {
        let from = if r == prompt_row { CLAUDE_INDENT } else { 0 };
        for cell in grid.cells[r as usize].iter().skip(from as usize) {
            if !cell.text.trim().is_empty() {
                any = true;
                dim &= cell.dim;
                shown.push(cell);
            }
        }
    }
    let start = (prompt_row, CLAUDE_INDENT);
    let painted = claude_painted_cursor(grid, prompt_row, close);
    let at_start = grid.cursor == start || painted == Some(start);
    // Claude Code 2.1.353's light theme draws the placeholder in colour 240
    // and not dim (recorded 2026-12-20, `claude-2.1.353-menus-light-50x200`);
    // its dark theme and every earlier recording draw it dim.
    let placeholder_style =
        any && (dim || (claude_tinted(&shown) && at_start && claude_placeholder(&text)));
    let end_col = if last_row == prompt_row {
        CLAUDE_INDENT + grid.text_from(prompt_row, CLAUDE_INDENT).chars().count() as u16
    } else {
        grid.text_from(last_row, 0).chars().count() as u16
    };
    let end = if text.is_empty() || placeholder_style {
        start
    } else {
        (last_row, end_col)
    };
    let cursor_at_end = grid.cursor == end || painted == Some(end);
    Some(Composer {
        prompt_row,
        last_row,
        text,
        dim: placeholder_style,
        cursor_at_end,
        hidden: blank_line,
    })
}

/// Whether `row`, where the terminal's cursor is, is one a shell left it on:
/// a prompt, which starts in the first column, or an empty row. Claude Code
/// indents its status row by two blanks in the Windows recordings.
fn shell_row(grid: &Grid, row: u16) -> bool {
    grid.row_extent(row) == 0
        || (0..2).any(|col| grid.cell(row, col).is_some_and(|cell| !cell.blank()))
}

/// Where Claude Code paints a cursor of its own in the box, from `prompt_row`
/// to the rule at `close`, while it hides the terminal's: 2.1.353 did so in
/// each settled state recorded in a Windows pane (PRD #2828). It is one blank
/// cell in inverse video. `None` for anything else: the terminal's cursor is
/// shown, another cell in the box is inverse too, or the one that is holds a
/// character. No Claude Code recording made on a Unix PTY holds an inverse
/// cell.
///
/// `None` too when a shell has written under the box, which a killed Claude
/// Code leaves on the screen with its cursor still hidden (PR #2945). Claude
/// Code parks the terminal's cursor nowhere: it stays where the last draw
/// ended, in the recordings in the status row, often halfway along it, at the
/// right edge of a row, or in the header. A status line of the user's own
/// moves the status row further down, so below the first row under the box
/// what stands on the cursor's row decides ([`shell_row`]). A prompt with no
/// line break before it, or written above the box, is not told from Claude
/// Code's own drawing here; such a frame is typed into only where a shell
/// that reads single keys outlives Claude Code in the pane
/// (`docs/develop/doorbell-admission.md`).
fn claude_painted_cursor(grid: &Grid, prompt_row: u16, close: u16) -> Option<(u16, u16)> {
    let (row, col) = grid.cursor;
    let shells = row > close + 1 && col + 1 < grid.cols && shell_row(grid, row);
    if !grid.cursor_hidden || shells {
        return None;
    }
    let mut inverse = (prompt_row..close).flat_map(|r| {
        let cells = grid.cells.get(r as usize).into_iter().flatten();
        (0u16..)
            .zip(cells)
            .filter(|(_, cell)| cell.inverse)
            .map(move |(c, cell)| (r, c, cell.text.trim().is_empty()))
    });
    match (inverse.next(), inverse.next()) {
        (Some((row, col, true)), None) => Some((row, col)),
        _ => None,
    }
}

/// Whether `cells`, the composer's visible text, are drawn in one colour that
/// is not the terminal's default, with nothing else set: no background, bold,
/// dim or inverse. Unlike dim, this style alone is not read as the
/// placeholder: [`claude_composer`] also asks for the placeholder's words
/// and the cursor at their start, where Claude Code keeps it while the box is
/// empty. So a tinted text with the cursor after it reads as typed.
///
/// Its real assumption is the colour itself: Claude Code draws what the user
/// types in the default colour (2.1.353's three light palettes, measured
/// 2026-12-21). Text the user typed in the placeholder's shape, `Try "…"`,
/// with the cursor moved back to its start, differs from the placeholder in
/// nothing else, so a release that drew typed text in a colour would read as
/// the empty box. `doorbell_036_claude_353_light_typed_text_keeps_the_default_colour`
/// pins that on the committed captures.
fn claude_tinted(cells: &[&GridCell]) -> bool {
    let Some(first) = cells.first() else {
        return false;
    };
    first.fg != vt100::Color::Default
        && cells.iter().all(|c| {
            c.fg == first.fg && c.bg == vt100::Color::Default && !c.bold && !c.dim && !c.inverse
        })
}

/// What Claude Code draws in the status row under the composer after a first
/// Ctrl+C or Ctrl+D, in place of the mode line: the first as 2.1.310 and
/// 2.1.312 draw it after a Ctrl+C (measured 2026-10-31,
/// `claude-*-menus-50x200`), the others as 2.1.353 draws them for about three
/// seconds, in full screen and in its classic renderer (measured 2026-12-20).
const CLAUDE_EXIT_WARNINGS: [&str; 3] = [
    "Press Ctrl-C again to exit",
    "ctrl+c again to exit",
    "ctrl+d again to exit",
];

/// The columns Claude Code 2.1.310 and 2.1.312 leave blank right of a notice
/// it aligns right on the row above the composer's upper rule: its last
/// character sits two cells short of the right edge in every menu capture
/// (80, 120 and 200 columns, measured 2026-10-31, `claude-*-menus-*`).
/// Mid-resize frames have drawn it one or two cells further right, and only
/// a notice starting in the right half is accepted there.
const CLAUDE_NOTICE_RIGHT_INSET: u16 = 2;

/// The furthest column right a suggestion list starts an entry at: `❯ ` at
/// column 2 on the selected slash command, `/name` or `+ path` at column 4 on
/// the others (measured 2026-10-31, `claude-*-menus-*`). A notice that starts
/// left of the midpoint must start right of it.
const CLAUDE_LIST_INDENT: usize = 4;

/// Whether `row`, right above the composer's upper rule, holds nothing a
/// suggestion list could have drawn (measured 2026-10-31 at 24×80, 40×120
/// and 50×200 in eight palettes, `claude-*-menus-*`). A list starts its
/// entries by [`CLAUDE_LIST_INDENT`], with a gap between a slash command's
/// name and its description and its other rows above; the main composer has
/// nothing there, or one notice aligned right (the effort level, a paste
/// hint, a quota warning). So the row is clear when it is blank, or when it
/// is one run of text, with no gap of two or more blank cells, drawn in one
/// style (one foreground, no background, no change of bold, dim or inverse
/// part-way) and either:
/// - starts in the right half, as the effort level and paste hint do at every
///   measured width and through the recorded resizes, and isn't the rest of
///   a list entry's description: at 80 and 81 columns the last row of the
///   slash list of 2.1.353 is such a piece, right under its entry
///   ([`claude_list_entry`], recorded 2026-12-20), or
/// - has the measured shape of a notice long enough to start left of the
///   midpoint (the quota warning at 80 and 120 columns): it ends exactly
///   [`CLAUDE_NOTICE_RIGHT_INSET`] cells short of the right edge, starts right
///   of [`CLAUDE_LIST_INDENT`], and has no list above it: the row above it is
///   blank, or its text starts at column 0, as the transcript's last line
///   does once the conversation fills the screen (`✻ Worked for 3s · done …`,
///   recorded on 2.1.353). A list's last row has the rest of the list above
///   it, whose rows start further right in every recording, or
/// - starts at column 0 and stands alone, the row above it blank: the notice
///   Claude Code 2.1.339 draws there after Esc interrupts a turn (`∷
///   Interrupted · What should Claude do instead?`, measured 2026-12-08 at
///   50×180 in truecolor dark, issue #2385). No row a suggestion list drew
///   in the recorded menus has that shape: accepting it changes no decision
///   in the recorded corpus's ledger (`inbox/doorbell/036`).
///
/// One more shape is clear though its colour changes: a notice naming a
/// command, which Claude Code 2.1.353 draws in colours of its own
/// ([`claude_command_notice`]). It ends at the notice's column with no list
/// above it, as the long notice does, and starts in the right half, or right
/// of [`CLAUDE_LIST_INDENT`] with `· ` right before its command: the idle tip
/// at 80 columns, which starts one cell left of the midpoint. Such a notice in
/// the right half is also clear with the other start-up hint of Claude Code
/// 2.1.355 on the row above it instead of a blank row or the transcript
/// (`/snow to turn off` over `/buddy`, [`claude_hint_over_hint`]), and with a
/// row above it whose text starts at column 2, where Claude Code indents what
/// it writes under a transcript line: a hook's notice reached down to
/// `/buddy` once the conversation filled the screen (2.1.356, recorded
/// 2026-12-23, `claude-2.1.356-hint-under-hook-notice-50x200`). The one list
/// row recorded there is the selected entry, whose `❯` is refused.
///
/// Anything else there is refused. Ending at the notice's column is not
/// enough on its own: a wrapped slash-command entry does too at 80 columns.
/// And the notice's words are not read, so a transcript quoting them, or a
/// notice reworded, decides nothing.
fn claude_clear_above_frame(grid: &Grid, row: u16) -> bool {
    let cells = &grid.cells[row as usize];
    let Some(first) = cells.iter().position(|c| !c.blank()) else {
        return true;
    };
    let last = cells.iter().rposition(|c| !c.blank()).unwrap_or(first);
    let one_run = !cells[first..=last]
        .windows(2)
        .any(|pair| pair[0].blank() && pair[1].blank());
    let style = &cells[first];
    let one_weight = cells[first..=last].iter().filter(|c| !c.blank()).all(|c| {
        c.bg == vt100::Color::Default && c.bold == style.bold && c.dim == style.dim && !c.inverse
    });
    if !(one_run && one_weight) {
        return false;
    }
    let one_colour = cells[first..=last]
        .iter()
        .filter(|c| !c.blank())
        .all(|c| c.fg == style.fg);
    let right_half = first >= usize::from(grid.cols / 2);
    let above = row.checked_sub(1).map(|above| &grid.cells[above as usize]);
    if one_colour && right_half {
        return !above.is_some_and(|above| claude_list_entry(above));
    }
    let inset = usize::from(grid.cols) == last + 1 + usize::from(CLAUDE_NOTICE_RIGHT_INSET);
    let indented_above = above.is_some_and(|above| {
        above.iter().position(|c| !c.blank()) == Some(usize::from(CLAUDE_INDENT))
            && above[usize::from(CLAUDE_INDENT)].text != "❯"
    });
    // Where the text of the row above starts: `Some(None)` when it is blank.
    let above = above.map(|above| above.iter().position(|c| !c.blank()));
    let alone = above == Some(None);
    let no_list_above = alone || above == Some(Some(0));
    let right_of_list = first > CLAUDE_LIST_INDENT;
    if one_colour {
        return (inset && right_of_list && no_list_above) || (first == 0 && alone);
    }
    let notice = &cells[first..=last];
    inset
        && claude_command_notice(notice).is_some_and(|command| {
            let set_off = command >= 2 && notice[command - 2].text == "·";
            (no_list_above && (right_half || (right_of_list && set_off)))
                || (right_half && indented_above)
                || (right_half && row > 0 && claude_hint_over_hint(grid, row - 1))
        })
}

/// The shapes of the flakes Claude Code 2.1.355's snow draws, each one cell
/// wide, recorded on 2026-12-22: `*`, `✻`, `⠂` and `⠈` on the row above its
/// start-up hints in the full 80-column captures, and `⠐` and `⠁` elsewhere on
/// the screen in the committed start-hints fixtures (at 80, 100 and 120
/// columns). Another shape there, the rest of the braille block included,
/// leaves that screen unread until it moves on.
const CLAUDE_SNOWFLAKES: [&str; 6] = ["*", "✻", "⠂", "⠈", "⠐", "⠁"];

/// Whether `row`, right above a notice naming a command in the right half,
/// is the other start-up hint Claude Code 2.1.355 draws there (`/snow to turn
/// off` over `/buddy`, recorded 2026-12-22 at 80, 100 and 120 columns): one
/// run of text in one colour and one style, starting in the right half with a
/// command (`/` and a letter), and ending at the notice's column, with
/// nothing above it but blank cells or the falling snow's flakes
/// ([`CLAUDE_SNOWFLAKES`]).
///
/// The slash list's last row at 80 columns is in one colour in the right
/// half and ends at that column too, but it is the rest of a description,
/// which doesn't start with a command in any recording, and the row above it
/// holds the entry's name; a row at the list's indent doesn't start in the
/// right half. Each of those is refused, and so is a row above with anything
/// but a flake in it: a list's rows hold letters.
fn claude_hint_over_hint(grid: &Grid, row: u16) -> bool {
    let cells = &grid.cells[row as usize];
    let Some(first) = cells.iter().position(|c| !c.blank()) else {
        return false;
    };
    let last = cells.iter().rposition(|c| !c.blank()).unwrap_or(first);
    let text = &cells[first..=last];
    let style = &cells[first];
    let one_style = !text
        .windows(2)
        .any(|pair| pair[0].blank() && pair[1].blank())
        && text.iter().filter(|c| !c.blank()).all(|c| {
            c.fg == style.fg
                && c.bg == vt100::Color::Default
                && c.bold == style.bold
                && c.dim == style.dim
                && !c.inverse
        });
    let command = style.text == "/"
        && text
            .get(1)
            .is_some_and(|c| c.text.starts_with(|ch: char| ch.is_ascii_alphabetic()));
    let at_notice = usize::from(grid.cols) == last + 1 + usize::from(CLAUDE_NOTICE_RIGHT_INSET);
    let snow_above = row.checked_sub(1).is_none_or(|above| {
        grid.cells[above as usize]
            .iter()
            .all(|c| c.blank() || CLAUDE_SNOWFLAKES.contains(&c.text.as_str()))
    });
    one_style && command && at_notice && first >= usize::from(grid.cols / 2) && snow_above
}

/// Whether `cells`, a row of the screen, starts where and as an entry of
/// Claude Code's suggestion lists does: `/name` or `+ path` at
/// [`CLAUDE_LIST_INDENT`], or the selected entry's `❯` two columns before it.
fn claude_list_entry(cells: &[GridCell]) -> bool {
    let Some(first) = cells.iter().position(|c| !c.blank()) else {
        return false;
    };
    match cells[first].text.as_str() {
        "/" | "+" => first == CLAUDE_LIST_INDENT,
        "❯" => first + 2 == CLAUDE_LIST_INDENT,
        _ => false,
    }
}

/// Where the command begins in `notice`, one run of text in more than one
/// colour, when its colour changes only as a notice naming a command does
/// (recorded on Claude Code 2.1.353 from 80 to 145 columns, 2026-12-19 and
/// 2026-12-20): where a word starting with `/` begins (the idle tip, its
/// words grey and the command after them lavender), or at every letter when
/// such a word is the whole notice (the start-up `/buddy`, a colour for each
/// letter; two letters next to each other in one colour are refused, except
/// one pair in a colour of the terminal's own sixteen: the `dark-ansi` theme
/// has fewer colours, and 2.1.357 draws `/` and `b` in the same bright red
/// there, recorded 2026-12-24). `None`
/// for a change at any other place, the one back after the command's words
/// included: none was recorded.
///
/// Only [`claude_clear_above_frame`] asks this, which judges where the
/// notice stands.
fn claude_command_notice(notice: &[GridCell]) -> Option<usize> {
    let command_at = |i: usize| {
        (i == 0 || notice[i - 1].blank())
            && notice[i].text == "/"
            && notice
                .get(i + 1)
                .is_some_and(|c| c.text.starts_with(|ch: char| ch.is_ascii_alphabetic()))
    };
    if command_at(0) && notice.iter().all(|c| !c.blank()) {
        let ansi = |c: &GridCell| matches!(c.fg, vt100::Color::Idx(0..=15));
        let same: Vec<_> = notice.windows(2).filter(|p| p[0].fg == p[1].fg).collect();
        let every_letter = same.is_empty() || (same.len() == 1 && ansi(&same[0][0]));
        return every_letter.then_some(0);
    }
    let mut colour = notice[0].fg;
    let mut command = None;
    for (i, c) in notice.iter().enumerate() {
        if c.blank() || c.fg == colour {
            continue;
        }
        if !command_at(i) {
            return None;
        }
        colour = c.fg;
        command = command.or(Some(i));
    }
    command
}

/// The ready screen: the composer framed by two full-width rules with a
/// status row under the lower one, and none of the other surfaces Claude
/// Code 2.1.310 and 2.1.312 draw around that same frame (measured
/// 2026-10-31, `claude-*-menus-*`: 24×80, 40×120 and 50×200 in the indexed
/// dark theme, 50×200 in indexed light, truecolor dark and light, dark-ansi,
/// light-ansi and dark-daltonized). Each is told by where and how it draws,
/// not by any phrase elsewhere on the screen, so a transcript quoting them
/// doesn't count:
/// - the background-session overview: its upper rule in the terminal's
///   default colour and its `❯` coloured, where the main composer's rule is
///   coloured and its `❯` is in the default colour. The relationship is what
///   holds across the measured palettes, not any one colour: in the ANSI
///   themes the main composer's rule and the overview's `❯` are both basic
///   colour 7;
/// - a slash-command or file suggestion list on the row right above the
///   upper rule, where the main composer has nothing or a notice
///   ([`claude_clear_above_frame`]);
/// - an exit warning, one of [`CLAUDE_EXIT_WARNINGS`] in the status row.
fn claude_ready(grid: &Grid) -> bool {
    let Some(composer) = claude_composer(grid) else {
        return false;
    };
    let Some(close) = (composer.last_row + 1..grid.rows).find(|&r| claude_rule(grid, r)) else {
        return false;
    };
    if !(close + 1..grid.rows).any(|r| grid.row_extent(r) > 0) {
        return false;
    }
    let upper = composer.prompt_row - 1;
    let overview = grid.cells[upper as usize]
        .iter()
        .all(|c| c.fg == vt100::Color::Default)
        && grid
            .cell(composer.prompt_row, 0)
            .is_some_and(|c| c.fg != vt100::Color::Default);
    let suggestions = upper
        .checked_sub(1)
        .is_some_and(|row| !claude_clear_above_frame(grid, row));
    let status = grid.text_from(close + 1, 0);
    let exit_warning = CLAUDE_EXIT_WARNINGS
        .iter()
        .any(|warning| status.trim_start().starts_with(warning));
    !overview && !suggestions && !exit_warning
}

/// Whether `text`, a row above the composer, is Claude Code's spinner line:
/// one of its spinner glyphs at column 0, what it is doing with `…` after it,
/// then nothing or a parenthesis (`✢ Moonwalking… (1s · ↓ 64 tokens ·
/// thinking)`, 2.1.358). The line a turn leaves when it ends has no `…`
/// (`✻ Crunched for 3s · done 12:07 AM`).
fn claude_spinner(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('·' | '✢' | '✳' | '✶' | '✻' | '✽' | '*'))
        && chars.next() == Some(' ')
        && chars
            .as_str()
            .trim_end()
            .split_once('…')
            .is_some_and(|(doing, rest)| {
                !doing.is_empty() && (rest.is_empty() || rest.starts_with(" ("))
            })
}

/// Whether the rows under `composer`'s closing rule say `esc to interrupt`.
fn claude_footer_hint(grid: &Grid, composer: &Composer) -> bool {
    (composer.last_row + 1..grid.rows)
        .find(|&r| claude_rule(grid, r))
        .is_some_and(|close| {
            (close + 1..grid.rows).any(|r| grid.row_text(r).contains("esc to interrupt"))
        })
}

/// Claude Code's composer as [`claude_stopped_box`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedBox {
    /// What the composer holds.
    pub text: String,
    /// The rows above it, which a reply being written changes.
    pub above: Vec<String>,
}

/// Issue #2985: Claude Code's composer on a screen that shows no turn running ([`turn_running`]) and no dialog; `None` with an empty
/// composer or its placeholder.
pub fn claude_stopped_box(grid: &Grid) -> Option<StoppedBox> {
    let composer = claude_composer(grid)?;
    (!composer.dim
        && !composer.text.is_empty()
        && claude_dialog(grid).is_none()
        && !turn_running(&CLAUDE_PROFILE, grid))
    .then(|| StoppedBox {
        above: (0..composer.prompt_row).map(|r| grid.row_text(r)).collect(),
        text: composer.text,
    })
}

/// Claude Code's dialogs show their choices as `❯ 1. …`; none was seen after
/// readiness in M1's launches, so any such screen is unrecognised.
fn claude_dialog(grid: &Grid) -> Option<Dialog> {
    (0..grid.rows)
        .any(|r| {
            let text = grid.text_from(r, 0);
            let text = text.trim_start();
            text.strip_prefix('❯').is_some_and(|rest| {
                let rest = rest.trim_start_matches([' ', '\u{a0}']);
                let digits = rest.chars().take_while(char::is_ascii_digit).count();
                digits > 0 && rest[digits..].starts_with('.')
            })
        })
        .then_some(Dialog::Unrecognised)
}

/// The backgrounds Claude Code paints a transcript user row with: colour 237,
/// or under `COLORTERM=truecolor` its RGB value (55, 55, 55), measured on
/// 2.1.310 and 2.1.312; colour 236 on 2.1.356 (recorded 2026-12-23,
/// `claude-2.1.356-long-path-24x80`), whose truecolor value is not measured.
const CLAUDE_USER_BG: [vt100::Color; 3] = [
    vt100::Color::Idx(237),
    vt100::Color::Rgb(55, 55, 55),
    vt100::Color::Idx(236),
];

/// A user message in Claude Code's transcript: `❯` at column 0 on a row
/// painted a [`CLAUDE_USER_BG`] background, its text from column 2 with
/// continuation rows on the same background, each joined with a space: the
/// transcript wraps at spaces, not after a `/` as the composer does (2.1.356,
/// `claude-2.1.356-long-path-24x80`).
fn claude_transcript_user_line(grid: &Grid, line: &str) -> bool {
    (0..grid.rows).any(|r| {
        let Some(user_bg) = grid
            .cell(r, 0)
            .filter(|c| c.text == "❯" && CLAUDE_USER_BG.contains(&c.bg))
            .map(|c| c.bg)
        else {
            return false;
        };
        let mut text = grid.text_from(r, CLAUDE_INDENT);
        let mut row = r + 1;
        while row < grid.rows && grid.cell(row, 0).is_some_and(|c| c.bg == user_bg) {
            let next = grid.text_from(row, 0);
            if next.trim().is_empty() {
                break;
            }
            text.push(' ');
            text.push_str(next.trim());
            row += 1;
        }
        text == line
    })
}

/// A full-width rule tied to the width the agent drew at: every cell `─`, the
/// row neither running on to the next one nor the run-on of the row above,
/// and the cursor moved off it ([`row_ended`]). A rule drawn for a wider
/// terminal runs past this edge once its next cell arrives, which the parser
/// (always wrapping at the edge) marks; one drawn for a narrower terminal
/// stops short of it. Like Codex's rows, this holds for a rule drawn in one
/// run, as every measured redraw drew it ([`padded_edge_row`] says what a
/// rule drawn in two pieces does).
fn claude_width_witness(screen: &vt100::Screen, _seen: &WidthsSeen) -> bool {
    let (rows, _) = crate::vt_grid::size(screen);
    (0..rows).any(|r| ended_rule_row(screen, r)) || claude_conpty_box(screen)
}

/// Whether row `r` is a rule drawn for this width: `─` from edge to edge
/// ([`claude_rule_row`]), not running on to the next row, and ended there
/// ([`row_ended`]). A rule drawn for a narrower terminal stops short of the
/// edge, and one drawn for a wider terminal runs on.
fn ended_rule_row(screen: &vt100::Screen, r: u16) -> bool {
    claude_rule_row(screen, r) && !screen.row_wrapped(r) && row_ended(screen, r)
}

/// Whether row `r` is `─` from edge to edge and not the run-on of the row
/// above.
fn claude_rule_row(screen: &vt100::Screen, r: u16) -> bool {
    let (_, cols) = crate::vt_grid::size(screen);
    (0..cols).all(|c| screen.cell(r, c).is_some_and(|cell| cell.contents() == "─"))
        && (r == 0 || !screen.row_wrapped(r - 1))
}

/// The input box as ConPTY draws it (PRD #2828): after a row that fills the
/// pane it writes the next one with no line break, so both rules read as
/// running on. Where the run of `─` ended then shows in the next row: a rule
/// drawn for a wider terminal spills at least one `─` into that row's first
/// cell. So both rules count together, each followed by the row that belongs
/// there: the upper one by the box's `❯`, the lower one by a drawn cell that
/// is not `─`. Asking for both matters: an update of the box's own row can
/// cover what the upper rule spilled, and the lower rule's spill still shows.
fn claude_conpty_box(screen: &vt100::Screen) -> bool {
    let (rows, _) = crate::vt_grid::size(screen);
    let first = |r: u16| screen.cell(r, 0);
    let Some(prompt) = (1..rows).rev().find(|&r| {
        first(r).is_some_and(|c| c.contents() == "❯" && c.bgcolor() == vt100::Color::Default)
            && claude_rule_row(screen, r - 1)
    }) else {
        return false;
    };
    let Some(close) = (prompt + 1..rows).find(|&r| claude_rule_row(screen, r)) else {
        return false;
    };
    screen.row_wrapped(prompt - 1)
        && screen.row_wrapped(close)
        && first(close + 1).is_some_and(|c| c.has_contents() && c.contents() != "─")
}

/// The suggestion Claude Code shows in an empty composer: `Try "…"`, with a
/// different suggestion on each launch, drawn dim, or in colour 240 in
/// 2.1.353's light theme ([`claude_composer`]).
fn claude_placeholder(text: &str) -> bool {
    text.starts_with("Try \"") && text.ends_with('"')
}

/// What Claude Code's classic renderer writes first when it redraws a
/// terminal `rows` high after a resize (issue #2916, measured on 2.1.353): the
/// cursor home, each row erased with a step down after it, and home again. It
/// draws no `ESC[2J ESC[H`, the marker of its full-screen renderer.
fn claude_classic_redraw_marker(rows: u16) -> Vec<u8> {
    let mut marker = b"\x1b[H".to_vec();
    for _ in 0..rows {
        marker.extend_from_slice(b"\x1b[2K\x1b[1B");
    }
    marker.extend_from_slice(b"\x1b[H");
    marker
}

/// The other form of [`claude_classic_redraw_marker`], which the same release
/// wrote on 2026-12-22 for a terminal `rows` high that its transcript fills:
/// from the last row up to the first, each row erased with a step down
/// between them, and up to the first row again. Text can come before it (the
/// line breaks it writes when the terminal grows), so it marks the redraw
/// wherever it begins, and only for the terminal's own row count.
fn claude_classic_tall_redraw_marker(rows: u16) -> Vec<u8> {
    let up = format!("\r\x1b[{}A", rows.saturating_sub(1)).into_bytes();
    let mut marker = up.clone();
    for row in 0..rows {
        if row > 0 {
            marker.extend_from_slice(b"\x1b[1B");
        }
        marker.extend_from_slice(b"\x1b[2K");
    }
    marker.extend_from_slice(&up);
    marker
}

/// Claude Code 2.1.310: alternate screen, a full redraw (`ESC[2J ESC[H`)
/// within 9 ms of each of the 10 resizes and 10 nudges measured.
/// Its classic renderer, which it also falls back to by itself, uses no
/// alternate screen and redraws behind [`claude_classic_redraw_marker`], or
/// [`claude_classic_tall_redraw_marker`] when its transcript fills the terminal.
pub static CLAUDE_PROFILE: ScreenProfile = ScreenProfile {
    id: "claude-code-2026-10",
    composer: claude_composer,
    ready: claude_ready,
    starting: |_| false,
    placeholder: claude_placeholder,
    dialog: claude_dialog,
    transcript_user_line: claude_transcript_user_line,
    redraw_marker: b"\x1b[2J\x1b[H",
    rows_redraw_markers: &[
        claude_classic_redraw_marker,
        claude_classic_tall_redraw_marker,
    ],
    width_witness: claude_width_witness,
    conpty: ConptyRedraw::Marker,
    pair_witness: no_pair_witness,
    agreement: false,
    min_cols: 80,
    cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd::Counted,
    // A full redraw within 9 ms of each of the 10 resizes and 10 nudges
    // measured, rounded up; it emits no CPR and waits on no query.
    redraw: crate::composer_probe::query_wait::RedrawTiming {
        per_size_change: std::time::Duration::from_millis(50),
        margin: std::time::Duration::ZERO,
        cap: std::time::Duration::from_secs(5),
        waits_on: &[],
    },
};

// ---------------------------------------------------------------------------
// Antigravity CLI (`agy` 1.5.9, measured 2026-11-16, PRD #211)
// ---------------------------------------------------------------------------

/// Antigravity's composer indent: text starts two cells in, after `> `, and
/// a wrapped line's later rows start there too.
const ANTIGRAVITY_INDENT: u16 = 2;

/// The hints Antigravity draws in an empty composer, one per agent mode that
/// has one (the default mode's is empty). Measured on 1.5.9 in the 256-colour
/// `terminal` scheme, where it draws them in bright black; its colour schemes
/// change that colour, so the hint is read by its text.
const ANTIGRAVITY_PLACEHOLDERS: [&str; 3] = [
    "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)",
    "Plan mode: research & plan only",
    "Accept-edits mode: file edits auto-approved",
];

fn antigravity_placeholder(text: &str) -> bool {
    ANTIGRAVITY_PLACEHOLDERS.contains(&text)
}

/// The composer: `>` at column 0, then a blank, on the row below a
/// full-width rule ([`claude_rule`]), its text from column 2 and the rows
/// below it up to the next full-width rule. Measured on 1.5.9 at 80, 120 and
/// 175 columns: a line too long for the row wraps at a blank, and its next
/// row starts two cells in, so rows are joined with one space; a later row
/// that does not start at that indent, or a blank row among them, is content
/// the text does not show ([`Composer::hidden`]). The hint is reported as
/// `dim`, the placeholder style the profile reads ([`antigravity_placeholder`]).
///
/// #2629, measured on 1.5.21 at 40 and 80 columns: a row holds at most
/// `cols - 3` characters from the indent ([`antigravity_full_row`]), and a
/// row broken at a blank holds fewer, since the blank needs a cell. A word
/// too long for the row is broken at that last cell with nothing between
/// the parts (`…/bin/dot` then `-agent-deck`), and a word that ends there
/// carries its following blank to the start of the next row (`   next`). So
/// a full row joins the next with nothing between, keeping any blank that
/// row starts with. The deck's own line meets this when its path crosses
/// the last cell, as a restored pane's 80 columns can make it.
///
/// The cursor sits right after the text, or at column 2 of an empty
/// composer, in every measured frame.
fn antigravity_composer(grid: &Grid) -> Option<Composer> {
    let prompt_row = (1..grid.rows).rev().find(|&r| {
        grid.cell(r, 0).is_some_and(|c| c.text == ">")
            && grid.cell(r, 1).is_none_or(|c| c.text.trim().is_empty())
            && claude_rule(grid, r - 1)
    })?;
    let close = (prompt_row + 1..grid.rows).find(|&r| claude_rule(grid, r))?;
    let mut text = grid.text_from(prompt_row, ANTIGRAVITY_INDENT);
    let mut last_row = prompt_row;
    let mut hidden = false;
    let mut full = antigravity_full_row(grid, prompt_row);
    for row in prompt_row + 1..close {
        let next = grid.text_from(row, 0);
        let indented = next
            .strip_prefix("  ")
            .filter(|rest| !rest.is_empty() && (full || !rest.starts_with(' ')));
        match indented {
            Some(rest) if !hidden && !text.is_empty() => {
                if !full {
                    text.push(' ');
                }
                text.push_str(rest);
                last_row = row;
                full = antigravity_full_row(grid, row);
            }
            _ => hidden = true,
        }
    }
    let placeholder = antigravity_placeholder(&text);
    let end_col = if last_row == prompt_row {
        ANTIGRAVITY_INDENT
            + grid
                .text_from(prompt_row, ANTIGRAVITY_INDENT)
                .chars()
                .count() as u16
    } else {
        grid.text_from(last_row, 0).chars().count() as u16
    };
    let cursor_at_end = if text.is_empty() || placeholder {
        grid.cursor == (prompt_row, ANTIGRAVITY_INDENT)
    } else {
        grid.cursor == (last_row, end_col)
    };
    Some(Composer {
        prompt_row,
        last_row,
        text,
        dim: placeholder,
        cursor_at_end,
        hidden,
    })
}

/// Whether composer row `row` is full: `cols - 3` characters from
/// [`ANTIGRAVITY_INDENT`], where `agy` 1.5.21 breaks a word too long for the
/// row (#2629).
fn antigravity_full_row(grid: &Grid, row: u16) -> bool {
    grid.text_from(row, ANTIGRAVITY_INDENT).chars().count()
        == usize::from(grid.cols.saturating_sub(ANTIGRAVITY_INDENT + 1))
}

/// The ready screen: the composer framed by two full-width rules, and
/// `? for shortcuts` at the start of the row under the lower one, which
/// Antigravity hides while its composer holds text (measured on 1.5.9).
fn antigravity_ready(grid: &Grid) -> bool {
    let Some(composer) = antigravity_composer(grid) else {
        return false;
    };
    let Some(close) = (composer.last_row + 1..grid.rows).find(|&r| claude_rule(grid, r)) else {
        return false;
    };
    grid.text_from(close + 1, 0).starts_with("? for shortcuts")
}

/// The rows `agy` 1.5.9 draws around its permission menus' choices: the
/// command menu's and the file-creation menu's two frame rows (measured
/// 2026-11-16 and 2026-11-17).
const ANTIGRAVITY_MENU_FRAME_ROWS: [&str; 4] = [
    "Requesting permission for:",
    "Run this command?",
    "Create file",
    "Allow creation of this file?",
];

/// The hint `agy` 1.5.9 draws on the row under a menu's last choice, in
/// both measured menus (`↑/↓ Navigate · …`).
const ANTIGRAVITY_MENU_HINT: &str = "\u{2191}/\u{2193} Navigate";

/// One choice row of an Antigravity menu: `> N. …` for the highlighted one,
/// `  N. …` for the others. Whether it is highlighted, and its number.
fn antigravity_choice(text: &str) -> Option<(bool, u32)> {
    let trimmed = text.trim_start();
    let (cursor, rest) = match trimmed.strip_prefix("> ") {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || !rest[digits..].starts_with(". ") {
        return None;
    }
    rest[..digits].parse().ok().map(|n| (cursor, n))
}

/// Antigravity's dialogs. Its start-up dialogs (colour scheme, terms, folder
/// trust, sign-in) are drawn on the alternate screen, where the main screen
/// never is (measured on 1.5.9), and every such screen is unrecognised. Its
/// permission menus are drawn inline, where a digit acts at once, and are
/// read by their structure, outside the composer's box (whose text a person
/// may begin with `1. …`): a row of either measured menu's frame, or a run of
/// choice rows numbered 1, 2, … on consecutive rows, exactly one of them
/// highlighted with `> `, framed as both measured menus are, by a question
/// ending in `?` on the row above or the `↑/↓ Navigate` hint on the row
/// below. None was seen after the ready composer, so every such screen is
/// unrecognised, and the doorbell types into none of them.
fn antigravity_dialog(grid: &Grid) -> Option<Dialog> {
    if grid.alternate_screen {
        return Some(Dialog::Unrecognised);
    }
    let composer = antigravity_composer(grid).map(|c| {
        let close = (c.prompt_row + 1..grid.rows)
            .find(|&r| claude_rule(grid, r))
            .unwrap_or(c.last_row + 1);
        c.prompt_row..close
    });
    let outside = |r: u16| composer.as_ref().is_none_or(|rows| !rows.contains(&r));
    let rows: Vec<Option<String>> = (0..grid.rows)
        .map(|r| outside(r).then(|| grid.text_from(r, 0)))
        .collect();
    let row = |r: usize| rows.get(r).and_then(|t| t.as_deref());
    if rows
        .iter()
        .flatten()
        .any(|text| ANTIGRAVITY_MENU_FRAME_ROWS.contains(&text.trim()))
    {
        return Some(Dialog::Unrecognised);
    }
    let mut r = 0;
    while r < rows.len() {
        if row(r).and_then(antigravity_choice).map(|(_, n)| n) != Some(1) {
            r += 1;
            continue;
        }
        let first = r;
        let mut cursors = 0;
        let mut next = 1;
        while let Some((cursor, n)) = row(r).and_then(antigravity_choice) {
            if n != next {
                break;
            }
            cursors += usize::from(cursor);
            next += 1;
            r += 1;
        }
        let choices = r - first;
        let asked = first
            .checked_sub(1)
            .and_then(row)
            .is_some_and(|text| text.trim_end().ends_with('?'));
        let hinted =
            row(r).is_some_and(|text| text.trim_start().starts_with(ANTIGRAVITY_MENU_HINT));
        if choices >= 2 && cursors == 1 && (asked || hinted) {
            return Some(Dialog::Unrecognised);
        }
        r = first + 1;
    }
    None
}

/// How Antigravity shows a submitted message in its transcript was not
/// measured, so no transcript line is read as one.
fn antigravity_transcript_user_line(_grid: &Grid, _line: &str) -> bool {
    false
}

/// Antigravity 1.5.9: the main screen, drawn inline; after each of two
/// resizes, one of them a one-column nudge, it cleared the screen
/// (`ESC[2J ESC[3J ESC[H`) and redrew it whole within a second, its rules
/// across the new width. It sends no cursor position query.
pub static ANTIGRAVITY_PROFILE: ScreenProfile = ScreenProfile {
    id: "antigravity-2026-11",
    composer: antigravity_composer,
    ready: antigravity_ready,
    starting: |_| false,
    placeholder: antigravity_placeholder,
    dialog: antigravity_dialog,
    transcript_user_line: antigravity_transcript_user_line,
    redraw_marker: b"\x1b[2J",
    rows_redraw_markers: &[],
    width_witness: claude_width_witness,
    conpty: ConptyRedraw::Unmeasured,
    pair_witness: no_pair_witness,
    agreement: false,
    min_cols: 80,
    cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd::Counted,
    redraw: crate::composer_probe::query_wait::RedrawTiming {
        per_size_change: std::time::Duration::from_millis(1000),
        margin: std::time::Duration::from_millis(500),
        cap: std::time::Duration::from_secs(10),
        waits_on: &[],
    },
};

// ---------------------------------------------------------------------------
// The e2e build's stand-in (`tests/support/empty_composer.py`)
// ---------------------------------------------------------------------------

/// The variable that selects the stand-in profile for a pane, set in the
/// pane's own environment: `standin`.
#[cfg(feature = "e2e")]
pub const STANDIN_SELECTOR_ENV: &str = "DOT_AGENT_DECK_TEST_COMPOSER_PROFILE";

/// The variable naming the stand-in's executable, by absolute path: the
/// profile applies only to a pane that runs that file.
#[cfg(feature = "e2e")]
pub const STANDIN_BINARY_ENV: &str = "DOT_AGENT_DECK_TEST_COMPOSER_BINARY";

/// The selector's value that picks [`STANDIN_CPR_PROFILE`] instead
/// (`inbox/probe/055`).
#[cfg(feature = "e2e")]
pub const STANDIN_CPR_SELECTOR: &str = "standin-cpr";

#[cfg(feature = "e2e")]
const STANDIN_READY: &str = "DOORBELL-STANDIN-READY";
#[cfg(feature = "e2e")]
const STANDIN_COMPOSER: &str = "COMPOSER: ";
#[cfg(feature = "e2e")]
const STANDIN_SUBMITTED: &str = "SUBMITTED:";

/// The stand-in's composer: the row that starts `COMPOSER: `, and the rows
/// it wraps onto when the line is wider than the terminal.
#[cfg(feature = "e2e")]
fn standin_composer(grid: &Grid) -> Option<Composer> {
    let indent = STANDIN_COMPOSER.chars().count() as u16;
    let row = (0..grid.rows).find(|&r| {
        grid.text_from(r, 0)
            .starts_with(STANDIN_COMPOSER.trim_end())
    })?;
    let mut last_row = row;
    while grid
        .wrapped
        .get(last_row as usize)
        .copied()
        .unwrap_or(false)
        && last_row + 1 < grid.rows
    {
        last_row += 1;
    }
    let mut text = String::new();
    let mut shown: Vec<&GridCell> = Vec::new();
    for r in row..=last_row {
        let from = if r == row { indent } else { 0 };
        let cells = &grid.cells[r as usize][from as usize..];
        // A wrapped row is drawn to the edge; only the last may end early.
        let piece = if r < last_row {
            cells.iter().map(GridCell::shown).collect::<String>()
        } else {
            grid.text_from(r, from)
        };
        text.push_str(&piece);
        shown.extend(cells.iter().filter(|c| !c.text.trim().is_empty()));
    }
    let dim = !shown.is_empty() && shown.iter().all(|c| c.dim);
    let end_col = if last_row == row {
        indent + text.chars().count() as u16
    } else {
        grid.text_from(last_row, 0).chars().count() as u16
    };
    Some(Composer {
        prompt_row: row,
        last_row,
        cursor_at_end: grid.cursor == (last_row, end_col),
        text,
        dim,
        hidden: false,
    })
}

#[cfg(feature = "e2e")]
fn standin_ready(grid: &Grid) -> bool {
    grid.text_from(0, 0) == STANDIN_READY && standin_composer(grid).is_some()
}

#[cfg(feature = "e2e")]
fn standin_placeholder(text: &str) -> bool {
    text == "<empty>"
}

#[cfg(feature = "e2e")]
fn standin_dialog(_grid: &Grid) -> Option<Dialog> {
    None
}

/// A `SUBMITTED:` row holding `line`, with the rows it wraps onto when the
/// line is wider than the terminal.
#[cfg(feature = "e2e")]
fn standin_transcript_user_line(grid: &Grid, line: &str) -> bool {
    (0..grid.rows).any(|r| {
        if !grid.text_from(r, 0).starts_with(STANDIN_SUBMITTED) {
            return false;
        }
        let mut text = String::new();
        let mut row = r;
        while grid.wrapped.get(row as usize).copied().unwrap_or(false) && row + 1 < grid.rows {
            text.extend(grid.cells[row as usize].iter().map(GridCell::shown));
            row += 1;
        }
        text.push_str(&grid.text_from(row, 0));
        text.strip_prefix(STANDIN_SUBMITTED)
            .is_some_and(|text| text == line)
    })
}

/// The stand-in draws a row of `W` across the whole width under its ready
/// row, in one run.
#[cfg(feature = "e2e")]
fn standin_width_witness(screen: &vt100::Screen, _seen: &WidthsSeen) -> bool {
    let (rows, cols) = crate::vt_grid::size(screen);
    rows > 1
        && (0..cols).all(|c| screen.cell(1, c).is_some_and(|cell| cell.contents() == "W"))
        && !screen.row_wrapped(1)
        && !screen.row_wrapped(0)
        && row_ended(screen, 1)
}

/// The e2e build's stand-in editor (`tests/support/empty_composer.py`): its
/// fixed rows are this profile's contract, not a recogniser of any agent.
/// It redraws in full (`ESC[2J ESC[H`) on every key and every resize.
#[cfg(feature = "e2e")]
pub static STANDIN_PROFILE: ScreenProfile = ScreenProfile {
    id: "e2e-standin",
    composer: standin_composer,
    ready: standin_ready,
    starting: |_| false,
    placeholder: standin_placeholder,
    dialog: standin_dialog,
    transcript_user_line: standin_transcript_user_line,
    redraw_marker: b"\x1b[2J\x1b[H",
    rows_redraw_markers: &[],
    width_witness: standin_width_witness,
    conpty: ConptyRedraw::Unmeasured,
    pair_witness: no_pair_witness,
    agreement: false,
    min_cols: 40,
    cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd::Counted,
    // The stand-in's contract: it reads its size between 25 ms waits for
    // input, redraws on a change and asks nothing, so Claude Code's values
    // cover it.
    redraw: crate::composer_probe::query_wait::RedrawTiming {
        per_size_change: std::time::Duration::from_millis(50),
        margin: std::time::Duration::ZERO,
        cap: std::time::Duration::from_secs(5),
        waits_on: &[],
    },
};

/// The e2e build's CPR stand-in (`tests/support/cpr_composer.py`,
/// `inbox/probe/055`): the stand-in's screen, except that on a size change
/// it asks for the cursor position, as Codex's input loop does, gets no
/// answer, and redraws 2 s later at the size it has then. Its redraw timing
/// is that contract, with a margin for a loaded machine's scheduling.
#[cfg(feature = "e2e")]
pub static STANDIN_CPR_PROFILE: ScreenProfile = ScreenProfile {
    id: "e2e-standin-cpr",
    composer: standin_composer,
    ready: standin_ready,
    starting: |_| false,
    placeholder: standin_placeholder,
    dialog: standin_dialog,
    transcript_user_line: standin_transcript_user_line,
    redraw_marker: b"\x1b[2J\x1b[H",
    rows_redraw_markers: &[],
    width_witness: standin_width_witness,
    conpty: ConptyRedraw::Unmeasured,
    pair_witness: no_pair_witness,
    agreement: false,
    min_cols: 40,
    cpr_wait_end: crate::composer_probe::query_ledger::CprWaitEnd::Counted,
    redraw: crate::composer_probe::query_wait::RedrawTiming {
        per_size_change: std::time::Duration::from_millis(2000),
        margin: std::time::Duration::from_millis(1500),
        cap: std::time::Duration::from_secs(120),
        waits_on: &[crate::composer_probe::query_ledger::QueryKind::Cpr],
    },
};

/// The `editor_probe` record the e2e stand-ins follow, for each agent an
/// assumption may name: what an e2e run's assumption
/// ([`crate::doorbell_activation::assumed_editor_probes`]) gives a recorded
/// release in place of a measurement. It measures nothing: the inert
/// candidate forms are empty and P-PASTE is absent, so a stand-in is checked
/// only in the plain composer. Claude Code's stand-in has P-KB1 by
/// construction, since it reads no key bindings. Codex has none since the
/// Codex activation: every Codex generation is checked with Codex's measured
/// facts.
#[cfg(feature = "e2e")]
pub fn standin_editor_probe(
    agent: &crate::event::AgentType,
) -> Option<crate::doorbell_activation::EditorProbe<'static>> {
    use crate::doorbell_activation::{
        EditorProbe, EditorSelection, ExportShape, KeymapSource, Measurement, PasteToggles,
    };
    use crate::event::AgentType;
    const ONE_EACH: PasteToggles = PasteToggles {
        disables: 1,
        enables: 1,
    };
    match agent {
        AgentType::ClaudeCode => Some(EditorProbe {
            export: ExportShape::ClaudeTmpdir,
            selection: EditorSelection::ClaudeCode,
            paste_toggles: ONE_EACH,
            keymap_sources: &[KeymapSource::ClaudeKeybindings],
            keymap_loaded_at_start: Measurement::Verified(()),
            inert_candidates: &[],
            pasted_bel_is_text: Measurement::Absent,
        }),
        _ => None,
    }
}

/// The stand-in's executable when a pane's spawn selects the stand-in
/// profile: the selector says `standin`, the binary variable names an
/// absolute path, and the pane's command names that path. Each variable is
/// read from the pane's environment, or else from an assignment in the
/// command itself (an orchestration role's pane carries no start request's
/// environment). Anything less selects nothing.
#[cfg(feature = "e2e")]
pub fn standin_selected(
    env: &[(String, String)],
    command: Option<&str>,
) -> Option<std::path::PathBuf> {
    selected_by(env, command, "standin")
}

/// The stand-in a pane's spawn selects and the profile it selects it with:
/// [`standin_selected`] under [`STANDIN_PROFILE`], or the same rule with the
/// selector [`STANDIN_CPR_SELECTOR`] under [`STANDIN_CPR_PROFILE`].
#[cfg(feature = "e2e")]
pub fn standin_selected_profile(
    env: &[(String, String)],
    command: Option<&str>,
) -> Option<(std::path::PathBuf, &'static ScreenProfile)> {
    standin_selected(env, command)
        .map(|binary| (binary, &STANDIN_PROFILE))
        .or_else(|| {
            selected_by(env, command, STANDIN_CPR_SELECTOR)
                .map(|binary| (binary, &STANDIN_CPR_PROFILE))
        })
}

/// [`standin_selected`]'s rule for the selector value `selector`.
#[cfg(feature = "e2e")]
fn selected_by(
    env: &[(String, String)],
    command: Option<&str>,
    selector: &str,
) -> Option<std::path::PathBuf> {
    let command = command?;
    let value = |name: &str| -> Option<String> {
        if let Some((_, v)) = env.iter().rev().find(|(k, _)| k == name) {
            return Some(v.clone());
        }
        let at = command.find(&format!("{name}="))? + name.len() + 1;
        let rest = &command[at..];
        let raw = match rest.strip_prefix('\'') {
            Some(quoted) => quoted.split('\'').next()?,
            None => rest.split(|c: char| c.is_whitespace() || c == ';').next()?,
        };
        Some(raw.to_string())
    };
    if value(STANDIN_SELECTOR_ENV).as_deref() != Some(selector) {
        return None;
    }
    let binary = std::path::PathBuf::from(value(STANDIN_BINARY_ENV)?);
    if !binary.is_absolute() || !command.contains(binary.to_str()?) {
        return None;
    }
    Some(binary)
}

/// The stand-in the daemon's own environment selects, for panes a test
/// cannot give the selector to (an agent the TUI spawns from its configured
/// command): the selector says `standin` and the binary variable names an
/// absolute path. Nothing in the pane's command is checked, so a pane in such
/// a daemon types under the stand-in's profile only while its process runs
/// that path ([`standin_running`], asked at every attempt).
#[cfg(feature = "e2e")]
pub fn standin_from_daemon_env() -> Option<std::path::PathBuf> {
    standin_from(|name| std::env::var(name).ok())
}

#[cfg(feature = "e2e")]
fn standin_from(lookup: impl Fn(&str) -> Option<String>) -> Option<std::path::PathBuf> {
    if lookup(STANDIN_SELECTOR_ENV).as_deref() != Some("standin") {
        return None;
    }
    let binary = std::path::PathBuf::from(lookup(STANDIN_BINARY_ENV)?);
    binary.is_absolute().then_some(binary)
}

/// Whether process `pid` runs `binary`: one of its arguments is that path,
/// as a script's interpreter is given it. Linux reads `/proc/<pid>/cmdline`,
/// macOS `sysctl(KERN_PROCARGS2)` ([`standin_arguments`]), both without
/// starting a process, since the doorbell asks at every attempt; elsewhere
/// nothing is read, and the stand-in is not recognised.
#[cfg(feature = "e2e")]
pub fn standin_running(pid: Option<u32>, binary: &std::path::Path) -> bool {
    let Some(arguments) = pid.and_then(standin_arguments) else {
        return false;
    };
    let wanted = binary.as_os_str().as_encoded_bytes();
    arguments.iter().any(|arg| arg.as_slice() == wanted)
}

/// Process `pid`'s arguments, as raw bytes, or `None` when they cannot be
/// read ([`standin_running`]).
#[cfg(all(feature = "e2e", target_os = "linux"))]
fn standin_arguments(pid: u32) -> Option<Vec<Vec<u8>>> {
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(cmdline.split(|b| *b == 0).map(<[u8]>::to_vec).collect())
}

/// See the Linux variant. `KERN_PROCARGS2` answers the argument count, the
/// executable's path, NUL padding, then the arguments, each NUL-terminated
/// (`xnu`'s `sysctl_procargsx`); the environment that follows is not read.
/// Off Linux this was `false` until issue #2237, so no stand-in doorbell
/// test could pass on macOS.
#[cfg(all(feature = "e2e", target_os = "macos"))]
fn standin_arguments(pid: u32) -> Option<Vec<Vec<u8>>> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: a size query: no buffer, `size` receives the length needed.
    let asked = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if asked != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u8; size];
    // SAFETY: `buffer` holds `size` bytes, and the kernel writes at most that
    // many, storing how many it wrote back into `size`.
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    parse_procargs2(&buffer[..size.min(buffer.len())])
}

/// [`standin_arguments`]'s parser of a `KERN_PROCARGS2` buffer.
#[cfg(all(feature = "e2e", any(target_os = "macos", test)))]
fn parse_procargs2(buffer: &[u8]) -> Option<Vec<Vec<u8>>> {
    let count = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let count = usize::try_from(count).ok()?;
    let rest = &buffer[4..];
    // The executable's path, then the NULs that pad it.
    let path_end = rest.iter().position(|b| *b == 0)?;
    let rest = &rest[path_end..];
    let start = rest.iter().position(|b| *b != 0)?;
    // Only NUL-terminated strings count: what follows the last NUL is a
    // truncated string, not an argument.
    let mut terminated: Vec<&[u8]> = rest[start..].split(|b| *b == 0).collect();
    terminated.pop();
    let arguments: Vec<Vec<u8>> = terminated
        .into_iter()
        .take(count)
        .map(<[u8]>::to_vec)
        .collect();
    (arguments.len() == count).then_some(arguments)
}

/// See the Linux variant.
#[cfg(all(feature = "e2e", not(any(target_os = "linux", target_os = "macos"))))]
fn standin_arguments(_pid: u32) -> Option<Vec<Vec<u8>>> {
    None
}

/// The profile a record names.
pub fn profile(id: &str) -> Option<&'static ScreenProfile> {
    [&CODEX_PROFILE, &CLAUDE_PROFILE, &ANTIGRAVITY_PROFILE]
        .into_iter()
        .find(|p| p.id == id)
}

/// What the doorbell's transaction reads of one frame (PRD #1666 part 3,
/// round 5-wake, plan §1.1): `grid`, recognised by `profile`, as a
/// [`crate::doorbell_txn::Frame`]. `clean` says whether the evidence state is
/// Clean and `epoch` its layout epoch; a frame that is not Clean carries no
/// composer and no dialog, so nothing can be decided on it. `line` is the
/// attempt's `L_t`, for the transcript route. The composer is read only at a
/// width the profile's measurements cover, and an empty one only on the
/// profile's ready screen: an empty input row anywhere else is not the
/// composer the doorbell may type into. A composer holding text is read on
/// whatever screen draws it, since typing can hide what the agent draws
/// only while it waits (Codex's footer hint).
pub fn frame(
    profile: &ScreenProfile,
    grid: &Grid,
    epoch: u64,
    clean: bool,
    line: Option<&str>,
) -> crate::doorbell_txn::Frame {
    use crate::doorbell_txn::{ComposerView, Frame};
    let text = (0..grid.rows)
        .map(|r| grid.text_from(r, 0))
        .collect::<Vec<_>>()
        .join("\n");
    if !clean {
        return Frame {
            epoch,
            clean,
            text,
            ..Frame::default()
        };
    }
    let dialog = (profile.dialog)(grid).map(|dialog| match dialog {
        Dialog::Measured(name) => name,
        Dialog::Unrecognised => "unrecognised",
    });
    let composer = (grid.cols >= profile.min_cols)
        .then(|| (profile.composer)(grid))
        .flatten()
        .filter(|composer| {
            let empty =
                composer.text.is_empty() || (composer.dim && (profile.placeholder)(&composer.text));
            !empty || (profile.ready)(grid)
        })
        .map(|composer| {
            let selection = (composer.prompt_row..=composer.last_row).any(|r| {
                grid.cells[r as usize]
                    .iter()
                    .any(|c| c.inverse && !c.text.trim().is_empty())
            });
            ComposerView {
                placeholder: !composer.hidden
                    && composer.dim
                    && (profile.placeholder)(&composer.text),
                text: composer.text,
                cursor_at_end: composer.cursor_at_end,
                selection,
                hidden: composer.hidden,
            }
        });
    let user_cells = line
        .filter(|line| (profile.transcript_user_line)(grid, line))
        .map(|line| vec![line.to_string()])
        .unwrap_or_default();
    Frame {
        epoch,
        clean,
        dialog,
        composer,
        user_cells,
        text,
        touched: false,
        starting: (profile.starting)(grid),
    }
}

/// Why the strict recogniser refuses to withdraw the deck's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WithdrawalRefusal {
    /// The pane is narrower than the profile's measurements cover.
    Narrow,
    /// A dialog is on screen: deletes would go to it.
    Dialog,
    /// No composer is on screen.
    NotComposer,
    /// The owned text does not begin with a whole ring token, so the deck
    /// cannot tell its own text from anyone else's.
    NoWholeToken,
    /// The composer holds something other than exactly the owned text.
    NotOwnedText,
    /// The cursor is not right after the owned text.
    CursorElsewhere,
    /// Part of the composer is highlighted (a selection).
    Selection,
}

/// The length of a ring token's visible head, `(` + six letters + `)`.
pub const TOKEN_HEAD_CHARS: usize = 8;

/// Whether the deck may delete `owned`, the text it wrote and the agent
/// accepted (all of its line, or after a partial write exactly its accepted
/// prefix), from this frame: the composer holds exactly `owned`, starting
/// with a whole token, with the cursor right after it, nothing highlighted
/// and no dialog on screen. Returns the number of delete keys to send, one per
/// character. Called on a fresh frame immediately before the deletes; the
/// deletes still go to whatever owns the input when they arrive.
pub fn strict_withdrawal(
    profile: &ScreenProfile,
    grid: &Grid,
    owned: &str,
) -> Result<usize, WithdrawalRefusal> {
    if grid.cols < profile.min_cols {
        return Err(WithdrawalRefusal::Narrow);
    }
    if (profile.dialog)(grid).is_some() {
        return Err(WithdrawalRefusal::Dialog);
    }
    let head: Vec<char> = owned.chars().take(TOKEN_HEAD_CHARS).collect();
    let whole_token = head.len() == TOKEN_HEAD_CHARS
        && head[0] == '('
        && head[TOKEN_HEAD_CHARS - 1] == ')'
        && head[1..TOKEN_HEAD_CHARS - 1]
            .iter()
            .all(char::is_ascii_lowercase);
    if !whole_token {
        return Err(WithdrawalRefusal::NoWholeToken);
    }
    let composer = (profile.composer)(grid).ok_or(WithdrawalRefusal::NotComposer)?;
    if composer.dim || composer.text != owned {
        return Err(WithdrawalRefusal::NotOwnedText);
    }
    if !composer.cursor_at_end {
        return Err(WithdrawalRefusal::CursorElsewhere);
    }
    let highlighted = (composer.prompt_row..=composer.last_row).any(|r| {
        grid.cells[r as usize]
            .iter()
            .any(|c| c.inverse && !c.text.trim().is_empty())
    });
    if highlighted {
        return Err(WithdrawalRefusal::Selection);
    }
    Ok(owned.chars().count())
}

/// The profile measured for an agent type, if any: what a generation's
/// evidence state tracks from its spawn.
pub fn profile_for_agent(
    agent: Option<&crate::event::AgentType>,
) -> Option<&'static ScreenProfile> {
    match agent? {
        crate::event::AgentType::Codex => Some(&CODEX_PROFILE),
        crate::event::AgentType::ClaudeCode => Some(&CLAUDE_PROFILE),
        crate::event::AgentType::Antigravity => Some(&ANTIGRAVITY_PROFILE),
        _ => None,
    }
}

/// Issue #2620: what an agent's composer shows on a screen, read through the
/// profile measured for its type ([`profile_for_agent`]): its text, whether
/// all of it is drawn dim, and whether its region holds something the text
/// does not show. A composer probe's empty read is bound to the one its byte
/// was admitted on: the read proves the box empty only while the screen
/// still shows exactly that, since an agent can put text into its own box
/// (a restored draft) with no input the deck would see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerShown {
    text: String,
    dim: bool,
    hidden: bool,
}

impl ComposerShown {
    /// What `grid`'s composer shows for an agent of type `agent`; `None`
    /// with no profile for the type, or no composer on the screen.
    pub fn of(agent: Option<&crate::event::AgentType>, grid: &Grid) -> Option<Self> {
        let composer = (profile_for_agent(agent)?.composer)(grid)?;
        Some(Self {
            text: composer.text,
            dim: composer.dim,
            hidden: composer.hidden,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(text: &str, dim: bool, hidden: bool) -> Self {
        Self {
            text: text.to_string(),
            dim,
            hidden,
        }
    }
}

#[cfg(test)]
mod claude_tests {
    use super::*;

    const LINE: &str = "alpha beta";

    /// A transcript row: `marker` then `first` on background `bg`, and `rest`
    /// on the row under it on background `cont_bg`.
    fn echo(marker: &str, bg: &str, first: &str, cont_bg: &str, rest: &str) -> Grid {
        let bytes = format!(
            "\x1b[2J\x1b[3;1H\x1b[{bg}m{marker} {first}\x1b[0m\x1b[4;1H\x1b[{cont_bg}m{rest}\x1b[0m"
        );
        Grid::parse(bytes.as_bytes(), 24, 80)
    }

    const RGB: &str = "48;2;55;55;55";
    const IDX: &str = "48;5;237";
    /// What 2.1.356 paints (recorded 2026-12-23).
    const IDX_356: &str = "48;5;236";

    #[test]
    fn the_user_row_is_read_on_every_measured_background() {
        for bg in [RGB, IDX, IDX_356] {
            let grid = echo("❯", bg, "alpha", bg, "beta");
            assert!(claude_transcript_user_line(&grid, LINE), "{bg}");
        }
    }

    #[test]
    fn no_other_background_is_a_user_row() {
        for bg in [
            "48;2;55;55;56",
            "48;2;56;55;55",
            "48;2;55;56;55",
            "48;2;0;0;0",
            "48;5;235",
            "48;5;238",
            "49",
        ] {
            let grid = echo("❯", bg, "alpha", bg, "beta");
            assert!(!claude_transcript_user_line(&grid, LINE), "{bg}");
        }
    }

    #[test]
    fn the_continuation_keeps_the_user_rows_background() {
        for (bg, cont_bg) in [
            (RGB, "48;2;55;55;56"),
            (RGB, IDX),
            (IDX, RGB),
            (IDX, IDX_356),
            (RGB, "49"),
        ] {
            let grid = echo("❯", bg, "alpha", cont_bg, "beta");
            assert!(
                !claude_transcript_user_line(&grid, LINE),
                "{bg} / {cont_bg}"
            );
        }
    }

    #[test]
    fn a_quote_a_partial_line_or_a_missing_marker_is_no_user_row() {
        let quote = echo("●", "49", "alpha", "49", "beta");
        assert!(!claude_transcript_user_line(&quote, LINE));
        let partial = echo("❯", RGB, "alpha", RGB, "bet");
        assert!(!claude_transcript_user_line(&partial, LINE));
        let no_marker = echo(" ", RGB, "alpha", RGB, "beta");
        assert!(!claude_transcript_user_line(&no_marker, LINE));
    }
}

// Issue #2091: lane 1's shards select a test that exists only in the `e2e`
// build by this module's name prefix (`scripts/e2e-shard.sh`, linkage-check
// rule 19).
#[cfg(all(test, feature = "e2e"))]
mod e2e_only_standin_tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    /// The bytes `tests/support/empty_composer.py` draws for `content`
    /// (`None`: its dim placeholder) and `transcript`, at `cols`.
    fn standin_frame(cols: usize, transcript: &str, content: Option<&str>) -> Vec<u8> {
        let content = match content {
            Some(text) => text.to_string(),
            None => "\x1b[2m<empty>\x1b[22m".to_string(),
        };
        format!(
            "\x1b[2J\x1b[HDOORBELL-STANDIN-READY\r\n{}\r\n{transcript}\r\nPROCESSED:1\r\nCOMPOSER: {content}",
            "W".repeat(cols)
        )
        .into_bytes()
    }

    #[test]
    fn the_standin_needs_its_selector_and_its_own_executable_path() {
        let binary = "/home/t/doorbell-composer";
        let command = Some("export X=1; exec '/home/t/doorbell-composer' '/home/t/base'");
        let selected = env(&[
            (STANDIN_SELECTOR_ENV, "standin"),
            (STANDIN_BINARY_ENV, binary),
        ]);
        assert_eq!(
            standin_selected(&selected, command),
            Some(std::path::PathBuf::from(binary))
        );
        assert_eq!(
            standin_selected(&env(&[(STANDIN_BINARY_ENV, binary)]), command),
            None,
            "no selector"
        );
        assert_eq!(
            standin_selected(&env(&[(STANDIN_SELECTOR_ENV, "standin")]), command),
            None,
            "a missing path"
        );
        assert_eq!(
            standin_selected(
                &env(&[
                    (STANDIN_SELECTOR_ENV, "standin"),
                    (STANDIN_BINARY_ENV, "/home/t/another-editor"),
                ]),
                command
            ),
            None,
            "a path the pane does not run"
        );
        assert_eq!(
            standin_selected(
                &env(&[
                    (STANDIN_SELECTOR_ENV, "standin"),
                    (STANDIN_BINARY_ENV, "doorbell-composer"),
                ]),
                command
            ),
            None,
            "a relative path"
        );
        assert_eq!(
            standin_selected(
                &env(&[
                    (STANDIN_SELECTOR_ENV, "other"),
                    (STANDIN_BINARY_ENV, binary)
                ]),
                command
            ),
            None,
            "another selector"
        );
    }

    #[test]
    fn the_daemons_environment_selects_the_standin_with_an_absolute_path() {
        let lookup = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == name)
                    .map(|(_, v)| v.to_string())
            }
        };
        assert_eq!(
            standin_from(lookup(&[
                (STANDIN_SELECTOR_ENV, "standin"),
                (STANDIN_BINARY_ENV, "/home/t/recorder.py"),
            ])),
            Some(std::path::PathBuf::from("/home/t/recorder.py"))
        );
        assert_eq!(
            standin_from(lookup(&[(STANDIN_BINARY_ENV, "/home/t/recorder.py")])),
            None,
            "no selector"
        );
        assert_eq!(
            standin_from(lookup(&[(STANDIN_SELECTOR_ENV, "standin")])),
            None,
            "a missing path"
        );
        assert_eq!(
            standin_from(lookup(&[
                (STANDIN_SELECTOR_ENV, "standin"),
                (STANDIN_BINARY_ENV, "recorder.py"),
            ])),
            None,
            "a relative path"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_standin_is_recognised_only_in_a_process_running_its_path() {
        let own = std::env::current_exe().expect("this test's executable");
        let argv0 = std::env::args().next().expect("argv[0]");
        assert!(standin_running(
            Some(std::process::id()),
            std::path::Path::new(&argv0)
        ));
        assert!(!standin_running(
            Some(std::process::id()),
            &own.with_file_name("not-this-test")
        ));
        assert!(!standin_running(None, &own));
    }

    #[test]
    fn the_standin_profile_reads_its_fixed_rows() {
        let line = "(abcdfg) dot-agent-deck: message m-abcdefgh-0123456789abcdef waiting, run: dot-agent-deck inbox fetch";
        let p = &STANDIN_PROFILE;
        let empty = Grid::parse(&standin_frame(160, "", None), 45, 160);
        assert!(p.empty_and_ready(&empty));
        assert!(p.placeholder_empty(&empty));
        let f = frame(p, &empty, 0, true, Some(line));
        assert!(f.empty_and_ready());
        let typed = Grid::parse(&standin_frame(160, "", Some(line)), 45, 160);
        assert!(frame(p, &typed, 0, true, Some(line)).holds_exactly(line));
        let submitted = Grid::parse(
            &standin_frame(160, &format!("SUBMITTED:{line}"), None),
            45,
            160,
        );
        let f = frame(p, &submitted, 0, true, Some(line));
        assert_eq!(f.user_cells, vec![line.to_string()]);
        assert!(f.empty_and_ready());
        // At a width the submitted row wraps at, it is read through its wrap.
        let narrow = Grid::parse(
            &standin_frame(80, &format!("SUBMITTED:{line}"), None),
            45,
            80,
        );
        let f = frame(p, &narrow, 0, true, Some(line));
        assert_eq!(f.user_cells, vec![line.to_string()]);
        // Its width witness: the W row as wide as the terminal, in one run.
        let mut parser = crate::vt_grid::parser(45, 160, 0);
        parser.process(&standin_frame(160, "", None));
        assert!((p.width_witness)(parser.screen(), &WidthsSeen::of([160])));
        let mut wider = crate::vt_grid::parser(45, 160, 0);
        wider.process(&standin_frame(170, "", None));
        assert!(!(p.width_witness)(wider.screen(), &WidthsSeen::of([160])));
    }

    /// Issue #2237: the doorbell recognises the stand-in by reading the pane
    /// process's arguments, on macOS as on Linux. This test process runs its
    /// own `argv[0]` and not a path it was never given; a pid no process
    /// holds, or none, runs nothing. Off Linux and macOS the arguments are
    /// not read, so the positive case is not asserted there.
    #[test]
    fn standin_running_reads_a_live_process_arguments() {
        let me = std::process::id();
        let own = std::path::PathBuf::from(std::env::args_os().next().expect("argv[0]"));
        let elsewhere = std::path::Path::new("/nonexistent/doorbell-standin.py");
        assert!(!standin_running(Some(me), elsewhere));
        assert!(!standin_running(Some(u32::MAX >> 1), &own));
        assert!(!standin_running(None, &own));
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(standin_running(Some(me), &own), "{own:?}");
        }
    }

    /// [`parse_procargs2`] reads the argument count, skips the executable's
    /// path and its NUL padding, and stops at the count, before the
    /// environment; a buffer shorter than its count reads as nothing.
    #[test]
    fn procargs2_yields_the_arguments_and_not_the_environment() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(b"/usr/bin/python3\0\0\0\0python3\0/tmp/standin.py\0HOME=/h\0");
        assert_eq!(
            parse_procargs2(&buffer),
            Some(vec![b"python3".to_vec(), b"/tmp/standin.py".to_vec()])
        );
        let mut short = 3i32.to_ne_bytes().to_vec();
        short.extend_from_slice(b"/bin/sh\0sh\0-c\0");
        assert_eq!(parse_procargs2(&short), None);
        assert_eq!(parse_procargs2(b"\x01\0"), None);
    }
}

#[cfg(test)]
pub(crate) mod antigravity_tests {
    use super::*;

    const PLACEHOLDER: &str = "Auto mode: edits & safe commands auto-approved (shift+tab to cycle)";
    const LINE: &str = "(abcdfg) dot-agent-deck: message m-k3xzq2ab-0f3c9a71d2e4b850 waiting, run: /home/me/.local/bin/dot-agent-deck inbox fetch";

    /// A frame drawn as `agy` 1.5.9 draws its main screen (measured
    /// 2026-11-16): its header, the start-up notice, the composer between two
    /// full-width rules holding `rows` (`> ` then each wrapped row's text),
    /// a footer, and the cursor at `cursor` (1-based row and column).
    fn frame(cols: u16, rows: &[&str], footer: &str, cursor: (u16, u16)) -> Grid {
        let rule = "\u{2500}".repeat(cols as usize);
        let mut bytes = format!(
            "\x1b[2J\x1b[H\r\n      \x1b[94;1mAntigravity CLI 1.5.9\x1b[m\r\n\r\n \u{2503} Auto is now the default agent mode\r\n \u{2503} esc to dismiss\r\n\x1b[90m{rule}\x1b[m\r\n"
        );
        for row in rows {
            bytes.push_str(row);
            bytes.push_str("\r\n");
        }
        bytes.push_str(&format!("\x1b[90m{rule}\x1b[m\r\n{footer}"));
        bytes.push_str(&format!("\x1b[{};{}H", cursor.0, cursor.1));
        Grid::parse(bytes.as_bytes(), 30, cols)
    }

    /// The main screen with `rows` drawn from its top, the cursor parked
    /// under them, as `agy` 1.5.9 draws a permission menu inline.
    fn menu(rows: &[&str]) -> Grid {
        let mut bytes = String::from("\x1b[2J\x1b[H");
        for row in rows {
            bytes.push_str(row);
            bytes.push_str("\r\n");
        }
        Grid::parse(bytes.as_bytes(), 30, 120)
    }

    /// PRD #211 (PR #2370 review, Qodo 2): a composer whose text starts like a
    /// numbered choice, one row or wrapped over two, is a draft, not a
    /// dialog; so is a numbered list in the transcript above the ready
    /// composer. The measured menus are dialogs by their structure — the
    /// file-creation menu, a command menu with its frame rows scrolled away,
    /// one with the highlight moved to another choice — and so is a frame row
    /// alone.
    #[test]
    fn antigravity_menus_are_read_by_their_structure_not_a_numbered_draft() {
        let agy = &ANTIGRAVITY_PROFILE;
        let draft = frame(120, &["> 1. fix the login bug"], "", (7, 23));
        assert_eq!((agy.dialog)(&draft), None);
        assert_eq!(
            agy.holds(&draft, "1. fix the login bug"),
            Some(ComposerText::Exact)
        );
        let wrapped = frame(
            80,
            &["> 1. fix the login bug", "  2. then rerun the tests?"],
            "",
            (8, 27),
        );
        assert_eq!(
            (agy.dialog)(&wrapped),
            None,
            "a draft wrapped over two rows"
        );
        let transcript = Grid::parse(
            format!(
                "\x1b[2J\x1b[HWhich should I do first?\r\n> 1. fix the login bug\r\n  2. rerun the tests\r\n\x1b[90m{rule}\x1b[m\r\n>\r\n\x1b[90m{rule}\x1b[m\r\n? for shortcuts\x1b[5;3H",
                rule = "\u{2500}".repeat(120)
            )
            .as_bytes(),
            30,
            120,
        );
        assert!((agy.ready)(&transcript));
        assert_eq!(
            (agy.dialog)(&transcript),
            Some(Dialog::Unrecognised),
            "a highlighted, numbered run under a question reads as a menu"
        );
        let numbered = Grid::parse(
            format!(
                "\x1b[2J\x1b[HDone. Next steps:\r\n1. fix the login bug\r\n2. rerun the tests\r\n\x1b[90m{rule}\x1b[m\r\n>\r\n\x1b[90m{rule}\x1b[m\r\n? for shortcuts\x1b[5;3H",
                rule = "\u{2500}".repeat(120)
            )
            .as_bytes(),
            30,
            120,
        );
        assert_eq!(
            (agy.dialog)(&numbered),
            None,
            "a numbered list with no highlight is not a menu"
        );
        assert!(agy.empty_and_ready(&numbered));

        let creation = menu(&[
            "Create file",
            &"\u{2500}".repeat(120),
            "/work/project/probe-create.txt  +1",
            "  1  +  PROBE",
            "Allow creation of this file?",
            "> 1. Yes, allow creation",
            "  2. No, deny creation",
            "  \u{2191}/\u{2193} Navigate \u{b7} f full diff",
            "esc to cancel",
        ]);
        assert_eq!((agy.dialog)(&creation), Some(Dialog::Unrecognised));
        let choices_only = menu(&[
            "  1. Yes, run command",
            "  2. Yes, and always allow in this conversation",
            "  3. Yes, and always allow (Persist to settings.json)",
            "> 4. No, cancel",
            "  \u{2191}/\u{2193} Navigate \u{b7} tab Amend \u{b7} ctrl+g edit/expand command",
        ]);
        assert_eq!(
            (agy.dialog)(&choices_only),
            Some(Dialog::Unrecognised),
            "the highlight on the last choice, under the hint"
        );
        let frame_row = menu(&["Requesting permission for:", "   rm -f probe.txt"]);
        assert_eq!((agy.dialog)(&frame_row), Some(Dialog::Unrecognised));
    }

    /// PRD #211: the ready composer shows its agent mode's hint, in any
    /// colour, and is empty and ready; a typed line is held exactly while the
    /// cursor follows it; a line `agy` wrapped at a blank with its two-cell
    /// indent reads as that line.
    #[test]
    fn antigravity_ready_composer_hint_and_echo() {
        let agy = &ANTIGRAVITY_PROFILE;
        let ready = frame(
            120,
            &[&format!(">\x1b[90m {PLACEHOLDER}\x1b[m")],
            "\x1b[90m? for shortcuts\x1b[m",
            (7, 3),
        );
        assert!(agy.empty_and_ready(&ready));
        assert!(agy.placeholder_empty(&ready));
        assert_eq!((agy.dialog)(&ready), None);

        let typed = frame(
            175,
            &[&format!("> {LINE}")],
            "",
            (7, 3 + LINE.chars().count() as u16),
        );
        assert_eq!(agy.holds(&typed, LINE), Some(ComposerText::Exact));
        assert!(!agy.empty_and_ready(&typed));
        // The cursor elsewhere in the box: the text may hold more.
        let moved = frame(175, &[&format!("> {LINE}")], "", (7, 5));
        assert_eq!(agy.holds(&moved, LINE), Some(ComposerText::Other));

        let (first, second) = LINE.split_at(LINE.find(" /home").unwrap());
        let wrapped = frame(
            80,
            &[&format!("> {first}"), &format!("  {}", &second[1..])],
            "",
            (8, 3 + second.len() as u16 - 1),
        );
        assert_eq!(agy.holds(&wrapped, LINE), Some(ComposerText::Exact));
        let unindented = frame(80, &[&format!("> {first}"), &second[1..]], "", (8, 1));
        assert_eq!(agy.holds(&unindented, LINE), Some(ComposerText::Other));
    }

    /// `agy` 1.6.5 redraws its model's name while the line is typed, then goes
    /// back with whichever sequence is shorter, `CSI D` or a back tab
    /// (`CSI Z`). The bytes are what it drew for the deck's line at 180 columns
    /// in a sandbox (2026-12-31), under a header made up here.
    #[test]
    fn antigravity_line_drawn_with_a_back_tab_is_read_whole() {
        let rule = "\u{2500}".repeat(180);
        let bytes = format!(
            "\x1b[2J\x1b[H Antigravity CLI 1.6.5\r\n\x1b[90m{rule}\x1b[m\r\n\x1b[94m>\x1b[m\r\n\x1b[90m{rule}\x1b[m\r\n\x1b[90m? for shortcuts\x1b[m\x1b[145X\x1b[145C\x1b[2mGemini 4 Neon \u{b7} high\r\x1b[m\x1b[2A\x1b[2C(\x1b[?25h\x1b[?25lvrgvxr) dot-agent-deck: messa\n\n\x1b[127C\x1b[1K \x1b[2mG\x1b[m\x1b[2A\x1b[17Z\x1b[?25h\x1b[?25lge m-lwrfeqyp-c0\x1b[?25h\x1b[?25l4008b134f5d893 waiting,\x1b[C\x1b[?25h\x1b[?25lrun: /var/tmp/dad-e2e-1000/dad-tes\x1b[?25h\x1b[?25lt\x1b[?25h\x1b[?25ls-1455742-rZIIFc/deck-under-test/dot-a\x1b[?25h\x1b[?25lgent-deck inbox fetch\x1b[?25h"
        );
        let line = "(vrgvxr) dot-agent-deck: message m-lwrfeqyp-c04008b134f5d893 waiting, run: /var/tmp/dad-e2e-1000/dad-tests-1455742-rZIIFc/deck-under-test/dot-agent-deck inbox fetch";
        let grid = Grid::parse(bytes.as_bytes(), 40, 180);
        assert_eq!(
            ANTIGRAVITY_PROFILE.holds(&grid, line),
            Some(ComposerText::Exact)
        );
    }

    /// #2629: `agy` 1.5.21 breaks a word too long for its row at the last
    /// cell, `cols - 3` characters from the indent, with nothing between the
    /// parts, and a word that ends there carries its blank to the next row.
    /// Each frame is one it drew (2026-12-02): the deck's line at 80 columns
    /// in a restored pane, its path broken inside `dot-agent-deck`, and three
    /// lines at 40 columns. A short row still joins with one blank, and a
    /// short row followed by one starting with a blank is not the line.
    #[test]
    fn antigravity_hard_broken_rows_join_without_a_blank() {
        let agy = &ANTIGRAVITY_PROFILE;
        let deck = "(xaobmc) dot-agent-deck: message m-773bbd4v-be4294498aac3da4 waiting, run: /var/tmp/dad-e2e-1000/dad-tests-3787658-qc1LMa/.tmpVWVo7w/home/.local/bin/dot-agent-deck inbox fetch";
        let restored = frame(
            80,
            &[
                "> (xaobmc) dot-agent-deck: message m-773bbd4v-be4294498aac3da4 waiting, run:",
                "  /var/tmp/dad-e2e-1000/dad-tests-3787658-qc1LMa/.tmpVWVo7w/home/.local/bin/dot",
                "  -agent-deck inbox fetch",
            ],
            "",
            (9, 26),
        );
        assert_eq!(agy.holds(&restored, deck), Some(ComposerText::Exact));

        let w = "W".repeat(38);
        let broken = frame(40, &[&format!("> {}", &w[..37]), "  W"], "", (8, 4));
        assert_eq!(agy.holds(&broken, &w), Some(ComposerText::Exact));

        let x = format!("{} next", "X".repeat(37));
        let carried = frame(
            40,
            &[&format!("> {}", "X".repeat(37)), "   next"],
            "",
            (8, 8),
        );
        assert_eq!(agy.holds(&carried, &x), Some(ComposerText::Exact));

        let z = format!("ab {} next", "Z".repeat(33));
        let soft = frame(
            40,
            &[&format!("> ab {}", "Z".repeat(33)), "  next"],
            "",
            (8, 7),
        );
        assert_eq!(agy.holds(&soft, &z), Some(ComposerText::Exact));

        let short = frame(40, &["> ab", "   next"], "", (8, 8));
        assert_ne!(agy.holds(&short, "ab  next"), Some(ComposerText::Exact));
        assert_ne!(agy.holds(&short, "ab next"), Some(ComposerText::Exact));
    }

    /// After Ctrl+U `agy` 1.5.9 leaves a blank composer with no hint: empty
    /// while the cursor sits at its start, but no placeholder confirms it. A
    /// screen with no footer hint, a numbered choice or the alternate screen
    /// is not the ready composer.
    #[test]
    fn antigravity_blank_composer_dialogs_and_other_screens() {
        let agy = &ANTIGRAVITY_PROFILE;
        let blank = frame(120, &[">"], "? for shortcuts", (7, 3));
        assert!(agy.empty_and_ready(&blank));
        assert!(!agy.placeholder_empty(&blank));

        let no_footer = frame(120, &[">"], "", (7, 3));
        assert!(!agy.empty_and_ready(&no_footer));

        let permission = menu(&[
            "Command",
            &"\u{2500}".repeat(120),
            "Requesting permission for:",
            "   rm -f probe.txt",
            "Run this command?",
            "> 1. Yes, run command",
            "  2. Yes, and always allow in this conversation for commands that start with 'rm -f probe.txt'",
            "  3. Yes, and always allow for commands that start with 'rm -f probe.txt' (Persist to settings.json)",
            "  4. No, cancel",
            "  \u{2191}/\u{2193} Navigate \u{b7} tab Amend \u{b7} ctrl+g edit/expand command",
            "esc to cancel",
        ]);
        assert_eq!((agy.dialog)(&permission), Some(Dialog::Unrecognised));
        assert!(!agy.empty_and_ready(&permission));

        let alternate = Grid::parse(b"\x1b[?1049h  > Yes, I trust this folder", 30, 120);
        assert_eq!((agy.dialog)(&alternate), Some(Dialog::Unrecognised));

        assert_eq!(
            profile_for_agent(Some(&crate::event::AgentType::Antigravity)).map(|p| p.id),
            Some("antigravity-2026-11")
        );
        assert_eq!(profile("antigravity-2026-11").map(|p| p.id), Some(agy.id));
    }

    /// Real `agy` 1.5.9's output, 143 × 40, measured 2026-11-17: its ready
    /// screen in Auto mode, a 145-character doorbell line typed in one write
    /// and echoed whole (not misrendered), then one DEL per write, 20 ms
    /// apart, for each of its characters, sent by the measurement, not by a
    /// doorbell transaction
    /// (`tests/fixtures/antigravity/composer-after-paced-deletes.bin`). It
    /// shows what `agy` draws once such deletes took the whole line; the
    /// deck's own withdrawal of a line that long at that pace does not fit a
    /// transaction's deadline and is not started.
    pub(crate) const PACED_DELETES: &[u8] =
        include_bytes!("../tests/fixtures/antigravity/composer-after-paced-deletes.bin");
    /// Where the line had been echoed whole, before the first DEL.
    pub(crate) const PACED_DELETES_TYPED: usize = 4954;
    pub(crate) const PACED_DELETES_LINE: &str = "(oomimg) dot-agent-deck: message m-cj3oiiqh-3213cd9b5291441a waiting, run: /var/tmp/agy-measure-vESMu6/deck-under-test/dot-agent-deck inbox fetch";

    /// PRD #211: after paced deletes of the whole line `agy` draws a bare `>` with
    /// the cursor at its start and `? for shortcuts` back under it — no
    /// mode hint, even in Auto mode, whose hint the ready screen showed. The
    /// frame the doorbell reads is that blank composer, no placeholder, no
    /// dialog, which is what a gap withdrawal on a profile with no measured
    /// placeholder is confirmed by (`doorbell_txn::Txn::confirm_withdrawn`).
    #[test]
    fn antigravity_paced_deletes_leave_a_blank_composer() {
        let agy = &ANTIGRAVITY_PROFILE;
        let typed = Grid::parse(&PACED_DELETES[..PACED_DELETES_TYPED], 40, 143);
        assert_eq!(
            agy.holds(&typed, PACED_DELETES_LINE),
            Some(ComposerText::Exact)
        );

        let deleted = Grid::parse(PACED_DELETES, 40, 143);
        assert!(agy.empty_and_ready(&deleted));
        assert!(!agy.placeholder_empty(&deleted), "no hint comes back");
        let read = super::frame(agy, &deleted, 0, true, None);
        assert_eq!(read.dialog, None);
        let composer = read.composer.expect("the ready composer");
        assert_eq!(composer.text, "");
        assert!(composer.cursor_at_end, "the cursor at the composer's start");
        assert!(!composer.placeholder && !composer.hidden && !composer.selection);
    }

    /// Real `agy` 1.5.9's output, 143 × 40, measured 2026-11-17
    /// (`tests/fixtures/antigravity/composer-after-clear.bin`): its ready
    /// screen in Auto mode with the start-up mode notice up, a 166-character
    /// doorbell line typed in one write and echoed whole on two rows, then
    /// ONE Ctrl+U, sent by the measurement. It is the frame the doorbell's
    /// clear withdrawal (`doorbell_txn::Txn::clear_lines`) is confirmed on.
    pub(crate) const CLEAR: &[u8] =
        include_bytes!("../tests/fixtures/antigravity/composer-after-clear.bin");
    /// Where the line had been echoed whole, before the Ctrl+U.
    pub(crate) const CLEAR_TYPED: usize = 5072;
    pub(crate) const CLEAR_LINE: &str = "(oomimg) dot-agent-deck: message m-cj3oiiqh-3213cd9b5291441a waiting, run: /var/tmp/agy-measure-no7iLg/deck-under-test-0123456789abcdefghij/dot-agent-deck inbox fetch";

    /// PRD #211: one Ctrl+U empties the whole logical line, both of its
    /// wrapped rows, and leaves the frame paced deletes leave: a bare `>`
    /// with the cursor at its start, no mode hint, `? for shortcuts` back
    /// under the box.
    #[test]
    fn antigravity_one_clear_empties_a_wrapped_line() {
        let agy = &ANTIGRAVITY_PROFILE;
        assert_eq!(CLEAR_LINE.chars().count(), 166);
        let typed = Grid::parse(&CLEAR[..CLEAR_TYPED], 40, 143);
        assert_eq!(agy.holds(&typed, CLEAR_LINE), Some(ComposerText::Exact));
        let rows = super::frame(agy, &typed, 0, true, None);
        assert!(
            rows.composer.is_some_and(|c| c.text == CLEAR_LINE),
            "one logical line, wrapped onto two rows"
        );

        let cleared = Grid::parse(CLEAR, 40, 143);
        assert!(agy.empty_and_ready(&cleared));
        assert!(!agy.placeholder_empty(&cleared), "no hint comes back");
        let read = super::frame(agy, &cleared, 0, true, None);
        assert_eq!(read.dialog, None);
        let composer = read.composer.as_ref().expect("the ready composer");
        assert_eq!(composer.text, "", "nothing of either row is left");
        assert!(composer.cursor_at_end, "the cursor at the composer's start");
        assert!(!composer.placeholder && !composer.hidden && !composer.selection);
        let paced = super::frame(agy, &Grid::parse(PACED_DELETES, 40, 143), 0, true, None);
        assert_eq!(
            paced.composer, read.composer,
            "the frame paced deletes leave"
        );
    }
}

#[cfg(test)]
mod painted_cursor_tests {
    //! PRD #2828: Claude Code's own cursor in a Windows pane, one blank cell
    //! in inverse video while the terminal's is hidden.
    use super::*;

    const HIDDEN: &str = "\x1b[?25l";
    const SHOWN: &str = "\x1b[?25h";
    const PAINTED: &str = "\x1b[7m \x1b[27m";

    /// Claude Code's input box holding `row`, at 80 columns, the terminal's
    /// cursor parked at the end of the screen.
    fn boxed(row: &str, visibility: &str) -> Grid {
        let rule = "─".repeat(80);
        let bytes = format!(
            "{visibility}\x1b[7;1H{rule}\x1b[8;1H❯\u{a0}{row}\x1b[9;1H{rule}\x1b[10;3H? for shortcuts\x1b[10;80H"
        );
        Grid::parse(bytes.as_bytes(), 10, 80)
    }

    fn at_end(row: &str, visibility: &str) -> bool {
        claude_composer(&boxed(row, visibility))
            .expect("the box is drawn")
            .cursor_at_end
    }

    #[test]
    fn one_painted_blank_after_the_text_is_the_cursor() {
        assert!(at_end(PAINTED, HIDDEN), "in an empty box");
        assert!(at_end(&format!("hello there{PAINTED}"), HIDDEN));
        assert!(CLAUDE_PROFILE.empty_and_ready(&boxed(PAINTED, HIDDEN)));
    }

    #[test]
    fn a_painted_blank_is_no_cursor_while_the_terminals_is_shown() {
        assert!(!at_end(PAINTED, SHOWN));
        assert!(!at_end(&format!("hello there{PAINTED}"), SHOWN));
    }

    /// A status line of the user's own adds a row under the box, and the last
    /// draw can end halfway along the row below it, as it does in the
    /// recordings with one row. A shell's prompt there starts at the edge.
    #[test]
    fn a_cursor_under_two_status_rows_is_claudes_until_a_shell_writes() {
        let rule = "─".repeat(80);
        let ready = |after: &str| {
            let bytes = format!(
                "{HIDDEN}\x1b[4;1H{rule}\x1b[5;1H❯\u{a0}{PAINTED}\x1b[6;1H{rule}\x1b[7;3Hmy status\x1b[8;3H? for shortcuts{after}"
            );
            CLAUDE_PROFILE.empty_and_ready(&Grid::parse(bytes.as_bytes(), 10, 80))
        };
        assert!(ready(""), "the draw ended after the last word");
        assert!(ready("\x1b[8;80H"), "at the right edge");
        for shell in ["\r\n", "\r\n$ ", "\r\n~\r\n$ ", "\r\nPS C:\\work> "] {
            assert!(!ready(shell), "after {shell:?}");
        }
    }

    #[test]
    fn two_inverse_cells_are_no_cursor() {
        assert!(
            !at_end(&format!("{PAINTED}{PAINTED}"), HIDDEN),
            "side by side"
        );
        assert!(
            !at_end(&format!("{PAINTED}     {PAINTED}"), HIDDEN),
            "apart"
        );
        assert!(!at_end(&format!("\x1b[7mh\x1b[27mello{PAINTED}"), HIDDEN));
    }

    #[test]
    fn a_painted_blank_elsewhere_in_the_box_is_no_cursor() {
        assert!(!at_end(&format!(" {PAINTED}"), HIDDEN), "past the start");
        assert!(
            !at_end(&format!("hello{PAINTED}there"), HIDDEN),
            "inside the text"
        );
        assert!(
            !at_end(&format!("hello there {PAINTED}"), HIDDEN),
            "after a blank"
        );
        // Below the first row of a box two rows high.
        let rule = "─".repeat(80);
        let below = format!(
            "{HIDDEN}\x1b[6;1H{rule}\x1b[7;1H❯\x1b[8;3H{PAINTED}\x1b[9;1H{rule}\x1b[10;3H? for shortcuts"
        );
        let composer = claude_composer(&Grid::parse(below.as_bytes(), 10, 80)).unwrap();
        assert!(!composer.cursor_at_end);
    }

    #[test]
    fn inverse_text_the_user_put_there_is_no_cursor() {
        assert!(!at_end("\x1b[7mx\x1b[27m", HIDDEN), "one character");
        assert!(
            !at_end("\x1b[7mhello there\x1b[27m", HIDDEN),
            "a pasted line"
        );
        assert!(
            !at_end("hello\x1b[7m \x1b[27mthere\x1b[7m \x1b[27m", HIDDEN),
            "its blanks"
        );
    }
}
