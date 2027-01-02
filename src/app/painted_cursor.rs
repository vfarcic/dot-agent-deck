//! Where an agent that hides the terminal's cursor painted one of its own.
//!
//! An input method draws the text it is composing at the terminal's cursor,
//! hidden or not. Claude Code in a Windows pane hides that cursor, which then
//! stays wherever its last draw ended, and paints its own in the input box: one
//! cell in inverse video. The desktop app applies the same rule
//! (`desktop/src/lib/terminalComposition.ts`, issue #3100).
//!
//! `doorbell_screen::claude_painted_cursor` asks a stricter question, whether
//! the cursor is where an untouched input box keeps it, before the deck types.

/// The row and column of the cursor painted on `screen` while it hides the
/// terminal's: a single character in inverse video with none beside it. The
/// lowest one, because agents keep their prompt under their output. `None` when
/// a shell has written under it, as when Claude Code was killed and left its box
/// on the screen.
pub fn painted_cursor(screen: &vt100::Screen) -> Option<(u16, u16)> {
    if !screen.hide_cursor() {
        return None;
    }
    let (rows, cols) = crate::vt_grid::size(screen);
    (0..rows)
        .rev()
        .find_map(|row| lone_inverse(screen, row, cols).map(|col| (row, col)))
        .filter(|&(row, _)| !shell_below(screen, row, cols))
}

/// Whether the terminal's cursor is below the box whose cursor is painted on
/// `painted_row`, on an empty row or one whose text starts at the left edge:
/// the rule of `doorbell_screen::shell_row`, which has the recordings behind it.
/// The row under the painted one closes the box, and the next is the status row.
fn shell_below(screen: &vt100::Screen, painted_row: u16, cols: u16) -> bool {
    let (row, col) = screen.cursor_position();
    let drawn = |col| {
        screen
            .cell(row, col)
            .is_some_and(|cell| !cell.contents().trim().is_empty())
    };
    row > painted_row + 2 && col + 1 < cols && ((0..2).any(drawn) || !(0..cols).any(drawn))
}

/// The first run of inverse cells in `row` that is one character long.
fn lone_inverse(screen: &vt100::Screen, row: u16, cols: u16) -> Option<u16> {
    let mut start = 0;
    let mut characters = 0;
    for col in 0..cols {
        let cell = screen.cell(row, col);
        // The second half of a wide character belongs to the one before it.
        if cell.is_some_and(vt100::Cell::is_wide_continuation) {
            continue;
        }
        if cell.is_some_and(vt100::Cell::inverse) {
            if characters == 0 {
                start = col;
            }
            characters += 1;
        } else {
            if characters == 1 {
                return Some(start);
            }
            characters = 0;
        }
    }
    (characters == 1).then_some(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn painted(rows: u16, cols: u16, bytes: &[u8]) -> Option<(u16, u16)> {
        let mut parser = crate::vt_grid::parser(rows, cols, 0);
        parser.process(bytes);
        painted_cursor(parser.screen())
    }

    /// Claude Code 2.1.353 in a Windows pane, idle after a turn: the hidden
    /// cursor is in the status row's last column, the painted one in the box.
    #[test]
    fn claude_codes_cursor_in_a_windows_pane_is_found() {
        let bytes =
            include_bytes!("../../tests/fixtures/claude-inbox/conpty/resize/claude-turn.bin");
        let mut parser = crate::vt_grid::parser(40, 110, 0);
        parser.process(bytes);
        assert_eq!(parser.screen().cursor_position(), (39, 109));
        assert_eq!(painted_cursor(parser.screen()), Some((37, 2)));
    }

    #[test]
    fn a_cursor_painted_over_a_character_is_found() {
        assert_eq!(
            painted(4, 20, "\x1b[?25l> a\x1b[7m日\x1b[27mb".as_bytes()),
            Some((0, 3))
        );
    }

    #[test]
    fn a_shell_under_a_box_claude_code_left_has_the_cursor() {
        let left = "\x1b[?25l> \x1b[7m \x1b[27m\r\n----\r\n  manual mode on";
        assert_eq!(painted(8, 20, left.as_bytes()), Some((0, 2)));
        let shell = format!("{left}\r\n\r\nPS C:\\> ");
        assert_eq!(painted(8, 20, shell.as_bytes()), None);
    }

    #[test]
    fn highlighted_words_are_no_cursor() {
        assert_eq!(painted(4, 20, b"\x1b[?25l\x1b[7mYes\x1b[27m No"), None);
    }

    #[test]
    fn nothing_painted_counts_while_the_terminals_cursor_is_shown() {
        assert_eq!(painted(4, 20, b"> a\x1b[7m \x1b[27m"), None);
    }
}
