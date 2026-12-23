//! ConPTY's repaint, told from the bytes (PRD #2828).
//!
//! On Windows the deck reads what the pane's pseudo console draws, not what
//! the agent wrote. After a size change the pseudo console first repaints the
//! screen it holds, the OLD one, cut or padded to the new size, and the agent
//! draws for the new size only after that. The repaint is a *sweep*: `ESC[H`
//! with no `ESC[2J` right before it, then the rows top to bottom, each left
//! by `CR LF` or by filling it, with no other cursor move between them.
//!
//! That shape is what [`SweepScanner`] looks for, and it needs no platform
//! switch: none of the 185 recordings of agents on a Unix PTY under
//! `tests/fixtures` holds one. Claude Code writes `ESC[H` there all the time,
//! but leaves a row with `CR ESC[1B` or a column move, and Codex writes
//! `ESC[1;1H`. Its classic renderer does join rows by `CR LF` after an `ESC[H`,
//! but that one ends its row-by-row clear, `ESC[2K ESC[1B` for every row, so an
//! `ESC[H` right after such a row starts no sweep.

/// What the byte just taken did to the sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SweepEvent {
    /// `ESC[H` right after `ESC[2J`, or with only ConPTY's hiding of the cursor
    /// between them: a cleared screen, whose redraw follows.
    Cleared,
    /// `ESC[H` alone: a sweep may start here.
    Home,
    /// The first `CR LF` after it: this is a sweep.
    Sweeping,
}

#[derive(Default)]
struct Reader {
    /// `ESC[H` was read and no other cursor move since.
    open: bool,
    /// The sweep has crossed into a second row by `CR LF`.
    confirmed: bool,
    /// The last thing read was `ESC[2J`.
    after_clear: bool,
    /// The last thing read was a carriage return.
    after_return: bool,
    /// The last thing read was `ESC[2K`, which erases a whole row.
    after_erase: bool,
    /// The last things read were `ESC[2K ESC[1B`: a row erased and left, as
    /// Claude Code's classic renderer clears the screen.
    after_erased_row: bool,
    event: Option<SweepEvent>,
}

impl Reader {
    /// Something was read: what came right before the next thing is no longer
    /// a clear, an erased row or a carriage return.
    fn step(&mut self) {
        self.after_clear = false;
        self.after_return = false;
        self.after_erase = false;
        self.after_erased_row = false;
    }

    fn end(&mut self) {
        self.step();
        self.open = false;
        self.confirmed = false;
    }
}

impl vte::Perform for Reader {
    fn print(&mut self, _c: char) {
        self.step();
    }

