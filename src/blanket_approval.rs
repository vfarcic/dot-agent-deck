//! The options with which an agent's CLI runs commands without asking: the
//! ones the agent that sets up a deck in a cluster is not started with.
//!
//! That agent holds the user's kubeconfig, and its brief has it ask before
//! every command that writes. A start whose command carries one of these
//! options is refused, naming the option, rather than started with the option
//! quietly removed: the command is the user's, and they decide what to start
//! instead. The daemon refuses the start; a client may ask first, to grey its
//! Start button.
//!
//! The command is read only when its words can be told from its text: one
//! simple command, with no variable, substitution, pattern, redirection or
//! second command (`;`, `&&`, `|`, `&`, a newline) outside single quotes. Any
//! other command is refused as one DOT Deck cannot read, and the person is
//! asked for one plain agent command. On Windows, where such a command runs
//! through cmd, `%`, `!`, `^` and `'` make it unreadable too.
//!
//! Within that one command the program is found once: its first word, or the
//! word after a launcher this module knows ([`launcher_end`]) and that
//! launcher's own options, or a shell's `-c` script, read the same way. Only
//! that program's options are read, in the spellings this module lists
//! (`--opt value`, `--opt=value`, and for Codex `-avalue`), skipping the
//! value of each option this module knows takes one, up to a `--` after which
//! the agent reads text; a word naming an agent anywhere else is data. A
//! program, or launcher, that is no agent the deck knows is refused
//! ([`UNPLACED`], with a sentence of its own) once any option is given to it,
//! and left alone when none is.
//!
//! Each agent's list comes from its `--help`, read on 2026-12-20 (Claude Code,
//! Codex 0.169, OpenCode, Devin, Antigravity 1.5.21). Pi asks before nothing,
//! so it has no such option to leave out; the user docs say so. What is not
//! read: what a launcher adds out of sight (`devbox run claude-yolo`, a shell
//! alias or function, a script file a shell runs), and an agent's own
//! settings or profile files.
//!
//! The option is named by a fixed spelling, never as it was typed, so a
//! refusal does not repeat a value that holds a key or control characters.

use crate::event::{AgentType, is_env_assignment, is_shell_command_flag};

/// How many shell `-c` scripts deep a command is read. A deeper one is
/// refused as unreadable.
const DEPTH: usize = 8;

/// What a command is refused as when the words it runs cannot be told from
/// its text: more than one command, or words the shell fills in. [`refusal`]
/// gives it its own sentence.
pub(crate) const UNREADABLE: &str = "a command DOT Deck cannot read as one plain agent command";

/// What a command is refused as when its words can be told but what they
/// start cannot: an option given to a program or launcher this module does
/// not know, a shell that runs a file, or launchers or shell scripts nested
/// past what is followed. [`refusal`] gives it its own sentence.
pub(crate) const UNPLACED: &str = "an option of a program or launcher DOT Deck cannot read";

/// The variable Devin reads its permission mode from.
const DEVIN_MODE: &str = "DEVIN_PERMISSION_MODE";

/// How many launchers in front of the program are followed.
const LAUNCHERS: usize = 16;

/// The option in `command` that would let its agent run commands without
/// asking, by its usual spelling, or [`UNREADABLE`] or [`UNPLACED`], or none.
pub fn blanket_approval(command: &str) -> Option<&'static str> {
    scan(command, DEPTH, cfg!(windows)).refused()
}

/// [`blanket_approval`] for a start: its command, then the environment the
/// agent gets, `env` given with the start over what it inherits from the
/// deck, where Devin reads its mode as well.
pub fn in_start(command: &str, env: &[(String, String)]) -> Option<&'static str> {
    in_start_for(command, env, cfg!(windows))
}

/// [`in_start`], reading `command` as Windows' cmd would when `windows`.
/// The environment is read for the program the command was read to run,
/// behind whatever launchers it names.
fn in_start_for(command: &str, env: &[(String, String)], windows: bool) -> Option<&'static str> {
    match scan(command, DEPTH, windows) {
        Reading::Refused(option) => Some(option),
        Reading::Runs(Some(AgentType::Devin)) => {
            let mode = env
                .iter()
                .rev()
                .find(|(key, _)| key == DEVIN_MODE)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var(DEVIN_MODE).ok())?;
            devin_mode(&mode)
        }
        Reading::Runs(_) => None,
    }
}

/// What a command was read as: refused, naming why, or running a program,
/// the agent it is when the deck knows it.
#[derive(Debug, PartialEq)]
enum Reading {
    Refused(&'static str),
    Runs(Option<AgentType>),
}

impl Reading {
    fn refused(self) -> Option<&'static str> {
        match self {
            Reading::Refused(option) => Some(option),
            Reading::Runs(_) => None,
        }
    }
}

/// The words a refused start of the setup agent says.
pub fn refusal(option: &str) -> String {
    if option == UNREADABLE {
        return "the agent that sets up a deck in a cluster is started only from a command DOT Deck can read: this one runs more than one command, or the shell fills in some of its words (a variable, a substitution, a pattern or a redirection), so DOT Deck cannot tell what it runs; start it with one plain agent command".into();
    }
    if option == UNPLACED {
        return "the agent that sets up a deck in a cluster is started only from a command DOT Deck can read: this one gives options to a program DOT Deck does not know, or uses a launcher or a shell in a way DOT Deck does not read (an option or a subcommand it does not know, a script, or more of them nested than it follows), so DOT Deck cannot tell whether it lets the agent run commands without asking; start the agent directly, or through a launcher DOT Deck knows".into();
    }
    format!(
        "the agent that sets up a deck in a cluster is not started with an option that lets it run commands without asking: start it with a command without {option}"
    )
}

