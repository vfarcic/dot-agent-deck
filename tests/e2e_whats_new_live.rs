#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! PRD #2905 — "Ask your agent" from the TUI's What's new list, with a REAL
//! interactive Claude Code on Haiku (CLAUDE.md rule 4's real-scenario test).
//!
//! The deterministic half is `whats-new/ask/001` in `tests/e2e_whats_new.rs`,
//! whose `default_command` is a stand-in script. What a stand-in cannot show is
//! the feature as a user meets it: `a` on the list opening the New Agent form,
//! which shows only Command, pre-filled with the deck's own default agent,
//! Enter starting that agent with the whole list as its task, and the agent
//! reading every item's page with `dot-agent-deck docs <page>`, working visibly
//! on the dashboard and explaining every item.
//!
//! The binary is told, through the `e2e`-only seams, that it runs 2.0.0 and
//! holds two releases' What's new entries, written by this test: a new item in
//! 2.0.0 whose page is the real published `whats-new` page, a changed one whose
//! page does not exist, and a removal in 1.5.0 whose page is the real
//! `keyboard-shortcuts` page. The seed is production's
//! (`whats_new::ask_seed_for_notes`) and nothing here adds to it. The item with
//! no page is there because an agent left such an item out of its answer
//! without a word before the seed asked for every one.
//!
//! The sentinel is a `dot-agent-deck` wrapper first in the deck's `PATH`: it
//! appends its arguments to a log in this run's own root and execs the build
//! under test. A `docs <page>` line in that log can only come from a process
//! that ran the docs command by name, and nothing in the deck runs `docs` on its
//! own, so it is the agent following the seed. Hooks and other deck processes
//! may log lines too; only the `docs` lines are asserted. That the answer
//! covers every item is read from the agent's own transcript, by one word of
//! each item's text.
//!
//! Cost: one short Haiku turn (three Bash commands and an answer). Lane 2: it
//! reaches a real agent, so it runs on a developer's machine and never in CI.

dot_agent_deck_test_harness::link!();

use std::path::Path;
use std::time::Duration;

use common::TuiDeck;
use spec::spec;

const HAIKU_MODEL: &str = "claude-haiku-4-5-20251001";
const HINT: &str = "What's new in DOT Deck v2.0.0 since v1.0.0.";
/// The 2.0.0 entry's text, carrying a token no other screen shows.
const ITEM: &str = "WNLIVE-3b9e: What's new lists what changed after an upgrade.";
/// The real published page the 2.0.0 entry points at.
const PAGE: &str = "whats-new";
/// The 1.5.0 removal's text and its real published page.
const REMOVAL: &str = "WNLIVE-7c41: The old zoom key is removed.";
const REMOVAL_PAGE: &str = "keyboard-shortcuts";
/// The 2.0.0 change whose page does not exist, so only its quoted text can
/// explain it.
const CHANGE: &str = "WNLIVE-5d20: A card can be pinned to the top of the dashboard.";
const MISSING_PAGE: &str = "pinned-cards";
/// How a word of each item's text starts that its explanation cannot do without.
const ANSWERED: [&str; 3] = ["upgrad", "pin", "zoom"];
/// The folder the agent starts in, beside the What's new state file.
const AGENT_FOLDER: &str = "whats-new-agent";
/// How long the agent's boot and turn may take.
const BUDGET: Duration = Duration::from_secs(300);

/// Two 2.0.0 entries and a 1.5.0 removal, in the format of the repository's
/// `whats-new.toml`.
fn write_entries(dir: &Path) -> std::path::PathBuf {
    let path = dir.join("whats-new-live-entries.toml");
    std::fs::write(
        &path,
        format!(
            "[[release]]\nversion = \"2.0.0\"\n\n[[release.entry]]\nkind = \"new\"\ntext = \"{ITEM}\"\npage = \"{PAGE}\"\n\n\
             [[release.entry]]\nkind = \"changed\"\ntext = \"{CHANGE}\"\npage = \"{MISSING_PAGE}\"\n\n\
             [[release]]\nversion = \"1.5.0\"\n\n[[release.entry]]\nkind = \"removed\"\ntext = \"{REMOVAL}\"\npage = \"{REMOVAL_PAGE}\"\ninstead = \"Press z.\"\n"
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

/// What the wrapper logged, for a failure message.
fn logged(log: &Path) -> String {
    std::fs::read_to_string(log).unwrap_or_else(|e| format!("<no log: {e}>"))
}

/// Everything the agent said, lowercased: the text of the assistant turns in
/// the Claude Code transcripts under `home`. The seed is in a user turn, so it
/// is not in this.
fn said(home: &Path) -> String {
    let mut text = String::new();
    let mut dirs = vec![home.join(".claude/projects")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            for line in std::fs::read_to_string(path).unwrap_or_default().lines() {
                let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
                    continue;
                };
                if entry["type"] != "assistant" {
                    continue;
                }
                for block in entry["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "text" {
                        text.push_str(block["text"].as_str().unwrap_or_default());
                        text.push('\n');
                    }
                }
            }
        }
    }
    text.to_lowercase()
}

