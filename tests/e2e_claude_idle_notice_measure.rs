#![cfg(all(feature = "e2e", feature = "e2e-live", unix))]

//! What the installed Claude Code draws right above its empty box while it
//! is idle, at the widths of ordinary panes, and what the deck's screen
//! profile makes of it. A press waits for as long as the profile can't read
//! that box as empty, so a notice Claude keeps there must not be taken for a
//! list. The recordings chosen from these runs are committed under
//! `tests/fixtures/claude-inbox/idle-notices/`.
dot_agent_deck_test_harness::link!();
#[path = "support/installed_agent.rs"]
mod installed;

use dot_agent_deck::doorbell_screen::{CLAUDE_PROFILE, Grid};
use serde_json::Value;
use spec::spec;
use std::time::Duration;

/// Record one launch at `rows`×`cols` and judge every point of it.
fn idle_notices(rows: u16, cols: u16) {
    skip_unless!(common::check_claude_available());
    let Some(claude) = installed::or_skip(installed::claude()) else {
        return;
    };
    let root = tempfile::Builder::new()
        .prefix("dad-claude-release-measure-")
        .tempdir_in("/var/tmp")
        .unwrap()
        .keep();
    let output = root.join("capture");
    installed::write_lookup(&root);
    for (name, source) in [
        (
            "measure.py",
            include_str!("support/claude_release_measure.py"),
        ),
        (
            "idle_notice.py",
            include_str!("support/claude_idle_notice_measure.py"),
        ),
    ] {
        std::fs::write(root.join(name), source).unwrap();
    }
    let command = format!(
        "exec python3 '{}' idle-notice '{}' {rows} {cols}",
        root.join("idle_notice.py").display(),
        output.display()
    );
    let deck = common::TuiDeck::builder()
        .with_env("PATH", claude.path.clone())
        .with_env(
            "PYTHONPATH",
            std::env::var("PYTHONPATH").unwrap_or_default(),
        )
        .with_pty_size(220, 60)
        .with_imported_claude_credentials()
        .with_claude_trust_workdir()
        .with_continue_session("idle-notice", command)
        .launch_with_fixture("minimal");
    let failed = root.join("launcher-error.json");
    let finished = common::wait_until(Duration::from_secs(165), || {
        output.join("done").exists() || failed.exists()
    });
    eprintln!("evidence: {}", output.display());
    assert!(
        finished && !failed.exists(),
        "the recording did not finish: {}\n{}",
        std::fs::read_to_string(&failed).unwrap_or_default(),
        deck.snapshot_grid()
    );
    drop(deck);
    let read_json = |name: &str| -> Value {
        serde_json::from_slice(&std::fs::read(output.join(name)).unwrap()).unwrap()
    };
    let (result, index) = (read_json("result.json"), read_json("index.json"));
    let bytes = std::fs::read(output.join("trace.bin")).unwrap();
    claude.assert_recorded(&result, &output);

    let mut wrong = Vec::new();
    for notice in result["notices"].as_array().unwrap() {
        let point = notice["point"].as_str().unwrap();
        let end = index["points"][point].as_u64().unwrap() as usize;
        let grid = grid_at(&bytes, &index, end);
        // Every point but these has an empty box and no list over it, and
        // below its smallest width the profile reads no box as empty.
        let expected = grid.cols >= CLAUDE_PROFILE.min_cols
            && !["draft-", "list-", "rows-"]
                .iter()
                .any(|with_text| point.starts_with(with_text));
        let read = CLAUDE_PROFILE.empty_and_ready(&grid);
        let line = format!(
            "{point} ({rows} rows, {} columns): reads empty={read}, expected {expected}, ready={}; above the box {} under {}",
            notice["cols"],
            (CLAUDE_PROFILE.ready)(&grid),
            notice["above"],
            notice["over_it"]
        );
        eprintln!("{line}");
        if read != expected {
            wrong.push(line);
        }
    }
    eprintln!("turns {}, tip shown {}", result["turns"], result["tip"]);
    assert!(
        result["error"].is_null(),
        "the recording stopped early: {}; {}",
        result["error"],
        output.display()
    );
    assert!(
        wrong.is_empty(),
        "Claude Code {}'s box must read empty under what Claude draws above it, and only then; {}\n{}",
        claude.release,
        output.display(),
        wrong.join("\n")
    );
}

/// The screen after `end` bytes, each resize applied at its place.
fn grid_at(bytes: &[u8], index: &Value, end: usize) -> Grid {
    let size = |v: &Value| v.as_u64().unwrap() as u16;
    let mut parser = dot_agent_deck::vt_grid::parser(size(&index["rows"]), size(&index["cols"]), 0);
    let mut from = 0;
    for edge in index["edges"].as_array().unwrap() {
        let at = edge["off"].as_u64().unwrap() as usize;
        if at >= end {
            break;
        }
        parser.process(&bytes[from..at]);
        parser.screen_mut().set_size(
            size(&edge["rows"]).try_into().unwrap(),
            size(&edge["cols"]).try_into().unwrap(),
        );
        from = at;
    }
    parser.process(&bytes[from..end]);
    Grid::of(parser.screen(), end as u64)
}

/// Scenario: Start a real Haiku Claude Code in a pane of 24 rows and 80 columns, wait out its start-up hint, give it one short prompt and leave it idle until it shows its tip above the empty box, then type a letter, a command filter and a slash there, and repeat that at 100, 120 and 145 columns. The box reads empty whenever nothing is in it, whatever notice is above it, and never with text or a command list.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_live_idle_notices_leave_the_box_empty_at_80_columns() {
    idle_notices(24, 80);
}

/// Scenario: The same real Claude Code session, started at 30 rows and 100 columns: the box reads empty under its start-up hint and its idle tip, and never with text or a command list.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_live_idle_notices_leave_the_box_empty_at_100_columns() {
    idle_notices(30, 100);
}

/// Scenario: The same real Claude Code session, started at 40 rows and 120 columns: the box reads empty under its start-up hint and its idle tip, and never with text or a command list.
#[spec("inbox/doorbell/069")]
#[test]
fn doorbell_069_live_idle_notices_leave_the_box_empty_at_120_columns() {
    idle_notices(40, 120);
}
