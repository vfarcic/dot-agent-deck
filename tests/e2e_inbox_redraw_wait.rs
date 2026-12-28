#![cfg(all(feature = "e2e", unix))]

//! PRD #1666 part 3, Q35-18b (`inbox/probe/055`): O1, the doorbell's
//! evidence-refresh nudge waiting for the agent's own redraw. Through the
//! real daemon, doorbell tick and PTY, against the CPR stand-in
//! (`tests/support/cpr_composer.py`), which asks for the cursor position on
//! each size change, gets no answer, and redraws 2 s later; its profile
//! declares 2 s per size change and a 1.5 s margin. The nudges are counted
//! from the doorbell's own debug line, `doorbell evidence-refresh nudge`,
//! and timed by that line's timestamp.
//!
//! `inbox/probe/105` (issue #2467) runs the same stand-in with a client
//! attached that answers its query, as the desktop app's terminal does
//! (`support/cpr_answerer.rs`).
//!
//! What it does not show: that a real Codex or Claude Code redraws within its
//! profile's declared time (M41), or anything about continuing activity, which
//! can keep moving the estimate (A2 §6): every case here is a finite history
//! followed by quiescence.
dot_agent_deck_test_harness::link!();
#[path = "support/cpr_answerer.rs"]
mod cpr_answerer;
#[path = "support/inbox_doorbell.rs"]
mod inbox;

use inbox::*;
use serde_json::json;
use spec::spec;
use std::path::PathBuf;
use std::time::Duration;

/// The stand-in's redraw contract, as its profile declares it.
const PER_SIZE_CHANGE: Duration = Duration::from_millis(2000);
const MARGIN: Duration = Duration::from_millis(1500);
/// The doorbell's debug line for one nudge.
const NUDGE: &str = "doorbell evidence-refresh nudge";
/// Long enough for a nudge, the stand-in's 2 s redraw after it and a ring.
const RING_WAIT: Duration = Duration::from_secs(30);
/// How long to watch for a second nudge after the first: past the estimate
/// the first nudge's own two size changes move (one wait each, plus the
/// margin), with 3 s of scheduling headroom. That is headroom for the
/// controlled timing of these runs, not a bound for every interleaving: the
/// watch starts at the nudge's log line, which precedes its two size
/// changes, and a delay in applying them, or a late stand-in report, moves
/// the estimate later. Within that, the once-per-episode guard is what keeps
/// a second nudge away.
const AFTER_NUDGE: Duration = Duration::from_millis(2 * 2000 + 1500 + 3000);

/// One sandbox daemon with its log at debug for the doorbell.
struct Deck {
    daemon: common::DaemonProc,
    log: PathBuf,
    script: PathBuf,
    _bin: tempfile::TempDir,
}

impl Deck {
    fn new() -> Self {
        let redraw = &dot_agent_deck::doorbell_screen::STANDIN_CPR_PROFILE.redraw;
        assert_eq!(
            (redraw.per_size_change, redraw.margin),
            (PER_SIZE_CHANGE, MARGIN),
            "the stand-in's profile declares its contract"
        );
        let bin = common::harness_tempdir().unwrap();
        let script = bin.path().join("cpr-composer.py");
        std::fs::write(&script, include_str!("support/cpr_composer.py")).unwrap();
        let log = bin.path().join("deck.log");
        let daemon = daemon_unbound(&[
            ("DOT_AGENT_DECK_LOG", log.to_str().unwrap()),
            ("RUST_LOG", "dot_agent_deck::doorbell=debug"),
        ]);
        Deck {
            daemon,
            log,
            script,
            _bin: bin,
        }
    }

    /// Start the CPR stand-in in pane `name`, with `mode`'s variables, and
    /// report it Idle.
    fn stand_in(&self, name: &str, mode: &[(&str, &str)]) -> Pane {
        let base = self.daemon.home().join(name);
        let command = format!(
            "exec python3 '{}' '{}'",
            self.script.display(),
            base.display()
        );
        let mut env = vec![
            json!(["DOT_AGENT_DECK_TEST_COMPOSER_PROFILE", "standin-cpr"]),
            json!(["DOT_AGENT_DECK_TEST_COMPOSER_BINARY", self.script]),
        ];
        env.extend(mode.iter().map(|(k, v)| json!([k, v])));
        let pane = pane_with(
            &self.daemon,
            name,
            json!({"command": common::capability_export_command(&command), "env": env}),
        );
        status(&self.daemon, &pane, "idle", "claude-code");
        pane
    }

