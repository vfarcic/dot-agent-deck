//! PRD #2662 M9f: which files of a repository a role's command hands to the
//! agent it starts: the value of an option (`--settings ci/claude.json`) or
//! of a variable (`OPENCODE_CONFIG=ci/opencode.json`).
//!
//! A command is split as the shell that runs it splits it. A value only that
//! shell can work out could name any file, so such a command is refused, as is
//! one with a path that leaves the repository. A script the command runs is
//! not read: scripts are not compared.

use std::collections::BTreeSet;
use std::iter::Peekable;
use std::str::Chars;

use crate::agent_link::frame::{is_in, path_inside};

/// Options that let an agent work in a folder. It takes nothing from there
/// that the deck does not find in any folder anyway, but a path given beside
/// one can be read from it.
const FOLDER_OPTIONS: &[&str] = &["--add-dir", "--cd", "-C", "--dir"];

const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh"];

/// Programs that start no other one, so what they are given reaches no agent.
const STARTS_NOTHING: &[&str] = &[
    "[", "cat", "curl", "echo", "exit", "grep", "head", "mkdir", "printf", "read", "rm", "sleep",
    "stty", "tail", "test", "tr", "wc",
];

/// Words a command can follow.
const BEFORE_A_COMMAND: &[&str] = &[
    "!", "{", "do", "elif", "else", "if", "then", "until", "while",
];

/// How many commands inside one another are read.
const MAX_DEPTH: usize = 4;

const NOT_CLOSED: &str = "has a quote or a bracket that is never closed";
const ONLY_THE_SHELL_KNOWS: &str = "gives an option, a variable or cd a value only a shell can \
     work out, so the deck cannot tell which file it names. Write the path out, or put the value \
     in single quotes when it is not one";
const OUTSIDE: &str = "names a path outside the repository's own folder, which the deck cannot \
     compare. Write it from the folder the agent starts in, and keep it inside the repository";
const TOO_DEEP: &str = "holds too many commands inside one another for the deck to read. Move them \
     to a script in the repository";

/// The paths `command` names, read from `folder`, where it starts, and, when
/// they may not be all, what about the command keeps them from being known.
pub(super) fn paths_in(
    command: &str,
    folder: Option<&str>,
) -> (BTreeSet<String>, Result<(), &'static str>) {
    let mut scan = Scan {
        at: vec![folder.unwrap_or_default().to_string()],
        found: BTreeSet::new(),
    };
    let read = scan.command(command, true, 0);
    (scan.found, read)
}

struct Scan {
    /// The folders a path can be read from here.
    at: Vec<String>,
    found: BTreeSet<String>,
}

