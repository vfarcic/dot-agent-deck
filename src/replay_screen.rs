//! The screen a replay starts from once a resize has emptied the ring
//! (PRD #2829).
//!
//! The ring holds one size's output, so a resize empties it, and the next
//! viewer relies on what is drawn afterwards. A program that listens for the
//! size redraws itself. `cmd` does not, and on Windows the console used to do
//! it for every program: Windows' own console draws its whole screen again
//! after a resize. The console the desktop app ships writes what the programs
//! write and nothing on a resize (microsoft/terminal PR #17510), so a viewer
//! that attached after one saw an empty pane.
//!
//! So on Windows the bus keeps the screen itself: what the ring drew, laid out
//! for the new size. Where the console does draw its screen again, it draws
//! over this. On Unix a terminal never redraws, and the ring stays as it was.

use crate::vt_work::{BYTE_UNITS, MeteredParser};

/// How much of the ring's end is parsed for the screen. It runs under the
/// pane's output lock, and a screen takes a small part of this.
const TAIL_BYTES: usize = 256 * 1024;

/// The work the parser may do ([`crate::vt_work`]): several times what
/// [`TAIL_BYTES`] of ordinary output cost. Output that costs more leaves no
/// screen, as before.
const WORK_MAX: u64 = 8 * BYTE_UNITS * TAIL_BYTES as u64;

/// Where in `len` bytes the part that is parsed starts.
pub(crate) fn tail_start(len: usize) -> usize {
    len.saturating_sub(TAIL_BYTES)
}

/// The bytes that draw, on a `rows` × `cols` terminal, the screen that
/// `output` drew on one of `old_rows` × `old_cols`. Empty for a blank screen,
/// and where drawing it would cost too much.
pub(crate) fn after_resize(
    output: impl IntoIterator<Item = u8>,
    (old_rows, old_cols): (u16, u16),
    (rows, cols): (u16, u16),
) -> Vec<u8> {
    let cells = |rows: u16, cols: u16| u32::from(rows) * u32::from(cols);
    if cells(old_rows, old_cols).max(cells(rows, cols)) > crate::release_scanner::SCANNER_CELLS_MAX
    {
        return Vec::new();
    }
    let mut parser = MeteredParser::new(old_rows, old_cols, 0);
    for byte in output {
        if !parser.feed_byte(byte, WORK_MAX) {
            return Vec::new();
        }
    }
    laid_out(parser.screen(), rows.max(1), cols.max(1)).into_bytes()
}

/// How a cell is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    fg: vt100::Color,
    bg: vt100::Color,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
}

impl Look {
    const PLAIN: Self = Self {
        fg: vt100::Color::Default,
        bg: vt100::Color::Default,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        inverse: false,
    };

    fn of(cell: &vt100::Cell) -> Self {
        Self {
            fg: cell.fgcolor(),
            bg: cell.bgcolor(),
            bold: cell.bold(),
            dim: cell.dim(),
            italic: cell.italic(),
            underline: cell.underline(),
            inverse: cell.inverse(),
        }
    }

    /// Whether a cell without text shows in this look.
    fn shows_blank(self) -> bool {
        self.bg != vt100::Color::Default || self.inverse || self.underline
    }

    fn write(self, out: &mut String) {
        out.push_str("\x1b[0");
        for (on, code) in [
            (self.bold, ";1"),
            (self.dim, ";2"),
            (self.italic, ";3"),
            (self.underline, ";4"),
            (self.inverse, ";7"),
        ] {
            if on {
                out.push_str(code);
            }
        }
        for (color, base) in [(self.fg, 38), (self.bg, 48)] {
            match color {
                vt100::Color::Default => {}
                vt100::Color::Idx(index) => out.push_str(&format!(";{base};5;{index}")),
                vt100::Color::Rgb(r, g, b) => out.push_str(&format!(";{base};2;{r};{g};{b}")),
            }
        }
        out.push('m');
    }
}