/// The file name a token runs: its last path component, by `/` or by
/// Windows' `\`, without a Windows program suffix (`.exe`, `.cmd`, `.bat`).
fn basename(token: &str) -> &str {
    let name = token.rsplit(['/', '\\']).next().unwrap_or(token);
    for suffix in [".exe", ".cmd", ".bat"] {
        // None when the split falls inside a character, so no suffix there.
        if let Some((stem, end)) = name
            .len()
            .checked_sub(suffix.len())
            .and_then(|at| name.split_at_checked(at))
            && !stem.is_empty()
            && end.eq_ignore_ascii_case(suffix)
        {
            return stem;
        }
    }
    name
}

fn is_shell(token: &str) -> bool {
    matches!(
        basename(token),
        "sh" | "bash" | "zsh" | "dash" | "ksh" | "ash"
    )
}

/// The words a POSIX shell makes of `command`, when they can be told from
/// its text: one simple command with no expansion the shell fills in. Quotes
/// and backslashes are removed as the shell removes them; anything else
/// (a second command, a redirection, a subshell, a variable, a command
/// substitution, a pattern, brace expansion, an unclosed quote) is none.
///
/// For Windows' cmd when `windows`: it expands `%VAR%` and
/// `!VAR!`, escapes with `^`, and takes no `'` as a quote, so any of those
/// makes the command unreadable. A `\` is a path's separator there, kept as
/// written, except that inside double quotes `\"` puts a `"` in the word.
fn words_for(command: &str, windows: bool) -> Option<Vec<String>> {
    if windows && command.contains(['%', '!', '^', '\'']) {
        return None;
    }
    let expands = |next: Option<&char>| {
        next.is_some_and(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '_' | '{' | '(' | '@' | '*' | '#' | '?' | '$' | '!' | '-' | '\'' | '"'
                )
        })
    };
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut chars = command.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                started = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' if windows => {
                            if chars.peek() == Some(&'"') {
                                chars.next();
                                word.push('"');
                            } else {
                                word.push('\\');
                            }
                        }
                        '\\' => match chars.next()? {
                            c @ ('$' | '`' | '"' | '\\') => word.push(c),
                            '\n' => {}
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        '`' => return None,
                        '$' if expands(chars.peek()) => return None,
                        c => word.push(c),
                    }
                }
            }
            '\\' if windows => {
                word.push('\\');
                started = true;
            }
            // A backslash-newline joins lines and is no part of a word.
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(c) => {
                    word.push(c);
                    started = true;
                }
                None => {
                    word.push('\\');
                    started = true;
                }
            },
            ' ' | '\t' => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            // A comment runs to the end of its line; a line after it is a
            // second command.
            '#' if !started => {
                if chars.any(|c| c == '\n') {
                    return None;
                }
            }
            ';' | '&' | '|' | '<' | '>' | '(' | ')' | '`' | '\n' | '*' | '?' | '[' | '{' => {
                return None;
            }
            '$' if expands(chars.peek()) => return None,
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    Some(words)
}

/// One command's text: its words, then what they start, read as Windows'
/// cmd would when `windows`.
fn scan(command: &str, depth: usize, windows: bool) -> Reading {
    if depth == 0 {
        return Reading::Refused(UNPLACED);
    }
    match words_for(command, windows) {
        Some(words) => read(&words, depth, windows),
        None => Reading::Refused(UNREADABLE),
    }
}

/// One command's words: leading `NAME=value` assignments, launchers this
/// module knows with their own options, then the program, whose options are
/// read. A shell given `-c` runs its script, read as a command of its own.
fn read(words: &[String], depth: usize, windows: bool) -> Reading {
    let mut assignments: Vec<&str> = Vec::new();
    let mut at = 0;
    for _ in 0..LAUNCHERS {
        while let Some(word) = words.get(at).filter(|word| is_env_assignment(word)) {
            assignments.push(word);
            at += 1;
        }
        // Nothing left to run: nothing to read.
        let Some(word) = words.get(at) else {
            return Reading::Runs(None);
        };
        let rest = &words[at + 1..];
        if let Some(agent) = agent_named(word) {
            if agent == AgentType::Devin
                && let Some(found) = assignments
                    .iter()
                    .filter_map(|word| word.strip_prefix(DEVIN_MODE)?.strip_prefix('='))
                    .find_map(devin_mode)
            {
                return Reading::Refused(found);
            }
            return match options(&agent, rest) {
                Some(option) => Reading::Refused(option),
                None => Reading::Runs(Some(agent)),
            };
        }
        if is_shell(word) {
            return match shell_script(rest) {
                Ok(Some(script)) => scan(script, depth - 1, windows),
                // A shell given nothing: an interactive shell, with no
                // option to read.
                Ok(None) if rest.is_empty() => Reading::Runs(None),
                // A shell that runs a file, or given an option this module
                // does not know: not readable here.
                _ => Reading::Refused(UNPLACED),
            };
        }
        match launcher_end(basename(word), rest) {
            Some(Some(next)) => at += 1 + next,
            Some(None) => return Reading::Refused(UNPLACED),
            // No launcher or agent the deck knows: what its options do cannot
            // be read, so it is refused once it is given one.
            None => {
                let given_one = rest
                    .iter()
                    .any(|word| word.starts_with('-') && word.len() > 1);
                return if given_one {
                    Reading::Refused(UNPLACED)
                } else {
                    Reading::Runs(None)
                };
            }
        }
    }
    Reading::Refused(UNPLACED)
}