    /// Each nudge the doorbell sent `pane`, by its log line's timestamp.
    fn nudges(&self, pane: &Pane) -> Vec<chrono::DateTime<chrono::Utc>> {
        let agent = format!("agent_id={}", pane.agent);
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(NUDGE) && l.split_whitespace().any(|w| w == agent))
            .map(|l| {
                let stamp = l.split_whitespace().next().unwrap();
                chrono::DateTime::parse_from_rfc3339(stamp)
                    .unwrap_or_else(|e| panic!("log timestamp {stamp:?}: {e}"))
                    .with_timezone(&chrono::Utc)
            })
            .collect()
    }

    /// Resize `pane`'s PTY, as a client's terminal resize does.
    fn resize(&self, pane: &Pane, rows: u16, cols: u16) {
        let reply = attach(
            &self.daemon,
            json!({"op": "resize", "id": pane.agent, "rows": rows, "cols": cols}),
        );
        assert_eq!(reply["ok"], true, "resize: {reply}");
    }

    /// Wait for `pane` to submit its doorbell line for `id`.
    fn rings(&self, pane: &Pane, id: &str) {
        assert!(
            common::wait_until(RING_WAIT, || rung_line(pane, id).is_some()),
            "the doorbell must ring for {id}; nudges {:?}; received {:?}",
            self.nudges(pane),
            String::from_utf8_lossy(&bytes(pane))
        );
    }
}

/// Scenario: Start the CPR stand-in Idle, resize its terminal once and queue a task. The stand-in redraws by itself 2 s later, before its estimate, so the deck sends no nudge, and the doorbell then rings into the redrawn screen.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_one_resize_waits_for_the_agents_own_redraw_then_rings() {
    let deck = Deck::new();
    let pane = deck.stand_in("one-resize", &[]);
    deck.resize(&pane, 40, 120);
    let id = enqueue(&deck.daemon, &pane, BODY);
    deck.rings(&pane, &id);
    assert_eq!(
        deck.nudges(&pane).len(),
        0,
        "no nudge before or with the ring"
    );
}

/// Scenario: Start the CPR stand-in Idle, resize its terminal five times back to back through 130, 129, 130, 129 and 130 columns, and queue a task. The stand-in's one redraw 2 s after the first change lands at the final width, so the deck sends no nudge and the doorbell rings.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_a_burst_of_five_resizes_needs_no_nudge() {
    let deck = Deck::new();
    let pane = deck.stand_in("burst", &[]);
    for cols in [130, 129, 130, 129, 130] {
        deck.resize(&pane, 40, cols);
    }
    let id = enqueue(&deck.daemon, &pane, BODY);
    deck.rings(&pane, &id);
    assert_eq!(
        deck.nudges(&pane).len(),
        0,
        "no nudge before or with the ring"
    );
}

/// Scenario: Start a CPR stand-in that never redraws after a size change, Idle; resize its terminal once and queue a task. The deck nudges it once, no earlier than 2 s plus the 1.5 s margin after the resize, and not again in the 8.5 s after that nudge, a window past the estimate its own two size changes move when they're applied promptly, while its screen stays stale, so the task stays queued.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_an_agent_that_never_redraws_is_nudged_once_at_its_estimate() {
    let deck = Deck::new();
    let pane = deck.stand_in("no-redraw", &[("CPR_STANDIN_NO_REDRAW", "1")]);
    let resized = chrono::Utc::now();
    deck.resize(&pane, 40, 120);
    let id = enqueue(&deck.daemon, &pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || !deck.nudges(&pane).is_empty()),
        "the nudge comes due"
    );
    let nudged = deck.nudges(&pane)[0];
    let earliest = resized + chrono::Duration::from_std(PER_SIZE_CHANGE + MARGIN).unwrap();
    assert!(
        nudged >= earliest,
        "nudged at {nudged}, before the estimate's floor {earliest}"
    );
    assert!(
        !common::wait_until(AFTER_NUDGE, || deck.nudges(&pane).len() > 1),
        "once per episode"
    );
    assert!(rung_line(&pane, &id).is_none(), "a stale screen isn't rung");
    state(&deck.daemon, &pane, &id, "queued");
}

