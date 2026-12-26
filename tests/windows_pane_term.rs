//! `TERM` in a pane on native Windows (PRD #2828).
//!
//! Windows sets no `TERM`, and Claude Code then draws its input box with `>`
//! instead of the `❯` the deck recognises it by. So a pane gets the value a
//! Unix terminal would have given it, unless the user set one.
#![cfg(windows)]

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;

use std::sync::Arc;
use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};

/// What a pane running `command` with `env` shows between `[` and `]`.
fn shown(command: &str, env: &[(&str, &str)]) -> String {
    let registry = Arc::new(AgentPtyRegistry::new());
    let id = registry
        .spawn_agent(SpawnOptions {
            command: Some(command),
            env: env
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            ..SpawnOptions::default()
        })
        .unwrap_or_else(|e| panic!("start `{command}`: {e}"));
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let screen = registry.snapshot(&id).unwrap_or_default();
        let screen = String::from_utf8_lossy(&screen).into_owned();
        let value = screen
            .split_once("term-is(")
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(value, _)| value.to_string());
        if let Some(value) = value {
            let _ = registry.close_agent(&id);
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "`{command}` never printed its `TERM`; the pane shows {screen:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Scenario: Start `cmd.exe` and Windows PowerShell in panes of a deck whose
/// own environment has no `TERM`, and have each print it: both must say
/// `xterm-256color`. Then start `cmd.exe` in a pane that is given `TERM=vt100`:
/// that value must stay.
#[test]
fn a_pane_gets_a_term_unless_the_user_set_one() {
    child_lifetime_bound::arm();
    // The runner's shell may have set one, which a pane rightly keeps.
    let expected = std::env::var("TERM").unwrap_or_else(|_| "xterm-256color".into());
    // Keeps the program running until it was read.
    let wait = "ping -n 30 127.0.0.1 >nul";
    let cmd = format!("echo term-is(%TERM%)& {wait}");
    let powershell =
        format!("powershell -NoProfile -Command \"'term' + '-is(' + $env:TERM + ')'\"& {wait}");
    assert_eq!(shown(&cmd, &[]), expected, "cmd.exe");
    assert_eq!(shown(&powershell, &[]), expected, "Windows PowerShell");
    assert_eq!(shown(&cmd, &[("TERM", "vt100")]), "vt100", "the user's own");
}