impl Scan {
    /// Read `line`. With `sure` it is one a shell runs, and what cannot be
    /// known of it is an error; otherwise it only may be.
    fn command(&mut self, line: &str, sure: bool, depth: usize) -> Result<(), &'static str> {
        let known = |known: bool, why| if known || !sure { Ok(()) } else { Err(why) };
        let Some(pieces) = pieces(line) else {
            return known(false, NOT_CLOSED);
        };
        let mut now = State::default();
        for piece in pieces {
            let (text, live) = match piece {
                Piece::Word { text, live } => (text, live),
                Piece::Redirect => {
                    now.redirected = true;
                    continue;
                }
                Piece::End => {
                    now = State::default();
                    continue;
                }
            };
            if std::mem::take(&mut now.redirected) {
                continue;
            }
            if std::mem::take(&mut now.script) {
                self.inner(&text, sure, depth)?;
                continue;
            }
            if !now.program {
                if BEFORE_A_COMMAND.contains(&text.as_str()) {
                    continue;
                }
                if live && is_assignment(&text) {
                    now.unknown = true;
                    continue;
                }
                now.program = !is_assignment(&text);
                let name = text.rsplit('/').next().unwrap_or_default();
                now.starts_nothing = STARTS_NOTHING.contains(&name);
                // A variable set for no command stays in the shell.
                known(
                    !(now.program && now.unknown) || now.starts_nothing,
                    ONLY_THE_SHELL_KNOWS,
                )?;
            }
            if now.starts_nothing {
                continue;
            }
            if now.cd {
                if text.starts_with('-') {
                    continue;
                }
                now.cd = false;
                known(!live, ONLY_THE_SHELL_KNOWS)?;
                let to: Vec<String> = self.inside(&text).collect();
                known(!to.is_empty(), OUTSIDE)?;
                self.at = to;
                continue;
            }
            // Text that may be a command of its own, for a program that runs
            // its argument. What of it cannot be known decides nothing.
            if text.contains([' ', '\t', '\n', '"', '\'']) {
                self.inner(&text, false, depth)?;
            }
            let name = text.rsplit('/').next().unwrap_or_default();
            now.shell |= SHELLS.contains(&name);
            let (option, value) = match text.split_once('=') {
                Some((name, value)) => (FOLDER_OPTIONS.contains(&name), value),
                None if text.starts_with('-') => {
                    now.script = now.shell && !text.starts_with("--") && text.ends_with('c');
                    now.options = true;
                    now.folder = FOLDER_OPTIONS.contains(&text.as_str());
                    continue;
                }
                None if now.options => (now.folder, text.as_str()),
                None => {
                    now.cd = text == "cd";
                    now.script = text == "eval";
                    continue;
                }
            };
            known(!live, ONLY_THE_SHELL_KNOWS)?;
            if live {
                continue;
            }
            let named: Vec<String> = self.inside(value).collect();
            if option {
                self.at.extend(named);
                continue;
            }
            let leaves = if value.starts_with('/') {
                is_in(value, crate::agent_host::DEFAULT_WORK)
            } else {
                named.len() < self.at.len()
            };
            known(!leaves, OUTSIDE)?;
            self.found
                .extend(named.into_iter().filter(|path| !path.is_empty()));
        }
        Ok(())
    }

    /// Read the command `text`, which changes folder for itself alone.
    fn inner(&mut self, text: &str, sure: bool, depth: usize) -> Result<(), &'static str> {
        if depth == MAX_DEPTH {
            return if sure { Err(TOO_DEEP) } else { Ok(()) };
        }
        let at = self.at.clone();
        let read = self.command(text, sure, depth + 1);
        self.at = at;
        read
    }

    /// `path` from each folder it can be read from, where that is inside the
    /// repository.
    fn inside(&self, path: &str) -> impl Iterator<Item = String> {
        self.at.iter().filter_map(move |at| path_inside(at, path))
    }
}

/// Whether `word`, before a program's name, sets a variable.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

/// Where in a simple command the scan is.
#[derive(Default)]
struct State {
    /// The program was named; before it come the variables set for it.
    program: bool,
    /// It is one of [`STARTS_NOTHING`].
    starts_nothing: bool,
    /// One of those variables has a value only a shell knows.
    unknown: bool,
    /// After an option, whose values the words that follow can be.
    options: bool,
    /// The option was one of [`FOLDER_OPTIONS`].
    folder: bool,
    /// A shell was named.
    shell: bool,
    /// The next word is a command.
    script: bool,
    /// The next word is a folder to go to.
    cd: bool,
    /// The next word is a file of the shell's own.
    redirected: bool,
}

/// A command line in the pieces the shell reads it in.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    /// `live` when the shell puts something else in its place.
    Word {
        text: String,
        live: bool,
    },
    /// The end of a simple command.
    End,
    Redirect,
}

#[derive(Default)]
struct Word {
    text: String,
    live: bool,
    bracket: bool,
}