/// Scenario: Start a CPR stand-in that never redraws after a size change, Idle; resize its terminal once and queue a task. The deck nudges it once; then resize it again to another width while the task still waits. That resize gets its own nudge, and no third one follows in the 8.5 s after it, so each resize while a task waits gets at most one.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_each_resize_while_a_task_waits_gets_its_nudge() {
    let deck = Deck::new();
    let pane = deck.stand_in("two-resizes", &[("CPR_STANDIN_NO_REDRAW", "1")]);
    deck.resize(&pane, 40, 120);
    let id = enqueue(&deck.daemon, &pane, BODY);
    assert!(
        common::wait_until(RING_WAIT, || !deck.nudges(&pane).is_empty()),
        "the first resize's nudge comes due"
    );
    deck.resize(&pane, 40, 130);
    assert!(
        common::wait_until(RING_WAIT, || deck.nudges(&pane).len() == 2),
        "the second resize gets its own nudge: {:?}",
        deck.nudges(&pane)
    );
    assert!(
        !common::wait_until(AFTER_NUDGE, || deck.nudges(&pane).len() > 2),
        "at most one per resize: {:?}",
        deck.nudges(&pane)
    );
    state(&deck.daemon, &pane, &id, "queued");
}

/// Scenario: Start a CPR stand-in whose start-up screen gives no width witness, Idle, and queue a task with no size change since spawn. The deck nudges it once, as before O1; the stand-in redraws 2 s after the nudge's size change and the doorbell rings.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_a_start_up_without_a_witness_is_nudged_once() {
    let deck = Deck::new();
    let pane = deck.stand_in("start-up", &[("CPR_STANDIN_LATE_WITNESS", "1")]);
    let id = enqueue(&deck.daemon, &pane, BODY);
    deck.rings(&pane, &id);
    assert_eq!(deck.nudges(&pane).len(), 1, "one nudge, as today");
}

/// Scenario: Start a CPR stand-in that answers each size change on its own, asking for the cursor position, waiting 2 s for a reply that never comes and then redrawing at the size it has, as Codex 0.178.0 answered the doorbell's nudge (issue #2940). Resize its terminal four times from 140 columns, each once the stand-in has counted the one before, ending at 120 columns, and queue a task. Its first redraw, 2 s in, shows its width witness at 120 columns while three more waits still hold its input back. The doorbell types nothing until the estimate of those waits has passed, so the line it types is read at once and submitted, where before it typed into the waiting stand-in and gave up on the echo.
#[spec("inbox/probe/055")]
#[test]
fn probe_055_a_redraw_between_two_query_waits_does_not_let_the_ring_in() {
    let deck = Deck::new();
    let pane = deck.stand_in("each-change", &[("CPR_STANDIN_EACH_CHANGE", "1")]);
    let counted = || {
        std::fs::read_to_string(deck.daemon.home().join("each-change.changes"))
            .map_or(0, |text| text.lines().count())
    };
    // One change at a time, each counted before the next, as a nudge's two
    // are 300 ms apart: two signals that arrive together count once.
    for (before, cols) in [130, 120, 130, 120].into_iter().enumerate() {
        deck.resize(&pane, 40, cols);
        assert!(
            common::wait_until(RING_WAIT, || counted() > before),
            "the stand-in counts size change {}",
            before + 1
        );
    }
    let id = enqueue(&deck.daemon, &pane, BODY);
    deck.rings(&pane, &id);
}

/// Scenario: Start the CPR stand-in Idle in two panes, one reported as Claude Code and one as Codex, each with a test-owned client attached that answers cursor position queries as the desktop app's terminal does. Resize each pane, so the stand-in asks for the cursor position and the client's reply reaches it as input, then queue a task: the doorbell rings into each pane, where before issue #2467 the reply counted as the person touching the box and, with no check possible on this pane, held the task queued for the pane's life.
#[spec("inbox/probe/105")]
#[test]
fn probe_105_a_clients_cursor_reply_does_not_hold_the_doorbell() {
    let deck = Deck::new();
    for agent_type in ["claude-code", "codex"] {
        let pane = deck.stand_in(&format!("client-reply-{agent_type}"), &[]);
        if agent_type != "claude-code" {
            status(&deck.daemon, &pane, "idle", agent_type);
        }
        let record = attach(&deck.daemon, json!({"op": "list-agents"}))["agent_records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == pane.agent.as_str())
            .cloned()
            .unwrap();
        let answerer = cpr_answerer::CprAnswerer::attach(
            deck.daemon.attach_socket(),
            &pane.agent,
            record["rows"].as_u64().unwrap() as u16,
            record["cols"].as_u64().unwrap() as u16,
        );
        answerer.resize(40, 120);
        deck.resize(&pane, 40, 120);
        assert!(
            common::wait_until(RING_WAIT, || answerer.answered() >= 1
                && bytes(&pane).ends_with(b"R")),
            "{agent_type}: the client answers the stand-in's query and the reply reaches it \
             (answered {}, received {:?})",
            answerer.answered(),
            String::from_utf8_lossy(&bytes(&pane))
        );
        let id = enqueue(&deck.daemon, &pane, BODY);
        deck.rings(&pane, &id);
    }
}
