#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! PRD #2905 — "Ask your agent" from the TUI's What's new list, with a REAL
//! interactive Claude Code on Haiku (CLAUDE.md rule 4's real-scenario test).
//!
//! The deterministic half is `whats-new/ask/001` in `tests/e2e_whats_new.rs`,
//! whose `default_command` is a stand-in script. What a stand-in cannot show is
//! the feature as a user meets it: the deck's own default agent starting in the
//! home folder, taking the seed as its task, reading the item's page with
//! `dot-agent-deck docs <page>` and working visibly on the dashboard.
//!
//! The binary is told, through the `e2e`-only seams, that it runs 2.0.0 and
//! holds one What's new entry, written by this test, whose page is the real
//! published `whats-new` page. The seed is production's (`whats_new::ask_seed`)
//! and nothing here adds to it.
//!
//! The sentinel is a `dot-agent-deck` wrapper first in the deck's `PATH`: it
//! appends its arguments to a log in this run's own root and execs the build
//! under test. A `docs whats-new` line in that log can only come from a process
//! that ran the docs command by name, and nothing in the deck runs `docs` on its
//! own, so it is the agent following the seed. Hooks and other deck processes
//! may log lines too; only the `docs` line is asserted.
//!
//! Cost: one short Haiku turn (one Bash command and an answer). Lane 2: it
//! reaches a real agent, so it runs on a developer's machine and never in CI.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::TuiDeck;
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
const HINT: &str = "What's new in DOT Deck v2.0.0 since v1.0.0.";
/// The fixture entry's text, carrying a token no other screen shows.
const ITEM: &str = "WNLIVE-3b9e: What's new lists what changed after an upgrade.";
/// The real published page the entry points at.
const PAGE: &str = "whats-new";
/// How long the agent's boot and turn may take.
const BUDGET: Duration = Duration::from_secs(240);

/// One 2.0.0 entry, in the format of the repository's `whats-new.toml`.
fn write_entries(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("whats-new-live-entries.toml");
    std::fs::write(
        &path,
        format!(
            "[[release]]\nversion = \"2.0.0\"\n\n[[release.entry]]\nkind = \"new\"\ntext = \"{ITEM}\"\npage = \"{PAGE}\"\n"
        ),
    )
    .expect("write the entries");
    path
}

/// A `dot-agent-deck` that logs its arguments to `log` and execs the build
/// under test, in a directory of its own.
fn write_logging_deck(dir: &Path, log: &Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.join("logging-deck");
    std::fs::create_dir_all(&bin).expect("the wrapper's directory");
    let wrapper = bin.join("dot-agent-deck");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            log.display(),
            common::contained_deck_binary().display()
        ),
    )
    .expect("write the wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("make the wrapper executable");
    bin
}

/// Whether the wrapper logged a run of `dot-agent-deck docs <PAGE>`.
fn ran_docs(log: &Path) -> bool {
    std::fs::read_to_string(log).is_ok_and(|text| {
        text.lines()
            .any(|line| line.split_whitespace().take(2).eq(["docs", PAGE]))
    })
}

/// Both spellings of `path` a `claude` started there may key its trust by.
fn trust_spellings(path: &Path) -> Vec<String> {
    let mut spellings = vec![path.to_string_lossy().into_owned()];
    if let Ok(canonical) = path.canonicalize() {
        let canonical = canonical.to_string_lossy().into_owned();
        if !spellings.contains(&canonical) {
            spellings.push(canonical);
        }
    }
    spellings
}

/// Scenario: The TUI runs as 2.0.0 after 1.0.0 with one What's new item whose page is the real `whats-new` page, and the deck's default command is interactive Claude Code on Haiku. The user opens the list with `W` from the footer hint and presses `a` on the item.
/// A Claude pane starts in the home folder with the item as its task, runs `dot-agent-deck docs whats-new` (the build under test, through a logging wrapper first in `PATH`), and its card goes Thinking, Working and back to Idle on the dashboard.
#[spec("whats-new/ask/002")]
#[test]
fn whats_new_ask_002_a_live_claude_reads_the_items_page_and_answers() {
    // A missing CLI or credential is environmental;
    // DOT_AGENT_DECK_REQUIRE_REAL_E2E=1 turns the skip into a failure.
    skip_unless!(common::check_claude_available());

    let dir = common::harness_tempdir().expect("tempdir");
    let state = dir.path().join("whats-new-state.json");
    std::fs::write(&state, r#"{"last_run": "1.0.0", "seen_through": "1.0.0"}"#)
        .expect("write the whats-new state");
    let entries = write_entries(dir.path());
    let log = dir.path().join("deck-invocations.log");
    let wrapper_dir = write_logging_deck(dir.path(), &log);
    let path = format!(
        "{}:{}",
        wrapper_dir.display(),
        common::path_with_binary_dir()
    );
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!("default_command = \"claude --model {HAIKU_MODEL} --allowedTools Bash Read\"\n"),
    )
    .expect("write config.toml");
    let p = |p: &Path| p.to_string_lossy().into_owned();

    let deck = TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_imported_claude_credentials()
        .with_env("PATH", path)
        .with_env("DOT_AGENT_DECK_CONFIG", p(&config))
        .with_env("DOT_AGENT_DECK_WHATS_NEW_STATE", p(&state))
        .with_env("DOT_AGENT_DECK_TEST_WHATS_NEW_VERSION", "2.0.0")
        .with_env("DOT_AGENT_DECK_TEST_WHATS_NEW_ENTRIES", p(&entries))
        .with_env(
            "DOT_AGENT_DECK_STAR_PROMPT",
            p(&dir.path().join("star-prompt-state.json")),
        )
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            p(&dir.path().join("session.toml")),
        )
        // A real agent's boot and turn outlast the harness's 300 s default.
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "600")
        .launch_with_fixture("minimal");

    // Ask your agent starts the agent in the home folder: trust it, as a
    // user's own home is trusted, so the first-run trust question cannot
    // swallow the seed.
    common::seed_claude_trust_in_home(deck.home_dir(), &trust_spellings(deck.home_dir()))
        .expect("trust the home folder");

    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_for_string(ITEM);
    let start = deck.stream_text().len();
    deck.send_keys(b"a");

    // The card goes Thinking → Working → Idle after `a`: the agent took the
    // seed and finished its turn on screen.
    assert!(
        common::wait_until(BUDGET, || {
            let stream = deck.stream_text();
            let turn = stream.get(start..).unwrap_or_default();
            common::match_needles_in_order(turn.as_bytes(), &["Thinking", "Working", "Idle"]) == 3
        }),
        "the live Claude card did not go Thinking → Working → Idle after `a`:\n{}",
        deck.snapshot_grid()
    );
    // It ran the item's docs command, through the build under test.
    assert!(
        common::wait_until(Duration::from_secs(10), || ran_docs(&log)),
        "the agent never ran `dot-agent-deck docs {PAGE}`; the wrapper logged:\n{}\n{}",
        std::fs::read_to_string(&log).unwrap_or_else(|e| format!("<no log: {e}>")),
        deck.snapshot_grid()
    );
    // The agent runs in the home folder and is still live.
    let home = std::fs::canonicalize(deck.home_dir()).expect("canonical HOME");
    let agents = common::agent_records_on(deck.attach_socket_path());
    assert!(
        agents.iter().any(|record| record
            .cwd
            .as_deref()
            .and_then(|cwd| std::fs::canonicalize(cwd).ok())
            .is_some_and(|cwd| cwd == home)),
        "no live agent in HOME {}: {:?}",
        home.display(),
        agents
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>()
    );
}
