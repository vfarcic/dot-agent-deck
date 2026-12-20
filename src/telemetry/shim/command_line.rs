//! Handing a command line on unchanged (PRD #2828).
//!
//! A Windows program gets its arguments as one line and splits it itself, and
//! not every program splits alike. So the shim hands the agent the very line it
//! got, and only adds arguments between the ones that are there. An agent npm
//! installed is a batch file, which `cmd.exe` runs; `cmd.exe` reads the line
//! once more on the way, so it gets it written such that reading it gives the
//! line back.
//!
//! Plain text in, plain text out, so the rules are tested on every host.

use std::ops::Range;

/// A line, in the units Windows keeps it in.
pub(super) type Line = Vec<u16>;

const QUOTE: u16 = b'"' as u16;
const BACKSLASH: u16 = b'\\' as u16;

fn is_blank(unit: u16) -> bool {
    unit == u16::from(b' ') || unit == u16::from(b'\t')
}

/// Where the arguments start in `line`: after the program's name, which only
/// quotes hold together.
fn after_program(line: &[u16]) -> usize {
    let mut quoted = false;
    let end = line.iter().position(|&unit| {
        if unit == QUOTE {
            quoted = !quoted;
        }
        !quoted && is_blank(unit)
    });
    end.unwrap_or(line.len())
}

/// Where each argument of `tail` is, quotes and all, as Microsoft's runtime
/// and Rust's split it.
fn arguments(tail: &[u16]) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut at = 0;
    loop {
        while tail.get(at).is_some_and(|&unit| is_blank(unit)) {
            at += 1;
        }
        if at == tail.len() {
            return found;
        }
        let start = at;
        let mut quoted = false;
        let mut backslashes = 0;
        while let Some(&unit) = tail.get(at) {
            match unit {
                BACKSLASH => backslashes += 1,
                QUOTE if backslashes % 2 == 1 => backslashes = 0,
                // Two in a row inside quotes are one that is meant.
                QUOTE if quoted && tail.get(at + 1) == Some(&QUOTE) => {
                    at += 1;
                    backslashes = 0;
                }
                QUOTE => {
                    quoted = !quoted;
                    backslashes = 0;
                }
                _ if !quoted && is_blank(unit) => break,
                _ => backslashes = 0,
            }
            at += 1;
        }
        found.push(start..at);
    }
}

/// How a quote inside an added argument is written. Programs agree on
/// [`Quotes::Escaped`], but `cmd.exe` would take such a quote for the end of
/// the argument; those that npm starts read [`Quotes::Doubled`] too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Quotes {
    Escaped,
    Doubled,
}

/// `argument` as one word of a line.
fn quoted(argument: &[u16], quotes: Quotes) -> Line {
    let mut word = vec![QUOTE];
    let mut backslashes = 0;
    for &unit in argument {
        if unit == QUOTE {
            // Those before a quote would otherwise belong to it.
            word.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            word.push(match quotes {
                Quotes::Escaped => BACKSLASH,
                Quotes::Doubled => QUOTE,
            });
        }
        backslashes = if unit == BACKSLASH {
            backslashes + 1
        } else {
            0
        };
        word.push(unit);
    }
    word.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    word.push(QUOTE);
    word
}

/// The arguments of `line`, the command line this process got, with `first` in
/// front of them and `second` after the first `kept` of them.
pub(super) fn with_added(
    line: &[u16],
    first: &[Line],
    kept: usize,
    second: &[Line],
    quotes: Quotes,
) -> Line {
    let tail = &line[after_program(line)..];
    let own = arguments(tail);
    let start = own.first().map_or(tail.len(), |own| own.start);
    let split = own.get(kept).map_or(tail.len(), |own| own.start);
    let mut out = Line::new();
    let mut add = |piece: &[u16]| {
        if !piece.is_empty() {
            if out.last().is_some_and(|&last| !is_blank(last)) {
                out.push(u16::from(b' '));
            }
            out.extend_from_slice(piece);
        }
    };
    first.iter().for_each(|word| add(&quoted(word, quotes)));
    add(&tail[start..split]);
    second.iter().for_each(|word| add(&quoted(word, quotes)));
    add(&tail[split..]);
    out
}

/// Whether `line` holds a line break, at which `cmd.exe` stops reading.
pub(super) fn breaks(line: &[u16]) -> bool {
    line.iter()
        .any(|&unit| unit == u16::from(b'\n') || unit == u16::from(b'\r'))
}

