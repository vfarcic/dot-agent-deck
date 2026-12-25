#![cfg(all(feature = "e2e", unix))]

//! An agent that waits at its folder-trust question, before its session
//! starts and any hook of its runs, shows Needs Input. The stand-ins replay
//! the OSC 7501 bytes measured on the real agents and print none of the card's
//! words, so assertions read the dashboard card
//! (`tests/e2e_startup_trust_live.rs` has the real agents).

dot_agent_deck_test_harness::link!();

use common::TuiDeck;
use spec::spec;
use std::time::Duration;

const QUESTION: &str = "Trust this folder?";
const WAIT: Duration = Duration::from_secs(20);

struct Pane {
    deck: TuiDeck,
}

impl Pane {
    /// Start `command` in a pane and go to the dashboard once it has reached
    /// `marker`, a file the stand-in writes.
    fn launch(command: &str, marker: &str) -> Self {
        let deck = TuiDeck::builder()
            .without_agent_credentials()
            .with_pty_size(200, 50)
            .with_env(
                "TRUST_TEST_DECK_BIN",
                common::contained_deck_binary().display().to_string(),
            )
            .with_env("TRUST_TEST_SESSION_DELAY", "3")
            .with_continue_session("", command)
            .launch_with_fixture("startup-trust");
        deck.wait_for_string("[Command Mode Ctrl+D]");
        let pane = Self { deck };
        pane.reached(marker);
        pane.deck.send_bytes(b"\x04");
        pane.deck.wait_for_string("Dir:");
        pane
    }

    fn reached(&self, marker: &str) {
        assert!(
            common::wait_for_path(&self.deck.workdir().join(marker), WAIT),
            "the stand-in never wrote {marker}:\n{}",
            self.deck.snapshot_grid()
        );
    }

    fn shows(&self, moment: &str, want: impl Fn(&str) -> bool) {
        assert!(
            self.deck.wait_for_grid_predicate_within(WAIT, &want),
            "{moment}:\n{}",
            self.deck.snapshot_grid()
        );
    }

    fn asks(&self) {
        self.shows("the card should say the agent waits at trust", |grid| {
            grid.contains("Needs Input") && grid.contains(QUESTION)
        });
    }

    /// What reached the stand-in as input, the answer to its query left out.
    fn typed(&self) -> Vec<u8> {
        std::fs::read(self.deck.workdir().join("input.bytes")).unwrap_or_default()
    }

    /// Type `key` at the agent in its pane, then go back to the dashboard.
    fn answer(&self, key: u8) {
        assert_eq!(
            self.typed(),
            b"",
            "the deck typed at the trust question on its own"
        );
        self.deck.send_bytes(b"1");
        self.deck.wait_for_string("[Command Mode Ctrl+D]");
        self.deck.send_bytes(&[key]);
        assert!(
            common::wait_until(WAIT, || self.typed() == [key]),
            "only the user's own key reaches the question, got {:?}",
            self.typed()
        );
    }
}

/// Scenario: Claude Code starts in a folder it has not started in before and waits at its trust question, reporting it only once the daemon has answered its query. The user sees Needs Input and "Trust this folder?" on its card, and the deck types nothing at the question. The user opens the pane and trusts the folder: the card leaves Needs Input at once, before the session starts, and is the same one card once it has.
#[spec("startup-trust/card/001")]
#[test]
fn startup_trust_card_001_claude_code_waits_at_trust_until_the_user_answers() {
    let pane = Pane::launch("./claude", "asked");
    pane.asks();
    assert!(
        pane.deck.workdir().join("reply.bytes").exists(),
        "the daemon answered the agent's query"
    );
    pane.answer(b'y');
    pane.deck.send_bytes(b"\x04");
    pane.shows("the answer should clear the question", |grid| {
        !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
    assert!(
        !pane.deck.workdir().join("session-started").exists(),
        "the card cleared on the answer, not on the session that follows it"
    );
    pane.reached("session-started");
    pane.shows("the started session should be one idle card", |grid| {
        grid.matches("Dir:").count() == 1 && grid.contains("Idle") && !grid.contains(QUESTION)
    });
    assert_eq!(
        pane.typed(),
        b"y",
        "the deck's answer to the query is not typing"
    );
}

/// Scenario: Claude Code waits at its trust question and the user declines it in the pane, which ends the agent. No card is left saying it waits for an answer.
#[spec("startup-trust/card/002")]
#[test]
fn startup_trust_card_002_declining_trust_leaves_no_question() {
    let pane = Pane::launch("./claude", "asked");
    pane.asks();
    pane.answer(b'n');
    pane.shows("a declined question should be gone", |grid| {
        !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
    pane.deck.send_bytes(b"\x04");
    pane.shows("the dashboard should still have its card", |grid| {
        grid.contains("Dir:") && !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
}

/// Scenario: Codex waits at its own folder-trust question, which it reports without asking its terminal first. The user sees Needs Input and "Trust this folder?" on its card, trusts the folder in the pane, and the card leaves Needs Input.
#[spec("startup-trust/card/003")]
#[test]
fn startup_trust_card_003_codex_waits_at_trust_until_the_user_answers() {
    let pane = Pane::launch("./codex", "asked");
    pane.asks();
    pane.answer(b'y');
    pane.deck.send_bytes(b"\x04");
    pane.shows("the answer should clear the question", |grid| {
        !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
}

/// Scenario: Claude Code starts in a folder it already trusts, held before it reports anything until the user is on the dashboard. Its card reads Idle once the session started, and shows neither Needs Input nor the trust question on the way there or in the second after.
#[spec("startup-trust/card/004")]
#[test]
fn startup_trust_card_004_a_trusted_folder_shows_no_question() {
    let pane = Pane::launch("./claude --trusted", "launched");
    let asked = std::cell::Cell::new(false);
    let started = pane.deck.workdir().join("session-started");
    std::fs::write(pane.deck.workdir().join("go"), "").expect("let the stand-in start");
    pane.shows("the session's card should be idle", |grid| {
        asked.set(asked.get() || grid.contains("Needs Input") || grid.contains(QUESTION));
        asked.get() || (started.exists() && grid.contains("Idle"))
    });
    assert!(
        !asked.get(),
        "a trusted folder asked on the way to its session:\n{}",
        pane.deck.snapshot_grid()
    );
    assert!(
        !pane
            .deck
            .wait_for_grid_predicate_within(Duration::from_secs(1), |grid| {
                grid.contains("Needs Input") || grid.contains(QUESTION)
            }),
        "a trusted folder asks nothing:\n{}",
        pane.deck.snapshot_grid()
    );
}

/// Scenario: Claude Code waits at its trust question and its process is killed, so it never takes the question back. The card stops saying it waits for an answer, since there is nothing left to answer.
#[spec("startup-trust/card/005")]
#[test]
fn startup_trust_card_005_an_agent_killed_at_the_question_leaves_none() {
    let pane = Pane::launch("./killable/claude", "asked");
    pane.asks();
    let pid = std::fs::read_to_string(pane.deck.workdir().join("agent.pid"))
        .expect("the stand-in wrote its pid")
        .trim()
        .parse::<libc::pid_t>()
        .expect("a pid");
    // SAFETY: signals the stand-in this test started.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    pane.shows("a dead agent asks nothing", |grid| {
        grid.contains("Dir:") && !grid.contains("Needs Input") && !grid.contains(QUESTION)
    });
}