/// `screen` drawn for `rows` × `cols`. A line that ran over several rows is
/// written as one, so it wraps at the new width; on the alternate screen, which
/// terminals do not wrap again, a row is cut there. A screen that no longer
/// fits keeps its end.
fn laid_out(screen: &vt100::Screen, rows: u16, cols: u16) -> String {
    let (old_rows, old_cols) = crate::vt_grid::size(screen);
    let (cursor_row, cursor_col) = screen.cursor_position();
    let alternate = screen.alternate_screen();
    let end_of = |row: u16| {
        (0..old_cols)
            .rev()
            .find(|&col| {
                screen
                    .cell(row, col)
                    .is_some_and(|cell| cell.has_contents() || Look::of(cell).shows_blank())
            })
            .map_or(0, |col| col + 1)
    };
    let last_row = (cursor_row..old_rows)
        .rev()
        .find(|&row| end_of(row) > 0)
        .unwrap_or(cursor_row);
    if last_row == 0 && cursor_col == 0 && end_of(0) == 0 {
        return String::new();
    }

    let mut out = String::from("\x1b[0m\x1b[H\x1b[2J");
    let mut look = Look::PLAIN;
    // Where the next cell lands, counted from the first line written, and
    // where the cursor's does.
    let (mut at_row, mut at_col) = (0u32, 0u16);
    let mut cursor = (0u32, 0u16);
    for row in 0..=last_row {
        let runs_on = !alternate && row < last_row && screen.row_wrapped(row);
        let mut end = if runs_on { old_cols } else { end_of(row) };
        if row == cursor_row {
            end = end.max(cursor_col.min(old_cols));
        }
        let mut cursor_drawn = false;
        for col in 0..end {
            let Some(cell) = screen.cell(row, col) else {
                break;
            };
            let on_cursor = row == cursor_row && col == cursor_col;
            if cell.is_wide_continuation() {
                if on_cursor {
                    cursor = (at_row, at_col);
                    cursor_drawn = true;
                }
                continue;
            }
            let width = if cell.is_wide() { 2 } else { 1 };
            if at_col + width > cols {
                if alternate {
                    break;
                }
                at_row += 1;
                at_col = 0;
            }
            if on_cursor {
                cursor = (at_row, at_col);
                cursor_drawn = true;
            }
            let cell_look = Look::of(cell);
            if cell_look != look {
                cell_look.write(&mut out);
                look = cell_look;
            }
            out.push_str(if cell.has_contents() {
                cell.contents()
            } else {
                " "
            });
            at_col += width;
        }
        if row == cursor_row && !cursor_drawn {
            cursor = (at_row, at_col);
        }
        if !runs_on && row < last_row {
            if look != Look::PLAIN {
                Look::PLAIN.write(&mut out);
                look = Look::PLAIN;
            }
            out.push_str("\r\n");
            at_row += 1;
            at_col = 0;
        }
    }
    let scrolled = (at_row + 1).saturating_sub(u32::from(rows));
    let row = cursor.0.saturating_sub(scrolled) + 1;
    let col = cursor.1.min(cols - 1) + 1;
    out.push_str(&format!("\x1b[{row};{col}H"));
    out.push_str(&screen.attributes_formatted());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `output`, drawn at `old`, shows at `new`: the rows with text, and
    /// the cursor.
    fn shown(output: &[u8], old: (u16, u16), new: (u16, u16)) -> (Vec<String>, (u16, u16)) {
        let mut parser = crate::vt_grid::parser(new.0, new.1, 0);
        parser.process(&after_resize(output.iter().copied(), old, new));
        let screen = parser.screen();
        let rows = screen.rows(0, new.1).map(|row| row.trim_end().to_string());
        let mut rows: Vec<_> = rows.collect();
        while rows.last().is_some_and(String::is_empty) {
            rows.pop();
        }
        (rows, screen.cursor_position())
    }

    const CMD: &[u8] =
        b"\x1b]0;cmd\x07Microsoft Windows [Version 10.0]\r\n(c) Microsoft.\r\n\r\nC:\\Users\\me>";

    #[test]
    fn a_shells_first_lines_and_its_cursor_are_kept_at_a_larger_size() {
        let (rows, cursor) = shown(CMD, (24, 80), (40, 120));
        assert_eq!(
            rows,
            [
                "Microsoft Windows [Version 10.0]",
                "(c) Microsoft.",
                "",
                "C:\\Users\\me>"
            ]
        );
        assert_eq!(cursor, (3, 12));
    }

    #[test]
    fn a_line_wraps_at_the_width_in_force() {
        let (rows, cursor) = shown(CMD, (24, 80), (24, 20));
        assert_eq!(rows[..2], ["Microsoft Windows [V", "ersion 10.0]"]);
        assert_eq!(cursor, (4, 12));
        // Wrapped at 20, it is one line again at 80.
        let (rows, cursor) = shown(CMD, (24, 20), (24, 80));
        assert_eq!(rows[0], "Microsoft Windows [Version 10.0]");
        assert_eq!(cursor, (3, 12));
    }

    #[test]
    fn a_screen_that_no_longer_fits_keeps_its_end() {
        let (rows, cursor) = shown(b"1\r\n2\r\n3\r\n4\r\n>", (24, 80), (3, 80));
        assert_eq!(rows, ["3", "4", ">"]);
        assert_eq!(cursor, (2, 1));
    }

    #[test]
    fn the_cursor_stays_inside_the_text_and_below_it() {
        // Three back from the end of the line, and two rows under the text.
        assert_eq!(shown(b"abcdef\x1b[3D", (24, 80), (30, 90)).1, (0, 3));
        assert_eq!(shown(b"abc\x1b[3;5H", (24, 80), (30, 90)).1, (2, 4));
    }

    #[test]
    fn colours_wide_characters_and_the_current_look_are_kept() {
        let output = "\x1b[1;31mred\x1b[0m \x1b[48;2;1;2;3m  \x1b[0m 漢字\x1b[4m".as_bytes();
        let mut parser = crate::vt_grid::parser(30, 90, 0);
        parser.process(&after_resize(output.iter().copied(), (24, 80), (30, 90)));
        let screen = parser.screen();
        let cell = |col| screen.cell(0, col).unwrap();
        assert!(cell(0).bold() && cell(0).fgcolor() == vt100::Color::Idx(1));
        assert_eq!(cell(4).bgcolor(), vt100::Color::Rgb(1, 2, 3));
        assert_eq!(cell(3).bgcolor(), vt100::Color::Default);
        assert_eq!(cell(7).contents(), "漢");
        assert_eq!(cell(9).contents(), "字");
        assert_eq!(screen.cursor_position(), (0, 11));
        assert!(screen.underline());
    }

    #[test]
    fn the_alternate_screen_is_cut_and_not_wrapped() {
        let (rows, _) = shown(b"\x1b[?1049h\x1b[Habcdefgh\r\nxy", (24, 8), (24, 4));
        assert_eq!(rows, ["abcd", "xy"]);
    }

    #[test]
    fn a_blank_screen_and_one_too_costly_to_draw_leave_nothing() {
        assert!(after_resize(*b"\x1b[?9001h\x1b[2J\x1b[H", (24, 80), (30, 90)).is_empty());
        let clears = b"text\x1b[2J".iter().copied().cycle().take(TAIL_BYTES);
        assert!(after_resize(clears, (400, 400), (30, 90)).is_empty());
        assert!(after_resize(*b"text", (24, 80), (4096, 4096)).is_empty());
    }
}
