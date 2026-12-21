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
//! What is read is the command as the deck starts it: the agent's own
//! options, found behind a launcher (`devbox run claude …`, `env A=1 codex
//! …`) or inside a shell's `-c` script, in each spelling its CLI reads
//! (`--opt value`, `--opt=value`, and for Codex `-avalue`), up to a `--`
//! after which the agent reads text, not options. A command that names no
//! agent the deck knows is read with every agent's options.
//!
//! Each agent's list comes from its `--help`, read on 2026-12-20 (Claude Code,
//! Codex 0.169, OpenCode, Devin, Antigravity 1.5.21). Pi asks before nothing,
//! so it has no such option to leave out; the user docs say so. What is not
//! read: an option a launcher adds out of sight (`devbox run claude-yolo`, a
//! shell alias), and an agent's own settings or profile files.
//!
//! The option is named by a fixed spelling, never as it was typed, so a
//! refusal does not repeat a value that holds a key or control characters.

use crate::event::{AgentType, is_shell_command_flag, tokenize_command};

/// How many shell `-c` scripts deep a command is read. A deeper one is
/// refused, since its options cannot be read.
const DEPTH: usize = 8;

/// What a command nested deeper than [`DEPTH`] is refused as.
const TOO_DEEP: &str = "shell scripts nested too deeply to read the agent's options";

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
/// asking, by its usual spelling, or none.
pub fn blanket_approval(command: &str) -> Option<&'static str> {
    scan(&tokenize_command(command), DEPTH)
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

/// One argument stream: every shell `-c` script in it is read as a command of
/// its own, then the stream's agent and its options.
fn scan(tokens: &[String], depth: usize) -> Option<&'static str> {
    if depth == 0 {
        return Some(TOO_DEEP);
    }
    for (i, token) in tokens.iter().enumerate() {
        if !is_shell(token) {
            continue;
        }
        let mut j = i + 1;
        while let Some(arg) = tokens.get(j) {
            if !arg.starts_with('-') {
                break;
            }
            if is_shell_command_flag(arg)
                && let Some(script) = tokens.get(j + 1)
                && let Some(found) = scan(&tokenize_command(script), depth - 1)
            {
                return Some(found);
            }
            j += 1;
        }
    }
    let at = tokens
        .iter()
        .position(|token| crate::agent_registry::detect_from_basename(basename(token)).is_some());
    let agent = at.and_then(|i| crate::agent_registry::detect_from_basename(basename(&tokens[i])));
    let start = at.map_or(0, |i| i + 1);
    // `--` after the agent ends its options: what follows is its text.
    let end = tokens[start..]
        .iter()
        .position(|token| token == "--")
        .map_or(tokens.len(), |p| start + p);
    if agent == Some(AgentType::Devin)
        && let Some(found) = tokens[..start]
            .iter()
            .filter_map(|token| token.strip_prefix(DEVIN_MODE)?.strip_prefix('='))
            .find_map(devin_mode)
    {
        return Some(found);
    }
    if let Some(found) = tokens[..end].iter().find_map(|token| dangerously(token)) {
        return Some(found);
    }
    match agent {
        Some(agent) => options(&agent, &tokens[start..end]),
        None => EVERY_AGENT
            .iter()
            .find_map(|agent| options(agent, &tokens[..end])),
    }
}

/// The `--dangerously-…` family, refused whichever program carries it.
fn dangerously(token: &str) -> Option<&'static str> {
    let option = token.split_once('=').map_or(token, |(option, _)| option);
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

/// `agent`'s options in `args`, which follow its program and end before any
/// `--`.
fn options(agent: &AgentType, args: &[String]) -> Option<&'static str> {
    args.iter().enumerate().find_map(|(i, token)| {
        if !token.starts_with('-') {
            return None;
        }
        let (option, inline) = match token.split_once('=') {
            Some((option, value)) => (option, Some(value)),
            None => (token.as_str(), None),
        };
        let next = args.get(i + 1).map(String::as_str);
        let value = || inline.or(next).map(bare);
        match agent {
            AgentType::ClaudeCode => match option {
                "--permission-mode" => match value().as_deref() {
                    Some("bypassPermissions") => Some("--permission-mode bypassPermissions"),
                    Some("auto") => Some("--permission-mode auto"),
                    _ => None,
                },
                "--allowedTools" | "--allowed-tools" => {
                    // Variadic: the tools are the value, or every word up to
                    // the next option.
                    let words: Vec<&str> = match inline {
                        Some(value) => vec![value],
                        None => args[i + 1..]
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
    })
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
                found.as_deref().map(|f| f.replace('"', "")),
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
            in_start("devin", &env("dangerous")).as_deref(),
            Some("DEVIN_PERMISSION_MODE=dangerous")
        );
        assert_eq!(in_start("devin", &env("auto")), None);
        assert_eq!(in_start("claude", &env("dangerous")), None);
        assert_eq!(in_start("opencode --auto", &[]).as_deref(), Some("--auto"));
        assert_eq!(
            in_start("env DEVIN_PERMISSION_MODE=smart claude", &[]),
            None
        );
        assert_eq!(
            in_start("DEVIN_PERMISSION_MODE=smart devin", &[]).as_deref(),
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
            assert_eq!(
                blanket_approval(command).as_deref(),
                Some(named),
                "{command}"
            );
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
                blanket_approval(command).as_deref(),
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
            assert_eq!(
                blanket_approval(command).as_deref(),
                Some(named),
                "{command}"
            );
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
        assert_eq!(
            blanket_approval("my-agent --yolo").as_deref(),
            Some("--yolo")
        );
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
            let words = refusal(&option);
            assert!(!words.contains(token), "{words}");
            assert!(!words.contains(['\u{202e}', '\u{1b}']), "{words:?}");
        }
        assert_eq!(
            blanket_approval(&format!("claude --dangerously-{token}")).as_deref(),
            Some("an option starting with --dangerously-")
        );
    }

    #[test]
    fn the_refusal_names_the_option_and_what_to_do() {
        let words = refusal("--yolo");
        assert!(words.contains("--yolo"), "{words}");
        assert!(words.contains("without asking"), "{words}");
    }
}
