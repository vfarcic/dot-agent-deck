//! Handing a command line on unchanged (PRD #2828).
//!
//! A Windows program gets its arguments as one line and splits it itself, and
//! not every program splits alike. So the shim hands the agent the very line it
//! got, and only adds arguments between the ones that are there.
//!
//! A batch file cannot be given the line like that. `cmd.exe` reads it to start
//! the file and again where the file passes its `%*` on, and what is harmless in
//! the first reading can be a command of its own in the second: `a&calc`, or
//! what follows the quote of `"say \"hi\" & calc"`. What npm installs is such a
//! file, always with the same text, so the shim reads there which program it
//! starts and starts that one itself ([`npms_target`]). For any other batch file
//! each argument is written anew, so that it stays one word in both readings
//! ([`for_batch_file`]).
//!
//! Plain text in, plain text out, so the rules are tested on every host.

use std::ops::Range;

use crate::platform::shell::{CmdExeLine, cmd_exe_batch_arg, cmd_exe_line, cmd_exe_path};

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

/// `argument` as one word of a line.
pub(super) fn quoted(argument: &[u16]) -> Line {
    let mut word = vec![QUOTE];
    let mut backslashes = 0;
    for &unit in argument {
        if unit == QUOTE {
            // Those before a quote would otherwise belong to it.
            word.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            word.push(BACKSLASH);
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
pub(super) fn with_added(line: &[u16], first: &[Line], kept: usize, second: &[Line]) -> Line {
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
    first.iter().for_each(|word| add(&quoted(word)));
    add(&tail[start..split]);
    second.iter().for_each(|word| add(&quoted(word)));
    add(&tail[split..]);
    out
}

/// What the launcher npm wrote starts.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NpmsTarget<'a> {
    /// The package's file, from the launcher's own folder.
    pub file: &'a str,
    /// Whether Node runs it: the `node.exe` in that folder, or the one on `PATH`.
    /// Otherwise it is a program itself.
    pub by_node: bool,
}

/// What the launcher with this `text` starts, when it is one npm wrote
/// (`cmd-shim`) and does nothing besides. Anything else in it, such as a
/// variable it sets, answers `None`.
pub(super) fn npms_target(text: &str) -> Option<NpmsTarget<'_>> {
    const HEAD: &[&str] = &[
        "@ECHO off",
        "GOTO start",
        ":find_dp0",
        "SET dp0=%~dp0",
        "EXIT /b",
        ":start",
        "SETLOCAL",
        "CALL :find_dp0",
    ];
    const NODE: &[&str] = &[
        r#"IF EXIST "%dp0%\node.exe" ("#,
        r#"SET "_prog=%dp0%\node.exe""#,
        ") ELSE (",
        r#"SET "_prog=node""#,
        "SET PATHEXT=%PATHEXT:;.JS;=;%",
        ")",
    ];
    const RUN_NODE: &str = r#"endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%" "#;
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let (last, before) = lines.split_last()?;
    let before = before.strip_prefix(HEAD)?;
    let (by_node, start) = match before {
        [] => (false, *last),
        node if node == NODE => (true, last.strip_prefix(RUN_NODE)?.trim_start()),
        _ => return None,
    };
    let file = start
        .strip_prefix(r#""%dp0%\"#)?
        .strip_suffix("%*")?
        .trim_end()
        .strip_suffix('"')?;
    (!file.is_empty() && !file.contains(['%', '"', '^'])).then_some(NpmsTarget { file, by_node })
}

/// Why an argument with a line break is not handed to a batch file that is not
/// npm's launcher, and what the person can do instead (review F, PRD #2828).
pub(super) const BATCH_LINE_BREAK: &str = "an argument holds a line break, which a batch file that is not npm's launcher cannot be \
     given. Install the agent with npm, or pass the text without a line break";

/// Why an argument with a quote and a blank after it is not handed to such a
/// batch file (audit N1, PRD #2828).
pub(super) const BATCH_QUOTE_THEN_BLANK: &str = "an argument has a quote with a blank after it, which a batch file that is not npm's \
     launcher can hand on as more than one argument. Install the agent with npm, or pass the \
     text without quotes";

/// Whether `arg` has a `"` with a blank anywhere after it. A batch file hands
/// on its `%*` as it got it, and [`cmd_exe_batch_arg`] writes a quote inside
/// an argument as `""`. Microsoft's C runtime since 2008 reads that as a quote
/// and stays inside the quotes, but `CommandLineToArgvW` and older runtimes
/// leave the quotes there, so a blank after it ends the argument, and the text
/// after it could add a flag of its own (audit N1).
fn quote_then_blank(arg: &str) -> bool {
    arg.find('"')
        .is_some_and(|at| arg[at..].contains([' ', '\t']))
}

/// How `cmd.exe` is started so that the batch file `program` hands on `args` as
/// they are, or why it cannot be: the rule of
/// [`crate::platform::shell::cmd_exe_batch_arg`], and none of the arguments
/// that [`quote_then_blank`] finds.
pub(super) fn for_batch_file(program: &str, args: &[&str]) -> Result<CmdExeLine, &'static str> {
    /// `cmd.exe` takes lines of 8,191 characters, the batch file's own too, in
    /// which the arguments come after the path of what it starts.
    const MOST: usize = 8_191 - 600;
    let mut line = cmd_exe_path(program);
    for arg in args {
        if arg.contains(['\r', '\n']) {
            return Err(BATCH_LINE_BREAK);
        }
        if quote_then_blank(arg) {
            return Err(BATCH_QUOTE_THEN_BLANK);
        }
        line.push(' ');
        line.push_str(&cmd_exe_batch_arg(arg)?);
    }
    let line = cmd_exe_line(&line);
    if line
        .args
        .iter()
        .any(|arg| arg.encode_utf16().count() > MOST)
    {
        return Err(
            "the arguments are longer than a batch file can be given; put the text in a file \
             and have the agent read that",
        );
    }
    Ok(line)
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
                let same = with_added(&line(got), &[], kept, &[]);
                assert_eq!(text(&same), arguments);
            }
        }
    }

    #[test]
    fn additions_go_where_they_belong() {
        let got = line(r#"codex -c "a b" resume"#);
        let (first, second) = ([line("one"), line("t wo")], [line(r#"x="y""#)]);
        assert_eq!(
            text(&with_added(&got, &first, 2, &second)),
            r#""one" "t wo" -c "a b" "x=\"y\"" resume"#
        );
        let none = with_added(&line("codex"), &first, 0, &[]);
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
        for (argument, word) in [
            (r"plain", r#""plain""#),
            (r"", r#""""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            let word_of = quoted(&line(argument));
            assert_eq!(text(&word_of), word);
            assert_eq!(arguments(&word_of).len(), 1, "{word}");
        }
    }

    const NPMS_HEAD: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";

    /// Both launchers `cmd-shim` 8 writes, copied from its source.
    #[test]
    fn npms_launcher_says_what_it_starts() {
        let node = format!(
            "{NPMS_HEAD}\r\nIF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n) ELSE (\r\n  SET \"_prog=node\"\r\n  SET PATHEXT=%PATHEXT:;.JS;=;%\r\n)\r\n\r\nendLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n"
        );
        assert_eq!(
            npms_target(&node),
            Some(NpmsTarget {
                file: r"node_modules\@openai\codex\bin\codex.js",
                by_node: true
            })
        );
        let program = format!("{NPMS_HEAD}\"%dp0%\\node_modules\\a b\\claude.exe\"   %*\r\n");
        assert_eq!(
            npms_target(&program),
            Some(NpmsTarget {
                file: r"node_modules\a b\claude.exe",
                by_node: false
            })
        );
        for other in [
            node.replace("CALL :find_dp0\r\n", "CALL :find_dp0\r\n@SET A=b\r\n"),
            node.replace("\"%_prog%\"  ", "\"%_prog%\" --flag "),
            node.replace(r"bin\codex.js", r"bin\%X%.js"),
            node.replace("%*", "--also %*"),
            format!("{node}echo more\r\n"),
            "@codex-real.exe %*\r\n".into(),
            String::new(),
        ] {
            assert_eq!(npms_target(&other), None, "{other}");
        }
    }

    #[test]
    fn a_batch_files_line_is_refused_when_it_cannot_be_handed_on() {
        let batch = r"C:\100% & more\claude.cmd";
        assert!(for_batch_file(batch, &["a&calc", r#"say "hi"&calc"#, "a b\"c"]).is_ok());
        assert_eq!(for_batch_file(batch, &["one\ntwo"]), Err(BATCH_LINE_BREAK));
        assert_eq!(for_batch_file(batch, &["one\rtwo"]), Err(BATCH_LINE_BREAK));
        // Audit N1: what `CommandLineToArgvW` would split after the quote.
        for split in [
            r#"x" --flag "y"#,
            r#"x"y --flag z"#,
            "x\"\t--flag",
            r#"explain "a & b""#,
        ] {
            assert_eq!(
                for_batch_file(batch, &["first", split]),
                Err(BATCH_QUOTE_THEN_BLANK),
                "{split:?}"
            );
        }
        assert!(for_batch_file(batch, &[&"a".repeat(7_000)]).is_ok());
        let long = for_batch_file(batch, &[&"a".repeat(8_000)]).unwrap_err();
        assert!(long.contains("longer"), "{long}");
    }
}