/// `None` when a quote or a substitution never ends.
fn pieces(line: &str) -> Option<Vec<Piece>> {
    let mut chars = line.chars().peekable();
    let mut found = Vec::new();
    let mut word: Option<Word> = None;
    let end = |word: &mut Option<Word>, found: &mut Vec<Piece>| {
        if let Some(Word {
            text,
            live,
            bracket,
        }) = word.take()
        {
            // `opus[1m]` is a model's name; `ci/[ab].json` is a pattern.
            let live = live || (bracket && text.contains('/'));
            found.push(Piece::Word { text, live });
        }
    };
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' => end(&mut word, &mut found),
            '\n' | ';' | '|' | '(' | ')' => {
                end(&mut word, &mut found);
                found.push(Piece::End);
            }
            '&' if chars.peek() != Some(&'>') => {
                end(&mut word, &mut found);
                found.push(Piece::End);
            }
            '<' | '>' if chars.peek() == Some(&'(') => {
                let word = word.get_or_insert_default();
                word.live = true;
                word.text.push(c);
                chars.next();
                substitution(&mut chars, &mut word.text)?;
            }
            '<' | '>' | '&' => {
                end(&mut word, &mut found);
                while chars
                    .next_if(|c| matches!(c, '<' | '>' | '&' | '|'))
                    .is_some()
                {}
                found.push(Piece::Redirect);
            }
            '#' if word.is_none() => while chars.next_if(|c| *c != '\n').is_some() {},
            '\\' => match chars.next() {
                Some('\n') => {}
                c => word.get_or_insert_default().text.push(c.unwrap_or('\\')),
            },
            '\'' => {
                let word = word.get_or_insert_default();
                until(&mut chars, '\'', &mut word.text)?;
            }
            '"' => quoted(&mut chars, word.get_or_insert_default())?,
            '$' | '`' => expansion(c, &mut chars, word.get_or_insert_default())?,
            c => {
                let word = word.get_or_insert_default();
                word.live |= matches!(c, '*' | '?' | '{');
                word.bracket |= c == '[';
                word.text.push(c);
            }
        }
    }
    end(&mut word, &mut found);
    Some(found)
}

/// Everything up to `close`, as it stands.
fn until(chars: &mut Peekable<Chars<'_>>, close: char, text: &mut String) -> Option<()> {
    loop {
        match chars.next()? {
            c if c == close => return Some(()),
            c => text.push(c),
        }
    }
}

/// The rest of a double-quoted part.
fn quoted(chars: &mut Peekable<Chars<'_>>, word: &mut Word) -> Option<()> {
    loop {
        match chars.next()? {
            '"' => return Some(()),
            '\\' => match chars.next()? {
                '\n' => {}
                c @ ('$' | '`' | '"' | '\\') => word.text.push(c),
                c => word.text.extend(['\\', c]),
            },
            c @ ('$' | '`') => expansion(c, chars, word)?,
            c => word.text.push(c),
        }
    }
}

/// What `$` or a backtick starts, kept in `word` as it is written.
fn expansion(c: char, chars: &mut Peekable<Chars<'_>>, word: &mut Word) -> Option<()> {
    word.text.push(c);
    if c == '`' {
        word.live = true;
        until(chars, '`', &mut word.text)?;
        word.text.push('`');
        return Some(());
    }
    let next = chars.peek().copied();
    word.live |= next.is_some_and(|c| c.is_ascii_alphanumeric() || "_{(@*#?-$!'\"".contains(c));
    if next == Some('(') {
        chars.next();
        substitution(chars, &mut word.text)?;
    }
    Some(())
}