    fn execute(&mut self, byte: u8) {
        let returned = self.after_return;
        self.step();
        match byte {
            b'\r' => self.after_return = true,
            b'\n' if returned && self.open && !self.confirmed => {
                self.confirmed = true;
                self.event = Some(SweepEvent::Sweeping);
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, _params: &[&[u8]], _bell_terminated: bool) {
        self.step();
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        let cleared = self.after_clear;
        let erased = self.after_erase;
        let erased_row = self.after_erased_row;
        let only = |n: u16| params.iter().flatten().copied().eq([n]);
        match action {
            'H' if intermediates.is_empty() && (params.is_empty() || only(0)) => {
                self.end();
                if cleared {
                    self.event = Some(SweepEvent::Cleared);
                } else if !erased_row {
                    self.open = true;
                    self.event = Some(SweepEvent::Home);
                }
            }
            'J' if intermediates.is_empty() && only(2) => {
                self.end();
                self.after_clear = true;
            }
            'K' if intermediates.is_empty() && only(2) => {
                self.step();
                self.after_erase = true;
            }
            'B' if intermediates.is_empty() && only(1) && erased => {
                self.end();
                self.after_erased_row = true;
            }
            // ConPTY hides a visible cursor before it draws, so this can stand
            // between the clear and its home.
            'l' if intermediates == b"?" && only(25) => self.after_return = false,
            // Colours, erasing in the row, the move to the right ConPTY skips
            // blanks with, modes, the size report and queries stay in the row.
            'm' | 'K' | 'X' | 'C' | 'h' | 'l' | 't' | 'n' | 'c' | 'q' | 'u' => self.step(),
            _ => self.end(),
        }
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        // The string terminator that closes an OSC is not a move.
        if byte == b'\\' {
            self.step();
        } else {
            self.end();
        }
    }
}

/// Reads a stream one byte at a time, so an answer does not depend on how the
/// reads were cut.
#[derive(Default)]
pub(super) struct SweepScanner {
    parser: vte::Parser,
    reader: Reader,
}

impl SweepScanner {
    /// Whether the stream is inside a sweep: its first two rows are joined,
    /// and nothing has moved the cursor another way since.
    pub(super) fn sweeping(&self) -> bool {
        self.reader.confirmed
    }

    pub(super) fn feed(&mut self, byte: u8) -> Option<SweepEvent> {
        self.reader.event = None;
        self.parser.advance(&mut self.reader, &[byte]);
        self.reader.event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(bytes: &[u8]) -> Vec<SweepEvent> {
        let mut scanner = SweepScanner::default();
        bytes.iter().filter_map(|&b| scanner.feed(b)).collect()
    }

    #[test]
    fn a_conpty_repaint_is_a_sweep_and_a_unix_home_is_not() {
        use SweepEvent::{Cleared, Home, Sweeping};
        // ConPTY: rows joined by CR LF, colours and erases between them.
        assert_eq!(
            events(b"\x1b[H\x1b[K\x1b[1m\r\nrow\x1b[K\x1b[90X\x1b[90C\r\nlast\x1b[27;3H"),
            [Home, Sweeping]
        );
        // Claude Code on a Unix PTY: home, then relative moves.
        assert_eq!(events(b"\x1b[H\r\x1b[1B\x1b[38;5;1mx"), [Home]);
        assert_eq!(events(b"\x1b[H \x1b[3Gx\r\ny"), [Home]);
        // The agent's own redraw is a clear and a home with nothing between.
        assert_eq!(events(b"\x1b[2J\x1b[Hrow\r\nrow"), [Cleared]);
        assert_eq!(events(b"\x1b[2J\x1b[?25l\x1b[Hrow\r\nrow"), [Cleared]);
        assert_eq!(
            events(b"\x1b[2J\x1b[?1000h\x1b[Hrow\r\nrow"),
            [Home, Sweeping]
        );
        // Claude Code's column moves end what `ESC[H` opened, and a lone CR
        // does not join two rows.
        assert_eq!(events(b"\x1b[H\r\x1b[2Cx\ny\x1b[3;1H\r\nz"), [Home]);
        // Claude Code's classic renderer: home, each row erased and left, and
        // home again, with its rows joined by CR LF after that.
        assert_eq!(
            events(b"\x1b[H\x1b[2K\x1b[1B\x1b[2K\x1b[1B\x1b[H\r\r\nrow\r\nrow"),
            [Home]
        );
        // An erased row is only that right before the home.
        assert_eq!(events(b"\x1b[2K\x1b[1Bx\x1b[Hrow\r\nrow"), [Home, Sweeping]);
        // Codex on a Unix PTY names the cell.
        assert_eq!(events(b"\x1b[?2026h\x1b[1;1H\x1b[Jrow\r\nrow"), []);
    }

    /// Claude Code's recorded size changes, as ConPTY would write them in a pane
    /// whose cursor is visible: it hides the cursor inside each redraw marker.
    /// The screen is taken after each change, however the reads are cut.
    #[test]
    fn a_pane_with_a_visible_cursor_is_taken_after_each_size_change() {
        use super::super::{EdgeReason, EvidenceState};
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/claude-inbox/conpty/resize");
        let bytes = std::fs::read(folder.join("claude-empty.bin")).unwrap();
        let told: serde_json::Value =
            serde_json::from_slice(&std::fs::read(folder.join("claude-empty.json")).unwrap())
                .unwrap();
        let number = |value: &serde_json::Value| value.as_u64().unwrap() as usize;
        let changes: Vec<[usize; 3]> = told["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| [0, 1, 2].map(|i| number(&change[i])))
            .collect();
        for read in [1, 7, 4096] {
            let mut state = EvidenceState::new(
                Some(&crate::doorbell_screen::CLAUDE_PROFILE),
                number(&told["rows"]) as u16,
                number(&told["cols"]) as u16,
            );
            let mut hidden = 0;
            let ends = changes[1..].iter().map(|change| change[0]);
            for (&[from, rows, cols], to) in changes.iter().zip(ends.chain([bytes.len()])) {
                state.edge(EdgeReason::Resize, rows as u16, cols as u16);
                if from == to {
                    continue;
                }
                let mut drawn = Vec::new();
                for &byte in &bytes[from..to] {
                    drawn.push(byte);
                    if drawn.ends_with(b"\x1b[2J\x1b[H") {
                        let home = drawn.len() - 3;
                        drawn.splice(home..home, *b"\x1b[?25l");
                        hidden += 1;
                    }
                }
                for part in drawn.chunks(read) {
                    state.push(part, |_| Vec::new());
                }
                assert!(
                    state.clean_frame().is_some(),
                    "{rows}x{cols}, reads of {read}: {:?}",
                    state.status()
                );
            }
            assert_eq!(hidden, 7);
        }
    }

    /// The sign may be read on every system because no agent on a Unix PTY
    /// draws it: not one of the recordings of them holds a sweep.
    #[test]
    fn no_recording_of_an_agent_on_a_unix_pty_holds_a_sweep() {
        let mut folders =
            vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")];
        let (mut read, mut sweeping) = (0, Vec::new());
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    // Recorded on Windows.
                    if !path.ends_with("conpty") {
                        folders.push(path);
                    }
                } else if path.extension().is_some_and(|extension| extension == "bin") {
                    read += 1;
                    if events(&std::fs::read(&path).unwrap()).contains(&SweepEvent::Sweeping) {
                        sweeping.push(path);
                    }
                }
            }
        }
        assert!(read >= 185, "only {read} recordings read");
        assert!(sweeping.is_empty(), "{sweeping:?}");
    }
}