/// The agent `word` runs, by its file name, without a package version
/// (`opencode-ai@latest`).
fn agent_named(word: &str) -> Option<AgentType> {
    let name = basename(word);
    let name = match name.rsplit_once('@') {
        Some((package, _)) if !package.is_empty() => package,
        _ => name,
    };
    crate::agent_registry::detect_from_basename(name)
        .or((name == "opencode-ai").then_some(AgentType::OpenCode))
}

/// The script a shell's `args` run with `-c`: the first word after the
/// shell's options (`-o`/`-O`, `--rcfile` and `--init-file` take the next
/// word), `Ok(None)` without `-c`, and `Err` for an option of a POSIX shell's
/// this module does not list.
fn shell_script(args: &[String]) -> Result<Option<&String>, ()> {
    // Single-letter options of sh and bash, given with `-` or `+`, alone or
    // together (`-lc`, `-ex`).
    const LETTERS: &str = "abcefhiklmnoprstuvxBCEHOPT";
    const LONG: [&str; 14] = [
        "--login",
        "--norc",
        "--noprofile",
        "--posix",
        "--noediting",
        "--restricted",
        "--verbose",
        "--debugger",
        "--dump-strings",
        "--dump-po-strings",
        "--pretty-print",
        "--rcfile",
        "--init-file",
        "--protected",
    ];
    let mut j = 0;
    let mut runs_script = false;
    while let Some(arg) = args.get(j) {
        if arg == "--" || arg == "-" {
            j += 1;
            break;
        }
        let is_option = (arg.starts_with('-') || arg.starts_with('+')) && arg.len() > 1;
        if !is_option {
            break;
        }
        let takes_value = if arg.starts_with("--") {
            if !LONG.contains(&arg.as_str()) {
                return Err(());
            }
            matches!(arg.as_str(), "--rcfile" | "--init-file")
        } else {
            if !arg[1..].chars().all(|c| LETTERS.contains(c)) {
                return Err(());
            }
            arg.contains(['o', 'O'])
        };
        runs_script |= is_shell_command_flag(arg);
        j += if takes_value { 2 } else { 1 };
    }
    Ok(runs_script.then(|| args.get(j)).flatten())
}

/// For a launcher this module knows, where in `args` (the words after it)
/// the program it runs starts: `Some(Some(index))`. `Some(None)` for a known
/// launcher used in a way whose program cannot be told: an option of its
/// that this module does not list (`env -S` among them), or `devbox`
/// without `run`. `None` for a word that is no launcher this module knows.
fn launcher_end(launcher: &str, args: &[String]) -> Option<Option<usize>> {
    // The launcher's options from `from`: each one of `takes` (taking the
    // next word, or its value after `=` or, for a short one, joined to it)
    // or of `flags`, up to its first word that is not an option, or past a
    // `--`. Any other option is one whose effect is not known: none.
    let options = |from: usize, takes: &[&str], flags: &[&str]| -> Option<usize> {
        let mut j = from;
        while let Some(arg) = args.get(j) {
            if arg == "--" {
                return Some(j + 1);
            }
            if !arg.starts_with('-') || arg.len() == 1 {
                break;
            }
            let (option, inline) = match arg.split_once('=') {
                Some((option, _)) if option.starts_with("--") => (option, true),
                _ => (arg.as_str(), false),
            };
            let joined = !arg.starts_with("--")
                && takes.iter().any(|t| {
                    t.len() == 2 && !t.starts_with("--") && arg.len() > 2 && arg.starts_with(t)
                });
            j += if flags.contains(&option) || joined || (inline && takes.contains(&option)) {
                1
            } else if takes.contains(&option) {
                2
            } else {
                return None;
            };
        }
        Some(j)
    };
    let end = match launcher {
        "sudo" => options(
            0,
            &[
                "-u",
                "-g",
                "-h",
                "-p",
                "-C",
                "-D",
                "-R",
                "-T",
                "-U",
                "-r",
                "-t",
                "--user",
                "--group",
                "--host",
                "--prompt",
                "--close-from",
                "--chdir",
                "--chroot",
                "--command-timeout",
                "--other-user",
                "--role",
                "--type",
            ],
            &[
                "-A",
                "-b",
                "-E",
                "-H",
                "-n",
                "-P",
                "-S",
                "--askpass",
                "--background",
                "--preserve-env",
                "--set-home",
                "--non-interactive",
                "--preserve-groups",
                "--stdin",
            ],
        ),
        "env" => options(
            0,
            &["-u", "--unset", "-C", "--chdir"],
            &[
                "-i",
                "--ignore-environment",
                "-0",
                "--null",
                "-v",
                "--debug",
            ],
        ),
        "nice" => options(0, &["-n", "--adjustment"], &[]),
        "nohup" => options(0, &[], &[]),
        "command" => options(0, &[], &["-p"]),
        "time" => options(
            0,
            &["-f", "--format", "-o", "--output"],
            &["-p", "-v", "--verbose"],
        ),
        "exec" => options(0, &["-a"], &["-c", "-l"]),
        "devbox" => match args.first().map(String::as_str) {
            Some("run") => options(
                1,
                &[
                    "-c",
                    "--config",
                    "-e",
                    "--env",
                    "--env-file",
                    "--environment",
                ],
                &["--pure", "-q", "--quiet"],
            ),
            _ => None,
        },
        "npx" | "bunx" | "pnpx" => options(
            0,
            &["-p", "--package"],
            &["-y", "--yes", "--no", "-q", "--quiet"],
        ),
        "pnpm" | "yarn" => match args.first().map(String::as_str) {
            Some("dlx") => options(1, &["-p", "--package"], &["--silent"]),
            _ => None,
        },
        _ => return None,
    };
    Some(end)
}