/// Whether the wrapper logged a run of `dot-agent-deck docs <page>`.
fn ran_docs(log: &Path, page: &str) -> bool {
    std::fs::read_to_string(log).is_ok_and(|text| {
        text.lines()
            .any(|line| line.split_whitespace().take(2).eq(["docs", page]))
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

/// Scenario: The TUI runs as 2.0.0 after 1.0.0 with a 2.0.0 item on the real `whats-new` page, a 2.0.0 change whose page does not exist and a 1.5.0 removal on the real `keyboard-shortcuts` page, and the deck's default command is interactive Claude Code on Haiku. The user opens the list with `W` from the footer hint, presses `a`, and presses Enter on the New Agent form it opens.
/// A Claude pane starts in the deck's own `whats-new-agent` folder with the whole list as its task, runs `dot-agent-deck docs` for both real pages (the build under test, through a logging wrapper first in `PATH`), its card goes Thinking, Working and back to Idle on the dashboard, and its answer covers all three items, the one with no page included.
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

    // Ask your agent starts the agent in a folder of the deck's own, beside
    // the state file. Claude Code asks once whether to trust it, which a real
    // user answers and this unattended run cannot, so it is trusted here.
    let folders: Vec<String> = trust_spellings(dir.path())
        .iter()
        .map(|parent| p(&Path::new(parent).join(AGENT_FOLDER)))
        .collect();
    common::seed_claude_trust_in_home(deck.home_dir(), &folders).expect("trust its folder");

    deck.wait_for_string(HINT);
    deck.send_keys(b"W");
    deck.wait_for_string(REMOVAL);
    deck.send_keys(b"a");
    // The New Agent form, pre-filled with the default
    // agent: Enter starts it as it stands.
    deck.wait_until_grid("the What's new form", |grid| {
        grid.contains("Ask your agent about what's new") && grid.contains(HAIKU_MODEL)
    });
    let start = deck.stream_text().len();
    deck.send_keys(b"\r");

    // The card goes Thinking → Working → Idle after Enter: the agent took the
    // seed and finished its turn on screen.
    assert!(
        common::wait_until(BUDGET, || {
            let stream = deck.stream_text();
            let turn = stream.get(start..).unwrap_or_default();
            common::match_needles_in_order(turn.as_bytes(), &["Thinking", "Working", "Idle"]) == 3
        }),
        "the live Claude card did not go Thinking → Working → Idle after Enter; the wrapper \
         logged:\n{}\n{}",
        logged(&log),
        deck.snapshot_grid()
    );
    // It ran every item's docs command, through the build under test: the
    // seed named both releases' items, not only the one first in the list.
    for page in [PAGE, REMOVAL_PAGE] {
        assert!(
            common::wait_until(Duration::from_secs(10), || ran_docs(&log, page)),
            "the agent never ran `dot-agent-deck docs {page}`; the wrapper logged:\n{}\n{}",
            logged(&log),
            deck.snapshot_grid()
        );
    }
    // Its answer covers every item, the one whose page does not exist too.
    let missing = || {
        let said = said(deck.home_dir());
        let has = |start| {
            said.split(|c: char| !c.is_alphanumeric())
                .any(|word| word.starts_with(start))
        };
        ANSWERED.map(|start| (!has(start)).then_some(start))
    };
    assert!(
        common::wait_until(Duration::from_secs(30), || missing() == [None; 3]),
        "the answer does not mention {:?}; the agent said:\n{}\n{}",
        missing().into_iter().flatten().collect::<Vec<_>>(),
        said(deck.home_dir()),
        deck.snapshot_grid()
    );
    // The agent runs in its folder and is still live.
    let folder = std::fs::canonicalize(dir.path().join(AGENT_FOLDER)).expect("its folder");
    let agents = common::agent_records_on(deck.attach_socket_path());
    assert!(
        agents.iter().any(|record| record
            .cwd
            .as_deref()
            .and_then(|cwd| std::fs::canonicalize(cwd).ok())
            .is_some_and(|cwd| cwd == folder)),
        "no live agent in {}: {:?}",
        folder.display(),
        agents
            .iter()
            .map(|r| (r.id.clone(), r.cwd.clone()))
            .collect::<Vec<_>>()
    );
}
