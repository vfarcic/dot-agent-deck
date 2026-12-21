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
//! asked for one plain agent command. Within that one command, a shell's `-c`
//! script in front of the agent is read the same way, and each word that
//! names an agent the deck knows is read with that agent's options, in the
//! spellings this module lists (`--opt value`, `--opt=value`, and for Codex
//! `-avalue`), skipping the value of each option this module knows takes
//! one, up to a `--` after which the agent reads text. A command that names
//! no agent the deck knows is read with every agent's options, and no word in
//! it is taken as a value.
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

use crate::event::{AgentType, is_shell_command_flag};

/// How many shell `-c` scripts deep a command is read. A deeper one is
/// refused as unreadable.
const DEPTH: usize = 8;

/// What a command is refused as when the words it runs cannot be told from
/// its text. [`refusal`] gives it its own sentence.
pub(crate) const UNREADABLE: &str = "a command DOT Deck cannot read as one plain agent command";

/// The variable Devin reads its permission mode from.
const DEVIN_MODE: &str = "DEVIN_PERMISSION_MODE";

/// The agents whose options are read for a command that names none.
const EVERY_AGENT: [AgentType; 5] = [
    AgentType::ClaudeCode,
    AgentType::Codex,
    AgentType::OpenCode,
    AgentType::Devin,
    AgentType::Antigravity,
];

/// The option in `command` that would let its agent run commands without
/// asking, by its usual spelling, or [`UNREADABLE`], or none.
pub fn blanket_approval(command: &str) -> Option<&'static str> {
    scan(command, DEPTH)
}

/// [`blanket_approval`] for a start: its command, then the environment the
/// agent gets, `env` given with the start over what it inherits from the
/// deck, where Devin reads its mode as well.
pub fn in_start(command: &str, env: &[(String, String)]) -> Option<&'static str> {
    if let Some(option) = blanket_approval(command) {
        return Some(option);
    }
    if AgentType::from_command(Some(command)) != Some(AgentType::Devin) {
        return None;
    }
    let mode = env
        .iter()
        .rev()
        .find(|(key, _)| key == DEVIN_MODE)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(DEVIN_MODE).ok())?;
    devin_mode(&mode)
}

/// The words a refused start of the setup agent says.
pub fn refusal(option: &str) -> String {
    if option == UNREADABLE {
        return "the agent that sets up a deck in a cluster is started only from a command DOT Deck can read: this one runs more than one command, or the shell fills in some of its words (a variable, a substitution, a pattern or a redirection), so DOT Deck cannot tell what it runs; start it with one plain agent command".into();
    }
    format!(
        "the agent that sets up a deck in a cluster is not started with an option that lets it run commands without asking: start it with a command without {option}"
    )
}

/// The file name a token runs.
fn basename(token: &str) -> &str {
    std::path::Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(token)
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
fn words(command: &str) -> Option<Vec<String>> {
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
            '\\' => {
                started = true;
                match chars.next() {
                    Some('\n') => {}
                    Some(c) => word.push(c),
                    None => word.push('\\'),
                }
            }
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

/// One command's text: its words, then what they start.
fn scan(command: &str, depth: usize) -> Option<&'static str> {
    if depth == 0 {
        return Some(UNREADABLE);
    }
    match words(command) {
        Some(words) => read(&words, depth),
        None => Some(UNREADABLE),
    }
}

/// One command's words. A shell in front of any agent that is given `-c`
/// runs its script, which is read as the command; otherwise each word that
/// names an agent is read with that agent's options.
fn read(words: &[String], depth: usize) -> Option<&'static str> {
    let agent_of = |word: &String| crate::agent_registry::detect_from_basename(basename(word));
    let first_agent = words.iter().position(|word| agent_of(word).is_some());
    if let Some(shell) = words.iter().position(|word| is_shell(word))
        && first_agent.is_none_or(|agent| shell < agent)
    {
        // The shell's options, then (with `-c`) its script: the first word
        // that is not an option. `-o`/`-O` take the next word.
        let mut j = shell + 1;
        let mut runs_script = false;
        while let Some(arg) = words.get(j) {
            j += 1;
            if arg == "--" {
                break;
            }
            let is_option = (arg.starts_with('-') || arg.starts_with('+')) && arg.len() > 1;
            if !is_option {
                j -= 1;
                break;
            }
            runs_script |= is_shell_command_flag(arg);
            if !arg.starts_with("--") && arg.contains(['o', 'O'])
                || matches!(arg.as_str(), "--rcfile" | "--init-file")
            {
                j += 1;
            }
        }
        if runs_script {
            return words.get(j).and_then(|script| scan(script, depth - 1));
        }
    }
    let Some(first) = first_agent else {
        let args = words.get(1..).unwrap_or_default();
        return EVERY_AGENT
            .iter()
            .find_map(|agent| options(agent, args, false));
    };
    // `--` after the agent ends its options: what follows is its text, even
    // a word that names another agent.
    let end = words[first..]
        .iter()
        .position(|word| word == "--")
        .map_or(words.len(), |p| first + p);
    words[..end].iter().enumerate().find_map(|(k, word)| {
        let agent = agent_of(word)?;
        if agent == AgentType::Devin
            && let Some(found) = words[..k]
                .iter()
                .filter_map(|word| word.strip_prefix(DEVIN_MODE)?.strip_prefix('='))
                .find_map(devin_mode)
        {
            return Some(found);
        }
        options(&agent, &words[k + 1..], true)
    })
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
/// word of its own: that can refuse a start, never let one through.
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
/// With `skip_values`, the value of each option [`takes`] lists is skipped.
/// Claude Code's CLI takes the next word as a value whatever it starts with;
/// the others' are read as taking no word that starts with a dash, so such a
/// word is read as an option.
fn options(agent: &AgentType, args: &[String], skip_values: bool) -> Option<&'static str> {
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
        if !skip_values || inline.is_some() {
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

    /// A command that names no agent the deck knows is read with every
    /// agent's options, since which CLI it runs cannot be told.
    #[test]
    fn a_command_of_no_known_agent_is_read_with_every_agent_s_options() {
        assert_eq!(blanket_approval("my-agent --yolo"), Some("--yolo"));
        assert_eq!(blanket_approval("my-agent --model haiku"), None);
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

    /// A value an option takes is never read as an option, however it
    /// starts: a system prompt that mentions a refused option is a prompt.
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