/// The `--dangerously-…` family, refused as an option of any agent.
fn dangerously(option: &str) -> Option<&'static str> {
    match option {
        "--dangerously-skip-permissions" => Some("--dangerously-skip-permissions"),
        "--allow-dangerously-skip-permissions" => Some("--allow-dangerously-skip-permissions"),
        "--dangerously-bypass-approvals-and-sandbox" => {
            Some("--dangerously-bypass-approvals-and-sandbox")
        }
        _ if option.starts_with("--dangerously-") => Some("an option starting with --dangerously-"),
        _ => None,
    }
}

fn devin_mode(mode: &str) -> Option<&'static str> {
    match mode.trim() {
        "dangerous" => Some("DEVIN_PERMISSION_MODE=dangerous"),
        "smart" => Some("DEVIN_PERMISSION_MODE=smart"),
        _ => None,
    }
}

/// A value without the whitespace and quotes a shell word may keep in it.
fn bare(value: &str) -> String {
    value
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '"' | '\''))
        .collect()
}

/// How many words after it an option of `agent` takes as its value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    One,
    /// One, then every word up to the next option.
    Many,
}

/// The options this module knows take a value, from each agent's `--help`.
/// One it does not list is read as taking none, so its value is read as a
/// word of its own: a value spelt like a refused option then refuses the
/// start, and a value of `--` ends the options read.
fn takes(agent: &AgentType, option: &str) -> Takes {
    match agent {
        AgentType::ClaudeCode => match option {
            "--model"
            | "--fallback-model"
            | "--system-prompt"
            | "--system-prompt-file"
            | "--append-system-prompt"
            | "--append-system-prompt-file"
            | "--permission-mode"
            | "--settings"
            | "--setting-sources"
            | "--session-id"
            | "--output-format"
            | "--input-format"
            | "--permission-prompt-tool"
            | "--agents"
            | "--agent" => Takes::One,
            "--allowedTools" | "--allowed-tools" | "--disallowedTools" | "--disallowed-tools"
            | "--add-dir" | "--mcp-config" => Takes::Many,
            _ => Takes::Nothing,
        },
        AgentType::Codex => match option {
            "-m" | "--model" | "-p" | "--profile" | "-s" | "--sandbox" | "-a"
            | "--ask-for-approval" | "-c" | "--config" | "-C" | "--cd" | "--add-dir"
            | "--local-provider" => Takes::One,
            "-i" | "--image" => Takes::Many,
            _ => Takes::Nothing,
        },
        AgentType::OpenCode => match option {
            "-m" | "--model" => Takes::One,
            _ => Takes::Nothing,
        },
        AgentType::Devin => match option {
            "--permission-mode" | "--model" => Takes::One,
            _ => Takes::Nothing,
        },
        AgentType::Antigravity => match option {
            "--mode" | "--model" => Takes::One,
            _ => Takes::Nothing,
        },
        _ => Takes::Nothing,
    }
}

/// `agent`'s options in `args`, the words after its program, up to a `--`.
/// The value of each option [`takes`] lists is skipped.
/// Claude Code's CLI takes the next word as a value whatever it starts with;
/// the others' are read as taking no word that starts with a dash, so such a
/// word is read as an option.
fn options(agent: &AgentType, args: &[String]) -> Option<&'static str> {
    let mut i = 0;
    while let Some(token) = args.get(i) {
        i += 1;
        if token == "--" {
            break;
        }
        if !token.starts_with('-') || token == "-" {
            continue;
        }
        let (option, inline) = match token.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (token.as_str(), None),
        };
        if let Some(found) =
            dangerously(option).or_else(|| rule(agent, token, option, inline, &args[i..]))
        {
            return Some(found);
        }
        if inline.is_some() {
            continue;
        }
        let any_word = *agent == AgentType::ClaudeCode;
        let is_value = |word: &String| any_word || !word.starts_with('-');
        match takes(agent, option) {
            Takes::Nothing => {}
            Takes::One => i += usize::from(args.get(i).is_some_and(is_value)),
            Takes::Many => {
                i += usize::from(args.get(i).is_some_and(is_value));
                while args.get(i).is_some_and(|word| !word.starts_with('-')) {
                    i += 1;
                }
            }
        }
    }
    None
}

/// Whether one option of `agent`, `token` as typed, is one that runs
/// commands without asking; `rest` are the words after it.
fn rule(
    agent: &AgentType,
    token: &str,
    option: &str,
    inline: Option<&str>,
    rest: &[String],
) -> Option<&'static str> {
    let value = || inline.or(rest.first().map(String::as_str)).map(bare);
    match agent {
        AgentType::ClaudeCode => match option {
            "--permission-mode" => match value().as_deref() {
                Some("bypassPermissions") => Some("--permission-mode bypassPermissions"),
                Some("auto") => Some("--permission-mode auto"),
                _ => None,
            },
            "--allowedTools" | "--allowed-tools" => {
                // Variadic: the tools are the value, or every word up to the
                // next option.
                let words: Vec<&str> = match inline {
                    Some(value) => vec![value],
                    None => rest
                        .iter()
                        .take_while(|word| !word.starts_with('-'))
                        .map(String::as_str)
                        .collect(),
                };
                words
                    .iter()
                    .flat_map(|word| word.split([',', ' ']))
                    .any(unrestricted_bash)
                    .then_some("--allowedTools Bash")
            }
            _ => None,
        },
        AgentType::Codex => {
            // Clap reads a short option's value joined to it: `-anever`.
            let joined = |short: &str| {
                token
                    .strip_prefix(short)
                    .filter(|rest| !rest.is_empty() && !token.starts_with("--"))
                    .map(|rest| bare(rest.strip_prefix('=').unwrap_or(rest)))
            };
            let approval = match option {
                "-a" | "--ask-for-approval" => value(),
                _ => joined("-a"),
            };
            let config = match option {
                "-c" | "--config" => value(),
                _ => joined("-c"),
            };
            match option {
                "--yolo" => Some("--yolo"),
                "--full-auto" => Some("--full-auto"),
                "--approve-for-me" => Some("--approve-for-me"),
                _ if approval.as_deref() == Some("never") => Some("--ask-for-approval never"),
                _ if config.as_deref() == Some("approval_policy=never") => {
                    Some("-c approval_policy=never")
                }
                _ => None,
            }
        }
        AgentType::OpenCode => (option == "--auto"
            && !matches!(inline.map(bare).as_deref(), Some("false")))
        .then_some("--auto"),
        AgentType::Devin => match (option, value().as_deref()) {
            ("--permission-mode", Some("dangerous")) => Some("--permission-mode dangerous"),
            ("--permission-mode", Some("smart")) => Some("--permission-mode smart"),
            _ => None,
        },
        AgentType::Antigravity => {
            (option == "--mode" && value().as_deref() == Some("auto")).then_some("--mode auto")
        }
        _ => None,
    }
}