/// What follows `/c` for `cmd.exe /s` to run the batch file `program` with
/// `arguments`, such that `program` sees them as they are.
pub(super) fn for_cmd_exe(program: &[u16], arguments: &[u16]) -> Line {
    let mut line = vec![QUOTE];
    let mut quoted = false;
    let blank = [u16::from(b' ')];
    let whole = [&[QUOTE][..], program, &[QUOTE], &blank, arguments].concat();
    for &unit in &whole {
        match u8::try_from(unit) {
            Ok(b'"') => quoted = !quoted,
            // `cmd.exe` has no way to write one that is meant. This one is
            // followed by a variable that is always empty, so it stands alone.
            Ok(b'%') => line.extend("%%cd:~,".encode_utf16()),
            Ok(b'&' | b'|' | b'<' | b'>' | b'^' | b'(' | b')') if !quoted => {
                line.push(u16::from(b'^'));
            }
            _ => {}
        }
        line.push(unit);
    }
    line.push(QUOTE);
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        text.encode_utf16().collect()
    }

    fn text(line: &[u16]) -> String {
        String::from_utf16(line).unwrap()
    }

    fn own(text_line: &str) -> Vec<String> {
        let tail = line(text_line);
        arguments(&tail)
            .into_iter()
            .map(|at| text(&tail[at]))
            .collect()
    }

    #[test]
    fn a_line_without_additions_stays_as_it_is() {
        for (got, arguments) in [
            (r"claude", ""),
            (r#""C:\the tools\claude.exe"  -p "a  b" "#, r#"-p "a  b" "#),
            (
                r#"claude "say \"hi\"" C:\p\ ^of^ 100%"#,
                r#""say \"hi\"" C:\p\ ^of^ 100%"#,
            ),
            (r#"cl"aud e.exe" "Größe 日本""#, r#""Größe 日本""#),
        ] {
            for kept in [0, 1] {
                let same = with_added(&line(got), &[], kept, &[], Quotes::Escaped);
                assert_eq!(text(&same), arguments);
            }
        }
    }

    #[test]
    fn additions_go_where_they_belong() {
        let got = line(r#"codex -c "a b" resume"#);
        let (first, second) = ([line("one"), line("t wo")], [line(r#"x="y""#)]);
        let added = |quotes| text(&with_added(&got, &first, 2, &second, quotes));
        assert_eq!(
            added(Quotes::Doubled),
            r#""one" "t wo" -c "a b" "x=""y""" resume"#
        );
        assert_eq!(
            added(Quotes::Escaped),
            r#""one" "t wo" -c "a b" "x=\"y\"" resume"#
        );
        let none = with_added(&line("codex"), &first, 0, &[], Quotes::Escaped);
        assert_eq!(text(&none), r#""one" "t wo""#);
    }

    #[test]
    fn arguments_are_split_as_programs_split_them() {
        assert_eq!(own(r#"a "b c" d"e f"g"#), ["a", r#""b c""#, r#"d"e f"g"#]);
        assert_eq!(own(r#""a \" b" c"#), [r#""a \" b""#, "c"]);
        assert_eq!(own(r#""C:\a b\\" c"#), [r#""C:\a b\\""#, "c"]);
        assert_eq!(own(r#""a "" b" c"#), [r#""a "" b""#, "c"]);
        assert_eq!(own(r#""" last"#), [r#""""#, "last"]);
        assert_eq!(own(" \t"), Vec::<String>::new());
    }

    #[test]
    fn an_added_argument_is_one_word_again() {
        use Quotes::{Doubled, Escaped};
        for (argument, quotes, word) in [
            (r"plain", Escaped, r#""plain""#),
            (r"", Escaped, r#""""#),
            (r"C:\a b\", Escaped, r#""C:\a b\\""#),
            (r#"a\"b"#, Escaped, r#""a\\\"b""#),
            (r#"a\"b"#, Doubled, r#""a\\""b""#),
        ] {
            let word_of = quoted(&line(argument), quotes);
            assert_eq!(text(&word_of), word);
            assert_eq!(arguments(&word_of).len(), 1, "{word}");
        }
    }

    #[test]
    fn cmd_exe_reads_the_line_as_it_was() {
        let batch = line(r"C:\100% & more\claude.cmd");
        assert_eq!(
            text(&for_cmd_exe(&batch, &line(r#"a&b "c&d" ^ 5%"#))),
            r#"""C:\100%%cd:~,% & more\claude.cmd" a^&b "c&d" ^^ 5%%cd:~,%""#
        );
    }

    #[test]
    fn a_line_break_is_seen() {
        assert!(breaks(&line("a\nb")) && breaks(&line("a\rb")));
        assert!(!breaks(&line("a\tb")));
    }
}