/// The rest of `$(…)` or `<(…)`, whose bracket was taken.
fn substitution(chars: &mut Peekable<Chars<'_>>, text: &mut String) -> Option<()> {
    text.push('(');
    let mut depth = 1;
    while depth > 0 {
        let c = chars.next()?;
        text.push(c);
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '\\' => text.push(chars.next()?),
            '\'' => {
                until(chars, '\'', text)?;
                text.push('\'');
            }
            '"' => loop {
                let c = chars.next()?;
                text.push(c);
                match c {
                    '"' => break,
                    '\\' => text.push(chars.next()?),
                    '$' if chars.next_if_eq(&'(').is_some() => substitution(chars, text)?,
                    _ => {}
                }
            },
            _ => {}
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn named(command: &str, folder: Option<&str>) -> Vec<String> {
        let (found, read) = paths_in(command, folder);
        assert_eq!(read, Ok(()), "{command}");
        found.into_iter().collect()
    }

    /// Scenario: A command hands its agent a settings file, an MCP file, a plugin folder or a configuration variable from the repository: plainly, with `=`, after `cd`, inside `sh -c`, beside a redirection, and under a name with spaces in it. Each named path is found as the shell passes it. A script the command runs, a folder it may only work in, and a path of the sandbox's own are not.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_a_path_is_read_as_the_shell_passes_it() {
        for (command, folder, paths) in [
            ("claude --settings ci/s.json", None, &["ci/s.json"][..]),
            ("claude --settings=ci/s.json", None, &["ci/s.json"]),
            (
                "claude --mcp-config a.json b.json",
                None,
                &["a.json", "b.json"],
            ),
            (
                "claude --mcp-config a.json 2>/dev/null b.json",
                None,
                &["2", "a.json", "b.json"],
            ),
            ("claude --plugin-dir ./plug/", None, &["plug"]),
            (
                "claude --settings s.json",
                Some("packages/app"),
                &["packages/app/s.json"],
            ),
            ("cd ci && claude --settings ../s.json", None, &["s.json"]),
            ("cd ci&&claude --settings s.json", None, &["ci/s.json"]),
            ("claude --settings s.json;echo", None, &["s.json"]),
            (
                "sh -c 'cd ci; claude --settings s.json'; pi --x y",
                None,
                &["ci/s.json", "y"],
            ),
            ("OPENCODE_CONFIG=ci/o.json opencode", None, &["ci/o.json"]),
            ("codex --cd ci -c x=y.md", None, &["ci/y.md", "y.md"]),
            (r#"claude --settings "a b/s.json""#, None, &["a b/s.json"]),
            (r"claude --settings a\ b.json", None, &["a b.json"]),
            (
                r#"bash -lc "claude --settings 'a b.json'""#,
                None,
                &["a b.json"],
            ),
            ("claude --model opus[1m]", None, &["opus[1m]"]),
            ("claude --prompt 'costs $5?'", None, &["costs $5?"]),
            ("bash scripts/start.sh", None, &[]),
            ("claude --add-dir ../other --add-dir docs", None, &[]),
            ("claude --settings /etc/s.json", None, &[]),
            ("claude # --settings s.json", None, &[]),
            (r#"printf %s "$(git log "a b")"; eval "$line""#, None, &[]),
            // Nothing of these reaches an agent.
            (
                r#"n=$(wc -l x); f="$HOME/f"; if test ! -f "$f"; then curl -H "k: $K" u; fi; pi"#,
                None,
                &[],
            ),
        ] {
            assert_eq!(named(command, folder), paths, "{command}");
        }
        // A program the deck does not know runs its argument: both readings.
        assert!(named("run 'claude --settings s.json'", None).contains(&"s.json".into()));
    }

    /// Scenario: A command gives an option, a variable or `cd` a value from a variable, a substitution or a pattern, names a path that leaves the repository or comes back into it from outside, or has a quote that never ends. Each is refused with what to do about it.
    #[spec("substrate/trust/003")]
    #[test]
    fn trust_003_a_path_the_deck_cannot_know_is_refused() {
        for (command, why) in [
            ("claude --settings $PWD/ci/s.json", ONLY_THE_SHELL_KNOWS),
            (r#"claude --settings "$(ls ci/*)""#, ONLY_THE_SHELL_KNOWS),
            ("claude --settings `ls ci`", ONLY_THE_SHELL_KNOWS),
            ("claude --settings <(cat ci/s.json)", ONLY_THE_SHELL_KNOWS),
            ("claude --settings ci/*.json", ONLY_THE_SHELL_KNOWS),
            ("claude --settings ci/[st].json", ONLY_THE_SHELL_KNOWS),
            ("claude --mcp-config {a,b}.json", ONLY_THE_SHELL_KNOWS),
            ("OPENCODE_CONFIG=$X opencode", ONLY_THE_SHELL_KNOWS),
            ("A=$X B=y opencode", ONLY_THE_SHELL_KNOWS),
            ("export OPENCODE_CONFIG=$X; opencode", ONLY_THE_SHELL_KNOWS),
            ("X=$Y; claude --settings $X", ONLY_THE_SHELL_KNOWS),
            (
                "while true; do claude --settings $X; done",
                ONLY_THE_SHELL_KNOWS,
            ),
            ("cd $X && claude", ONLY_THE_SHELL_KNOWS),
            ("sh -c 'claude --settings $0' s.json", ONLY_THE_SHELL_KNOWS),
            ("eval 'claude --settings $X'", ONLY_THE_SHELL_KNOWS),
            ("cd .. && claude", OUTSIDE),
            ("claude --settings ../widgets/s.json", OUTSIDE),
            ("claude --settings /deck/work/widgets/s.json", OUTSIDE),
            ("claude --settings 'ci/s.json", NOT_CLOSED),
        ] {
            assert_eq!(paths_in(command, None).1, Err(why), "{command}");
        }
    }
}
