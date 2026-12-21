//! The options with which an agent's CLI runs commands without asking: the
//! ones the agent that sets up a deck in a cluster is never started with.
//!
//! That agent holds the user's kubeconfig, and its brief has it ask before
//! every command that writes. Started without these options, the agent's own
//! prompt shows each command too, so a person sees what runs in their cluster
//! before it does. A start whose command carries one is refused, naming the
//! option, rather than started with the option quietly removed: the command is
//! the user's, and they decide what to start instead.
//!
//! Each agent's list comes from its `--help`, read on 2026-12-20 (Claude Code,
//! Codex 0.169, OpenCode, Devin, Antigravity 1.5.21). Pi asks before nothing,
//! so it has no such option to leave out; the user docs say so. A launcher that
//! adds an option out of sight (`devbox run claude-yolo`, a shell alias, an
//! agent's own settings file) is not seen here.

use crate::event::{AgentType, tokenize_command};

/// The option in `command` that would let its agent run commands without
/// asking, as it is written there, or none.
pub fn blanket_approval(command: &str) -> Option<String> {
    let tokens = tokenize_command(command);
    let agent = AgentType::from_command(Some(command));
    tokens.iter().enumerate().find_map(|(i, token)| {
        approves(agent.as_ref(), token, tokens.get(i + 1).map(String::as_str))
    })
}

/// Whether `token` (followed by `next`) is such an option for `agent`; the
/// `--dangerously-…` family is refused whichever program carries it.
fn approves(agent: Option<&AgentType>, token: &str, next: Option<&str>) -> Option<String> {
    let (option, inline) = match token.split_once('=') {
        Some((option, value)) if option.starts_with('-') || option == DEVIN_MODE => {
            (option, Some(value))
        }
        _ => (token, None),
    };
    let value = || inline.or(next).map(|v| v.trim_matches(['"', '\'']));
    let shown = || match (inline, next) {
        (Some(_), _) => token.to_string(),
        (None, Some(next)) => format!("{token} {next}"),
        (None, None) => token.to_string(),
    };
    if option.starts_with("--dangerously-") || option == "--allow-dangerously-skip-permissions" {
        return Some(token.to_string());
    }
    // Devin reads its mode from the environment too (`env VAR=… devin`).
    if option == DEVIN_MODE && matches!(value(), Some("dangerous" | "smart")) {
        return Some(token.to_string());
    }
    let refused = match agent? {
        AgentType::ClaudeCode => {
            option == "--permission-mode" && matches!(value(), Some("bypassPermissions" | "auto"))
        }
        AgentType::Codex => match option {
            "--yolo" | "--full-auto" | "--approve-for-me" => return Some(token.to_string()),
            "-a" | "--ask-for-approval" => value() == Some("never"),
            "-c" | "--config" => value().is_some_and(|v| {
                let v: String = v.chars().filter(|c| !c.is_whitespace()).collect();
                v.starts_with("approval_policy=")
                    && v.trim_start_matches("approval_policy=")
                        .trim_matches(['"', '\''])
                        == "never"
            }),
            _ => false,
        },
        AgentType::OpenCode => return (option == "--auto").then(|| token.to_string()),
        AgentType::Devin => {
            option == "--permission-mode" && matches!(value(), Some("dangerous" | "smart"))
        }
        AgentType::Antigravity => option == "--mode" && value() == Some("auto"),
        _ => false,
    };
    refused.then(shown)
}

/// [`blanket_approval`] for a start: its command, then the environment the
/// agent gets, `env` given with the start over what it inherits from the
/// deck, where Devin reads its mode as well.
pub fn in_start(command: &str, env: &[(String, String)]) -> Option<String> {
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
    matches!(mode.as_str(), "dangerous" | "smart").then(|| format!("{DEVIN_MODE}={mode}"))
}

/// The variable Devin reads its permission mode from.
const DEVIN_MODE: &str = "DEVIN_PERMISSION_MODE";

/// The words a refused start of the setup agent says.
pub fn refusal(option: &str) -> String {
    format!(
        "the agent that sets up a deck in a cluster starts without the options that let it run commands without asking, so its own prompt shows each command before it runs: start it with a command without {option}"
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
    /// commands without asking: every one is found and named.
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
            ("claude --permission-mode=auto", "--permission-mode=auto"),
            (
                "codex --dangerously-bypass-approvals-and-sandbox",
                "--dangerously-bypass-approvals-and-sandbox",
            ),
            ("codex --yolo", "--yolo"),
            ("codex --full-auto", "--full-auto"),
            ("codex --approve-for-me", "--approve-for-me"),
            ("codex -a never", "-a never"),
            ("codex --ask-for-approval=never", "--ask-for-approval=never"),
            (
                "codex -c approval_policy=\"never\"",
                "-c approval_policy=\"never\"",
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
            ("env FOO=1 codex -a never", "-a never"),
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
    }

    #[test]
    fn the_refusal_names_the_option_and_what_to_do() {
        let words = refusal("--yolo");
        assert!(words.contains("--yolo"), "{words}");
        assert!(words.contains("without asking"), "{words}");
    }
}