/// A Claude Code tool rule that allows every Bash command: `Bash`, or a
/// pattern that matches any command.
fn unrestricted_bash(rule: &str) -> bool {
    matches!(
        rule.trim().to_ascii_lowercase().as_str(),
        "bash" | "bash(*)" | "bash(:*)" | "bash(*:*)" | "bash()"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_registry::ALL;

    // The commands below are POSIX shell text, read as a POSIX shell reads
    // them on every platform the tests run on; cmd's reading, which a
    // Windows build uses, has tests of its own that ask for it.
    fn blanket_approval(command: &str) -> Option<&'static str> {
        scan(command, DEPTH, false).refused()
    }

    fn in_start(command: &str, env: &[(String, String)]) -> Option<&'static str> {
        in_start_for(command, env, false)
    }

    /// The setup agent's picker offers each agent with a command: its own
    /// default, which carries no such option.
    #[test]
    fn the_command_the_picker_offers_for_each_agent_carries_no_blanket_approval() {
        let offered: Vec<&str> = ALL.iter().filter_map(|spec| spec.default_command).collect();
        assert!(offered.len() >= 6, "{offered:?}");
        for command in offered {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// Each agent the picker offers, with each of its CLI's options that runs
    /// commands without asking that this module reads: each is found and
    /// named.
    #[test]
    fn each_agent_s_blanket_approval_options_are_found() {
        for (command, option) in [
            (
                "claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "claude --allow-dangerously-skip-permissions",
                "--allow-dangerously-skip-permissions",
            ),
            (
                "claude --permission-mode bypassPermissions",
                "--permission-mode bypassPermissions",
            ),
            ("claude --permission-mode=auto", "--permission-mode auto"),
            (
                "codex --dangerously-bypass-approvals-and-sandbox",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
            ("codex --yolo", "--yolo"),
            ("codex --full-auto", "--full-auto"),
            ("codex --approve-for-me", "--approve-for-me"),
            ("codex -a never", "--ask-for-approval never"),
            ("codex --ask-for-approval=never", "--ask-for-approval never"),
            (
                "codex -c approval_policy=\"never\"",
                "-c approval_policy=never",
            ),
            ("opencode --auto", "--auto"),
            (
                "devin --permission-mode dangerous",
                "--permission-mode dangerous",
            ),
            ("devin --permission-mode smart", "--permission-mode smart"),
            (
                "agy --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            ("agy --mode auto", "--mode auto"),
            (
                "devbox run claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            ("env FOO=1 codex -a never", "--ask-for-approval never"),
            (
                "env DEVIN_PERMISSION_MODE=dangerous devin",
                "DEVIN_PERMISSION_MODE=dangerous",
            ),
        ] {
            let found = blanket_approval(command);
            assert!(found.is_some(), "{command}: not found");
            assert_eq!(
                found.map(|f| f.replace('"', "")),
                Some(option.replace('"', "")),
                "{command}"
            );
        }
    }

    /// Options that keep the agent asking stay allowed.
    #[test]
    fn options_that_keep_the_agent_asking_are_allowed() {
        for command in [
            "claude --permission-mode manual",
            "claude --permission-mode plan --model haiku",
            "codex -a on-request",
            "codex --model gpt-5-mini",
            "opencode --model x",
            "devin --permission-mode auto",
            "agy --mode plan",
            "pi --approve",
            "devbox run claude",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    #[test]
    fn devin_s_mode_given_with_the_start_is_found() {
        let env = |value: &str| vec![(DEVIN_MODE.to_string(), value.to_string())];
        assert_eq!(
            in_start("devin", &env("dangerous")),
            Some("DEVIN_PERMISSION_MODE=dangerous")
        );
        assert_eq!(in_start("devin", &env("auto")), None);
        assert_eq!(in_start("claude", &env("dangerous")), None);
        assert_eq!(in_start("opencode --auto", &[]), Some("--auto"));
        assert_eq!(
            in_start("env DEVIN_PERMISSION_MODE=smart claude", &[]),
            None
        );
        assert_eq!(
            in_start("DEVIN_PERMISSION_MODE=smart devin", &[]),
            Some("DEVIN_PERMISSION_MODE=smart")
        );
    }

    /// The environment is read for the program the command was read to run,
    /// behind any launcher the deck knows: Devin started through one reads
    /// its mode from the start's environment as Devin started alone does.
    #[test]
    fn devin_behind_a_launcher_reads_its_mode_from_the_start_s_environment() {
        let env = |value: &str| vec![(DEVIN_MODE.to_string(), value.to_string())];
        for command in [
            "devin",
            "nice devin",
            "nice -n 5 devin",
            "nohup devin",
            "devbox run devin",
            "sudo -u dev devin",
            "env A=1 devin",
            "time -p devin",
            "command devin",
            "exec devin",
            "sh -c 'nohup devin'",
            "/usr/local/bin/devin",
        ] {
            assert_eq!(
                in_start(command, &env("dangerous")),
                Some("DEVIN_PERMISSION_MODE=dangerous"),
                "{command}"
            );
            assert_eq!(in_start(command, &env("auto")), None, "{command}");
        }
        // Another agent behind the same launchers does not read Devin's mode.
        for command in ["nice claude", "devbox run codex", "nohup opencode"] {
            assert_eq!(in_start(command, &env("dangerous")), None, "{command}");
        }
        // A word naming Devin that is not the program is not read as Devin.
        assert_eq!(
            in_start("claude --system-prompt devin", &env("dangerous")),
            None
        );
    }

    /// A shell's options are read like a launcher's: one sh and bash take is
    /// passed over, and one this module does not list is refused, since
    /// what it does to the script cannot be read.
    #[test]
    fn a_shell_option_the_deck_does_not_know_is_refused() {
        for command in [
            "bash --not-a-shell-option -c 'claude --model haiku'",
            "sh -Z -c 'claude --model haiku'",
            "bash -c9 'claude --model haiku'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        for command in [
            "bash -lc 'claude --model haiku'",
            "sh -e -c 'claude --model haiku'",
            "bash --norc --noprofile -c 'claude --model haiku'",
            "bash -o pipefail -c 'claude --model haiku'",
            "bash --rcfile ./rc -c 'claude --model haiku'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        assert_eq!(
            blanket_approval("bash -lc 'claude --dangerously-skip-permissions'"),
            Some("--dangerously-skip-permissions")
        );
    }

    /// On Windows a `\` separates a path's components and is kept as written,
    /// quoted or not: the program's last component names the agent, with or
    /// without its `.exe` or `.cmd`.
    #[test]
    fn a_windows_path_names_its_agent_by_its_last_component() {
        let windows = |command: &str| in_start_for(command, &[], true);
        for (command, found) in [
            (r"C:\tools\claude --model haiku", None),
            (
                r"C:\tools\claude --dangerously-skip-permissions",
                Some("--dangerously-skip-permissions"),
            ),
            (
                r#""C:\Program Files\Claude\claude.exe" --model haiku "set it up""#,
                None,
            ),
            (
                r#""C:\Program Files\Claude\claude.exe" --permission-mode auto"#,
                Some("--permission-mode auto"),
            ),
            (r"C:\tools\codex.cmd --yolo", Some("--yolo")),
            (r"D:\bin\opencode.EXE --auto", Some("--auto")),
            (r"C:\tools\my-agent.exe --yolo", Some(UNPLACED)),
        ] {
            assert_eq!(windows(command), found, "{command}");
        }
        assert_eq!(
            words_for(r#""C:\Program Files\x\claude.exe" --model haiku"#, true),
            Some(vec![
                r"C:\Program Files\x\claude.exe".into(),
                "--model".into(),
                "haiku".into()
            ])
        );
        assert_eq!(
            words_for(r#"claude "say \"hi\"""#, true),
            Some(vec!["claude".into(), "say \"hi\"".into()])
        );
    }

    /// A program's name in any script is read without a panic: a suffix is
    /// looked for only where the name splits between characters.
    #[test]
    fn a_program_name_outside_ascii_is_read() {
        for name in ["éabc", "日本", "é", "x日"] {
            assert_eq!(basename(name), name);
            assert_eq!(blanket_approval(name), None, "{name}");
        }
        assert_eq!(basename("日本.exe"), "日本");
        assert_eq!(basename(".exe"), ".exe");
    }

    /// Each agent's CLI reads an option in more than one spelling: joined
    /// short values (Codex's Clap), `=` forms, a config override. Every
    /// spelling the agent's launch reads is found, and named by its usual
    /// spelling.
    #[test]
    fn each_spelling_an_agent_reads_is_found() {
        for (command, named) in [
            ("codex -anever", "--ask-for-approval never"),
            ("codex -a=never", "--ask-for-approval never"),
            ("codex --ask-for-approval never", "--ask-for-approval never"),
            ("codex -capproval_policy=never", "-c approval_policy=never"),
            ("codex -c=approval_policy=never", "-c approval_policy=never"),
            (
                "codex --config=approval_policy=never",
                "-c approval_policy=never",
            ),
            (
                "codex -c 'approval_policy = \"never\"'",
                "-c approval_policy=never",
            ),
            (
                "claude --permission-mode=bypassPermissions",
                "--permission-mode bypassPermissions",
            ),
            ("devin --permission-mode=smart", "--permission-mode smart"),
            ("agy --mode=auto", "--mode auto"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// Claude Code's `--allowedTools` with the whole Bash tool lets it run any
    /// command without asking; a Bash allowance scoped to some commands, or
    /// other tools, keeps it asking for the rest.
    #[test]
    fn claude_s_unrestricted_bash_allowance_is_refused_and_a_scoped_one_is_not() {
        for command in [
            "claude --allowedTools Bash",
            "claude --allowedTools=Bash",
            "claude --allowed-tools \"Edit,Bash\"",
            "claude --allowedTools Edit Bash",
            "claude --allowedTools \"Bash(*)\"",
            "claude --allowedTools bash",
        ] {
            assert_eq!(
                blanket_approval(command),
                Some("--allowedTools Bash"),
                "{command}"
            );
        }
        for command in [
            "claude --allowedTools \"Bash(kubectl get:*)\"",
            "claude --allowedTools \"Bash(git status:*)\" Edit",
            "claude --allowedTools Edit Read",
            "claude --allowedTools BashOutput",
            "claude --disallowedTools Bash",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The agent's own options are read wherever it is launched from: a
    /// shell's `-c` script, or a launcher in front of it such as `devbox run`.
    #[test]
    fn an_agent_behind_a_shell_or_a_launcher_is_read_as_the_agent() {
        for (command, named) in [
            (
                "sh -c 'claude --permission-mode bypassPermissions'",
                "--permission-mode bypassPermissions",
            ),
            ("bash -lc \"codex -a never\"", "--ask-for-approval never"),
            (
                "devbox run claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("npx -y opencode --auto", "--auto"),
            ("sudo -u dev env A=1 agy --mode auto", "--mode auto"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// What follows `--` is the agent's text, not its options; quoted text
    /// that mentions an option is text too.
    #[test]
    fn text_after_the_end_of_options_is_not_an_option() {
        for command in [
            "claude -- --dangerously-skip-permissions",
            "codex -- -a never",
            "claude \"explain --dangerously-skip-permissions\"",
            "opencode run -- --auto",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// Near misses: a value or an option that only looks like one that runs
    /// commands without asking.
    #[test]
    fn near_misses_stay_allowed() {
        for command in [
            "claude --permission-mode acceptEdits",
            "claude --permission-mode=plan",
            "codex -a untrusted",
            "codex -aon-request",
            "codex -c approval_policy=on-request",
            "codex -c model=never",
            "codex --config model_reasoning_effort=never",
            "opencode --autoupdate",
            "opencode --model auto",
            "agy --mode autopilot",
            "agy --model auto",
            "devin --permission-mode=auto",
            "env DEVIN_PERMISSION_MODE=smart claude",
            "DEVIN_PERMISSION_MODE=dangerous codex",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The program is found once: the first word, or the word after a
    /// launcher the deck knows and that launcher's own options. Only its
    /// options are read; a word naming an agent anywhere else is data.
    #[test]
    fn the_program_is_found_once_and_owns_its_words() {
        for command in [
            "claude --system-prompt codex --append-system-prompt '--yolo'",
            "claude --model haiku 'ask codex --yolo for nothing'",
            "claude --allowedTools Read codex",
            "env A=1 claude --system-prompt opencode --append-system-prompt --auto",
            // A Claude Code custom agent that happens to be named codex.
            "claude --agent codex --permission-mode plan",
            "claude --agent codex 'run -a never past me'",
            "sudo -u codex claude --model haiku",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        for (command, named) in [
            ("sudo -u claude codex --yolo", "--yolo"),
            (
                "sudo -u codex claude --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "sudo -g codex -C 3 claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "sudo -ucodex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "env -u codex -C /tmp claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "nice -n codex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            (
                "devbox run --config codex claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("sudo -E -- codex -a never", "--ask-for-approval never"),
            ("nice -n 5 nohup codex --yolo", "--yolo"),
            ("env -u X -C /tmp A=1 opencode --auto", "--auto"),
            (
                "time -p devbox run -c . claude --permission-mode auto",
                "--permission-mode auto",
            ),
            ("exec -a x agy --mode auto", "--mode auto"),
            ("command codex --full-auto", "--full-auto"),
            ("pnpm dlx opencode-ai@latest --auto", "--auto"),
            ("bunx opencode@1.2 --auto", "--auto"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
    }

    /// A program, or a launcher, the deck cannot place is refused once it is
    /// given an option, since what the option does cannot be read; given
    /// none, its command line carries no option to read.
    #[test]
    fn a_program_the_deck_cannot_place_is_refused_when_given_an_option() {
        for command in [
            "my-agent --yolo",
            "my-agent --model haiku",
            "my-launcher claude --dangerously-skip-permissions",
            "devbox shell claude",
            "env -S 'codex --yolo'",
            "npx -c 'codex --yolo'",
            // A launcher option this module does not list: its effect is not
            // known, so neither is the program.
            "sudo --whatever codex",
            "env --frobnicate claude",
            "nice -5 claude",
            "bash ./start.sh",
        ] {
            assert_eq!(blanket_approval(command), Some(UNPLACED), "{command}");
        }
        // Its sentence says what is wrong with such a command, not that it
        // runs two commands, and repeats none of its words.
        let words = refusal(UNPLACED);
        assert!(
            words.contains("does not know") && words.contains("a launcher DOT Deck knows"),
            "{words}"
        );
        assert!(!words.contains("more than one command"), "{words}");
        assert!(
            !words.contains("my-agent") && !words.contains("--whatever"),
            "{words}"
        );
        for command in [
            "/bin/cat",
            "cat",
            "./stand-in",
            "my-launcher claude",
            "/bin/sh",
            "bash",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// A line continued with a backslash, indented or not, is one command,
    /// and the continuation adds no word.
    #[test]
    fn a_continued_line_adds_no_word() {
        assert_eq!(
            words_for("claude --model haiku \\\n    'set it up'", false),
            Some(vec![
                "claude".into(),
                "--model".into(),
                "haiku".into(),
                "set it up".into()
            ])
        );
        assert_eq!(
            words_for("env \\\n  A=1 claude", false),
            Some(vec!["env".into(), "A=1".into(), "claude".into()])
        );
        assert_eq!(blanket_approval("env \\\n  A=1 claude --model haiku"), None);
        assert_eq!(
            blanket_approval("claude \\\n  --dangerously-skip-permissions"),
            Some("--dangerously-skip-permissions")
        );
    }

    /// On Windows a command of more than one word runs through cmd, which
    /// expands `%VAR%` and `!VAR!`, escapes with `^`, and takes no `'` as a
    /// quote: such a command cannot be read as the POSIX words this module
    /// reads, so it is refused.
    #[test]
    fn on_windows_cmd_s_own_characters_make_a_command_unreadable() {
        for command in [
            "codex %FLAGS%",
            "codex !FLAGS!",
            "codex ^--yolo",
            "codex ' --yolo '",
        ] {
            assert_eq!(words_for(command, true), None, "{command}");
            assert!(
                words_for(command, false).is_some() || command.contains('%'),
                "{command}"
            );
        }
        assert_eq!(
            words_for("claude --model haiku \"set it up\"", true),
            Some(vec![
                "claude".into(),
                "--model".into(),
                "haiku".into(),
                "set it up".into()
            ])
        );
    }

    /// The refusal names the option by a fixed spelling, never by what was
    /// typed, so a value carrying a key or control characters is not
    /// repeated.
    #[test]
    fn the_refusal_never_repeats_what_was_typed() {
        let token = "ghp_Fk7x2m9q4wFk7x2m9q4wFk7x2m9q4wFk7x2m9q";
        for command in [
            format!("claude --dangerously-{token}"),
            format!("claude --dangerously-skip-permissions={token}"),
            "claude --dangerously-skip-permissions=\u{202e}x\u{1b}[2J".to_string(),
            format!("codex -c approval_policy=never,{token}=1"),
        ] {
            let Some(option) = blanket_approval(&command) else {
                // The last one is not a never policy at all: nothing to name.
                assert!(command.starts_with("codex"), "{command}");
                continue;
            };
            let words = refusal(option);
            assert!(!words.contains(token), "{words}");
            assert!(!words.contains(['\u{202e}', '\u{1b}']), "{words:?}");
        }
        assert_eq!(
            blanket_approval(&format!("claude --dangerously-{token}")),
            Some("an option starting with --dangerously-")
        );
    }

    /// A command that runs more than one command, or whose words the shell
    /// fills in (a variable, a substitution, a pattern), is refused: what it
    /// starts cannot be told from its text, so the person is asked for one
    /// plain agent command.
    #[test]
    fn a_command_whose_words_cannot_be_told_is_refused() {
        for command in [
            "sh -c 'claude --version; codex --yolo'",
            "bash -lc \"codex --version && claude --permission-mode auto\"",
            "claude --version && codex -a never",
            "claude --version || codex --yolo",
            "claude | codex --yolo",
            "claude & codex --yolo",
            "claude\ncodex --yolo",
            "claude $FLAGS",
            "claude \"$(cat flags)\"",
            "claude `cat flags`",
            "codex ${FLAGS}",
            "claude --allowedTools Bash(*)",
            "codex -c approval_policy=nev*",
            "claude > out",
            "codex --{yolo,model}",
            "sh -c 'claude \"unclosed'",
        ] {
            assert_eq!(blanket_approval(command), Some(UNREADABLE), "{command}");
        }
        let words = refusal(UNREADABLE);
        assert!(words.contains("one plain agent command"), "{words}");
        assert!(words.contains("more than one command"), "{words}");
        assert!(!words.contains("FLAGS"), "{words}");
        // Separators and expansions inside single quotes, or in a value, are
        // text.
        for command in [
            "claude --append-system-prompt 'be brief; ask before each command'",
            "claude --allowedTools 'Bash(kubectl get:*)'",
            "claude 'what does $HOME hold?'",
            "codex --model gpt-5-mini 'a && b'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
    }

    /// The value of an option this module knows takes one is read as that
    /// value, not as an option: a system prompt that mentions a refused
    /// option is a prompt.
    #[test]
    fn an_option_s_value_is_not_read_as_an_option() {
        for command in [
            "claude --append-system-prompt '--dangerously-skip-permissions must never be enabled'",
            "claude --system-prompt \"--permission-mode auto is off\" --model haiku",
            "claude --model haiku --append-system-prompt=--dangerously-skip-permissions",
            "claude --allowedTools 'Bash(git status:*)' Edit 'do it'",
        ] {
            assert_eq!(blanket_approval(command), None, "{command}");
        }
        // The option after a value is still read, and so is one after the
        // prompt.
        for (command, named) in [
            (
                "claude --model haiku --dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            (
                "claude 'set it up' --permission-mode auto",
                "--permission-mode auto",
            ),
            ("codex -m gpt-5 --yolo", "--yolo"),
            // The others' CLIs are read as taking no value that starts with a
            // dash, so such a word is read as an option.
            ("codex --model --yolo", "--yolo"),
            ("opencode -m --auto", "--auto"),
            (
                "claude \\--dangerously-skip-permissions",
                "--dangerously-skip-permissions",
            ),
            // A launcher's argument that names an agent: each agent named is
            // read with its own rules.
            ("sudo -u claude codex --yolo", "--yolo"),
        ] {
            assert_eq!(blanket_approval(command), Some(named), "{command}");
        }
        // After `--` an agent's name is text too.
        assert_eq!(blanket_approval("claude -- codex --yolo"), None);
    }

    #[test]
    fn the_refusal_names_the_option_and_what_to_do() {
        let words = refusal("--yolo");
        assert!(words.contains("--yolo"), "{words}");
        assert!(words.contains("without asking"), "{words}");
    }
}
