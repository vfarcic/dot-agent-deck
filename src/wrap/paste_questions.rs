//! The wrapper answers the questions Codex asks its console before it takes a
//! paste as one (PRD #2829).
//!
//! Codex starts with its console handing it key records, in which a paste
//! arrives as single keys. It asks whether the console knows bracketed paste
//! (`CSI ? 2004 $ p`) and win32 input mode (`CSI ? 9001 $ p`), waits 250 ms,
//! and only where both are answered has pastes come through as pastes, which
//! the deck's notice needs ([`crate::console_mode`]). Windows' own console
//! answers itself and hands neither question on. The one the desktop app ships
//! leaves them to its terminal, and the terminal of Codex's console is this
//! wrapper: passed on, they would cross two consoles and the daemon to a viewer
//! that need not be there.
//!
//! So the wrapper answers them and hands on everything else.

/// What a question or a change of one of the two modes starts with.
const START: &[u8] = b"\x1b[?";
const BRACKETED_PASTE: &[u8] = b"2004";
const WIN32_INPUT: &[u8] = b"9001";
/// The longest sequence read here, a question.
const LONGEST: usize = START.len() + 4 + 2;

/// What one of the sequences read here says of its mode.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Says {
    On,
    Off,
    Asks,
}

/// Reads a program's output for the two questions.
#[derive(Default)]
pub(super) struct PasteQuestions {
    /// The end of the output so far, where it can be the start of a sequence.
    held: Vec<u8>,
    bracketed_paste: bool,
    win32_input: bool,
}

/// A chunk of output as [`PasteQuestions::read`] hands it back.
#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Read {
    /// What the terminal gets: the output without the questions.
    pub(super) output: Vec<u8>,
    /// The answers, as terminals write them.
    pub(super) answers: Vec<u8>,
}

impl PasteQuestions {
    /// Read the next `chunk`. An unfinished sequence at its end waits for the
    /// next one, or for [`Self::rest`].
    pub(super) fn read(&mut self, chunk: &[u8]) -> Read {
        let mut read = Read::default();
        self.held.extend_from_slice(chunk);
        let bytes = std::mem::take(&mut self.held);
        let mut left = bytes.as_slice();
        while let Some(at) = left.iter().position(|byte| *byte == 0x1b) {
            read.output.extend_from_slice(&left[..at]);
            left = &left[at..];
            match sequence(left) {
                Found::Unfinished => {
                    self.held = left.to_vec();
                    return read;
                }
                Found::Other => {
                    read.output.push(left[0]);
                    left = &left[1..];
                }
                Found::Mode(mode, says, len) => {
                    let on = if mode == BRACKETED_PASTE {
                        &mut self.bracketed_paste
                    } else {
                        &mut self.win32_input
                    };
                    if says == Says::Asks {
                        // DECRPM: 1 is set, 2 is reset.
                        read.answers.extend_from_slice(START);
                        read.answers.extend_from_slice(mode);
                        read.answers
                            .extend_from_slice(if *on { b";1$y" } else { b";2$y" });
                    } else {
                        *on = says == Says::On;
                        read.output.extend_from_slice(&left[..len]);
                    }
                    left = &left[len..];
                }
            }
        }
        read.output.extend_from_slice(left);
        read
    }

    /// What is still held once the output has ended.
    pub(super) fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}

enum Found<'a> {
    /// A question, or a change, of one of the two modes, and its length.
    Mode(&'a [u8], Says, usize),
    /// The bytes end where one can still become of them.
    Unfinished,
    Other,
}

/// What `bytes`, which start with an ESC, start with.
fn sequence(bytes: &[u8]) -> Found<'_> {
    for mode in [BRACKETED_PASTE, WIN32_INPUT] {
        for (end, says) in [
            (&b"h"[..], Says::On),
            (b"l", Says::Off),
            (b"$p", Says::Asks),
        ] {
            let whole = [START, mode, end].concat();
            debug_assert!(whole.len() <= LONGEST);
            if bytes.starts_with(&whole) {
                return Found::Mode(&bytes[START.len()..][..mode.len()], says, whole.len());
            }
            if whole.starts_with(bytes) {
                return Found::Unfinished;
            }
        }
    }
    Found::Other
}

/// Hands a program's output on without the questions, whose answers go to
/// `answer`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct Answering<W: std::io::Write, A: FnMut(&[u8])> {
    inner: W,
    questions: PasteQuestions,
    answer: A,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl<W: std::io::Write, A: FnMut(&[u8])> Answering<W, A> {
    pub(super) fn new(inner: W, answer: A) -> Self {
        Self {
            inner,
            questions: PasteQuestions::default(),
            answer,
        }
    }
}

impl<W: std::io::Write, A: FnMut(&[u8])> std::io::Write for Answering<W, A> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let read = self.questions.read(buf);
        // The answer first: the program waits for it, and not for long.
        if !read.answers.is_empty() {
            (self.answer)(&read.answers);
        }
        if !read.output.is_empty() {
            self.inner.write_all(&read.output)?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl<W: std::io::Write, A: FnMut(&[u8])> Drop for Answering<W, A> {
    fn drop(&mut self) {
        let rest = self.questions.rest();
        if !rest.is_empty() {
            let _ = self.inner.write_all(&rest);
            let _ = self.inner.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// What Codex 0.179 writes at its start, bracketed paste first.
    const CODEX: &[u8] = b"\x1b[?2004h\x1b[?2004$p\x1b[?9001$p";
    const ANSWERS: &[u8] = b"\x1b[?2004;1$y\x1b[?9001;2$y";

    /// `chunks` through one reader: what the terminal got, and the answers.
    fn through<'a>(chunks: impl IntoIterator<Item = &'a [u8]>) -> (Vec<u8>, Vec<u8>) {
        let (mut shown, mut answers) = (Vec::new(), Vec::new());
        let mut out = Answering::new(&mut shown, |bytes: &[u8]| answers.extend_from_slice(bytes));
        for chunk in chunks {
            out.write_all(chunk).unwrap();
        }
        drop(out);
        (shown, answers)
    }

    /// Scenario: Codex turns bracketed paste on and asks its two questions,
    /// with text around them. It gets the answers Windows' own console gives,
    /// and the terminal gets everything but the questions, wherever the output
    /// is cut.
    #[test]
    fn codexs_questions_are_answered_and_not_handed_on() {
        let output = [b"before".as_slice(), CODEX, b"\x1b[cafter"].concat();
        let shown = b"before\x1b[?2004h\x1b[cafter".to_vec();
        for cut in 0..=output.len() {
            let (first, second) = output.split_at(cut);
            assert_eq!(
                through([first, second]),
                (shown.clone(), ANSWERS.to_vec()),
                "cut at {cut}"
            );
        }
        assert_eq!(through(output.chunks(1)), (shown, ANSWERS.to_vec()));
    }

    /// Scenario: A program asks before it turns a mode on, and after it turned
    /// it on and off. Each answer says how the mode stands.
    #[test]
    fn an_answer_says_how_the_mode_stands() {
        let (_, answers) =
            through([b"\x1b[?2004$p\x1b[?9001h\x1b[?9001$p\x1b[?9001l\x1b[?9001$p".as_slice()]);
        assert_eq!(answers, b"\x1b[?2004;2$y\x1b[?9001;1$y\x1b[?9001;2$y");
    }

    /// Scenario: A program writes other sequences, among them questions about
    /// other modes and sequences the output ends in. All of it reaches the
    /// terminal, and nothing is answered.
    #[test]
    fn everything_else_is_handed_on() {
        for output in [
            &b"\x1b[?2026$p\x1b[?25l\x1b[?20040$p\x1b[2004$p"[..],
            b"\x1b\x1b[?2004\x1b[?1049h",
            b"\x1b[?2004;1006h",
            b"plain \xe2\x94\x82 text\x1b[?9001$",
            b"\x1b",
        ] {
            assert_eq!(through([output]), (output.to_vec(), Vec::new()));
            assert_eq!(through(output.chunks(1)), (output.to_vec(), Vec::new()));
        }
    }
}
