#![cfg(all(feature = "e2e", unix))]

//! PTY-attached coverage for an orchestration role whose command dies at
//! spawn (issue #1965 Part 2).
//!
//! The reported case: the `mixed` orchestration's reviewer (`devbox run
//! pi-sol`) exited at once because Pi's extension failed to load, and the TUI
//! showed a `No agent` card titled `pane-__dead` that disappeared when
//! selected, with no word of which role died or why. The daemon now reports
//! the exited role with its exit code and last output, and the card says so.
//!
//! Lane 1 (`cargo test-e2e`): both roles are stand-ins (`cat`, and a `sh` that
//! prints a sentinel and exits 7), no agent and no credential.

dot_agent_deck_test_harness::link!();

use std::time::Duration;

use common::TuiDeck;
use spec::spec;

/// The line the dying role prints before it exits, unique to this test.
const SENTINEL: &str = "ended-role-sentinel-1965";

/// Drop every whitespace run, so a needle that straddles a wrap column in a
/// PTY snapshot still matches.
fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The production new-pane flow: `Ctrl+n` → confirm dir → Right ×2 (past
/// No mode) selects the `[Orch: demo-orch]` chip → Enter → Enter.
fn open_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e");
    deck.send_keys(b" ");
    deck.wait_for_string("No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; Right ×2 passes No mode to the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C");
    deck.send_keys(b"\r");
    deck.send_keys(b"\r");
}

/// What the daemon's `ListAgents` reply says about exited roles.
fn ended_roles(deck: &TuiDeck) -> Option<Vec<dot_agent_deck::ended_role::EndedRole>> {
    common::attach_request_on(
        deck.attach_socket_path(),
        &dot_agent_deck::daemon_protocol::AttachRequest::ListAgents,
    )
    .ok()
    .and_then(|response| response.ended_roles)
}

/// Scenario: Open the two-role `demo-orch` orchestration from the TUI, whose
/// reviewer role's command prints a sentinel line and exits with code 7 at
/// once. The reviewer's card reads `Exited`, says its command exited with code
/// 7 and shows the sentinel under `Last output:`, instead of a `No agent` card
/// titled `pane-__dead`. Pressing the card's number in command mode says
/// `reviewer exited: its command exited (code 7)` and keeps the card.
#[spec("orchestration/ended-role/001")]
#[test]
fn ended_role_001_a_role_that_dies_at_spawn_says_why_on_its_card() {
    let deck = TuiDeck::builder().launch_with_fixture("ended-role-at-spawn");
    deck.wait_for_string("No active agents");
    open_orchestration(&deck);

    let wanted = squeeze("its command exited (code 7)");
    let shown = common::wait_until(Duration::from_secs(30), || {
        let grid = squeeze(&deck.snapshot_grid());
        grid.contains(&wanted) && grid.contains("Exited") && grid.contains(SENTINEL)
    });
    let grid = deck.snapshot_grid();
    assert!(
        shown,
        "the reviewer's card never said it exited with code 7 and showed its last output.\n\
         The daemon's ended roles: {:?}\nFinal grid:\n{grid}",
        ended_roles(&deck)
    );
    assert!(
        squeeze(&grid).contains("reviewer"),
        "the card names the role.\nFinal grid:\n{grid}"
    );
    assert!(
        !grid.contains("pane-__dead"),
        "the card is not titled with a truncated synthetic id.\nFinal grid:\n{grid}"
    );

    // Selecting the card (command mode, then its number) says which role
    // exited and why, and keeps the card rather than removing it as stale.
    deck.send_keys(b"\x04");
    deck.send_keys(b"2");
    let said = squeeze("reviewer exited: its command exited (code 7)");
    let selected = common::wait_until(Duration::from_secs(10), || {
        squeeze(&deck.snapshot_grid()).contains(&said)
    });
    let grid = deck.snapshot_grid();
    assert!(
        selected,
        "selecting the reviewer's card did not say why it exited.\nFinal grid:\n{grid}"
    );
    assert!(
        grid.contains("Exited") && !grid.contains("Removed stale agent"),
        "the reviewer's card was removed instead of kept.\nFinal grid:\n{grid}"
    );
}

/// Write the `ended-role-after-work` fixture's two stand-ins into the deck's
/// work dir: `worker.sh`, which reports a session and a tool through the
/// deck's own hook and exits 7 once `exit-now` exists, and `claude`, which
/// never reports.
fn write_counted_roles(deck: &TuiDeck) {
    let bin = common::contained_deck_binary()
        .to_str()
        .expect("the contained deck path is UTF-8");
    let worker = format!(
        "#!/bin/sh\n{}{}while [ ! -e exit-now ]; do sleep 0.2; done\nexit 7\n",
        common::claude_hook_line(
            bin,
            r#"{"hook_event_name":"SessionStart","session_id":"counted-worker"}"#,
        ),
        common::claude_hook_line(
            bin,
            r#"{"hook_event_name":"PreToolUse","session_id":"counted-worker","tool_name":"Bash"}"#,
        ),
    );
    for (name, body) in [
        ("worker.sh", worker.as_str()),
        ("claude", "#!/bin/sh\nexec cat\n"),
    ] {
        use std::os::unix::fs::PermissionsExt;
        let path = deck.workdir().join(name);
        std::fs::write(&path, body).expect("write a stand-in role");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make the stand-in executable");
    }
}

/// The TUI's stats bar row, if it is drawn.
fn stats_bar(deck: &TuiDeck) -> String {
    deck.snapshot_grid()
        .lines()
        .find(|line| line.contains(" active"))
        .unwrap_or_default()
        .to_string()
}

/// The title row of `role`'s card, where its type and status are.
fn card_title(deck: &TuiDeck, role: &str) -> String {
    let needle = format!("\u{b7} {role}");
    deck.snapshot_grid()
        .lines()
        .find(|line| line.contains(&needle))
        .unwrap_or_default()
        .to_string()
}

/// Scenario: Open an orchestration whose worker role reports a session and a
/// running tool through the deck's hook, so its card reads Working and the
/// stats bar counts it. Then the worker's command exits with code 7: its card
/// turns into the `Exited` card, and the stats bar no longer counts a working
/// agent, as the desktop app's counts do not.
#[spec("orchestration/ended-role/002")]
#[test]
fn ended_role_002_the_stats_bar_stops_counting_a_role_that_exited() {
    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .launch_with_fixture("ended-role-after-work");
    write_counted_roles(&deck);
    deck.wait_for_string("No active agents");
    open_orchestration(&deck);

    assert!(
        common::wait_until(Duration::from_secs(30), || {
            stats_bar(&deck).contains("1 working")
        }),
        "the stats bar never counted the working role.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
    let before = stats_bar(&deck);

    std::fs::write(deck.workdir().join("exit-now"), "").expect("tell the worker to exit");
    let wanted = squeeze("its command exited (code 7)");
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            squeeze(&deck.snapshot_grid()).contains(&wanted)
        }),
        "the worker's card never said it exited.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        common::wait_until(Duration::from_secs(5), || {
            let bar = stats_bar(&deck);
            !bar.is_empty() && !bar.contains("working")
        }),
        "the stats bar still counts the role that exited (before it exited: `{before}`).\n\
         Final grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Open an orchestration with a role that runs a command named
/// `claude` which never reports to the deck, as Claude Code without the
/// deck's hooks, and one that runs `cat`. The first card reads `ClaudeCode`
/// and `Idle` and is counted as idle in the stats bar; the second reads `No
/// agent` and is not counted. The desktop app shows the same words for both.
#[spec("dashboard/pane/018")]
#[test]
fn pane_018_an_agent_that_never_reports_reads_its_type_and_idle() {
    let deck = TuiDeck::builder()
        .with_pty_size(160, 45)
        .launch_with_fixture("ended-role-after-work");
    write_counted_roles(&deck);
    deck.wait_for_string("No active agents");
    open_orchestration(&deck);

    let shown = common::wait_until(Duration::from_secs(30), || {
        let quiet = card_title(&deck, "quiet");
        quiet.contains("ClaudeCode") && quiet.contains("Idle")
    });
    let grid = deck.snapshot_grid();
    assert!(
        shown,
        "the role that never reports must read its type and Idle.\nFinal grid:\n{grid}"
    );
    let cat = card_title(&deck, "orchestrator");
    assert!(
        cat.contains("No agent") && !cat.contains("Idle"),
        "a command that is no agent reads No agent: `{cat}`\nFinal grid:\n{grid}"
    );
    assert!(
        common::wait_until(Duration::from_secs(30), || {
            let bar = stats_bar(&deck);
            bar.contains("2 active") && bar.contains("1 working") && bar.contains("1 idle")
        }),
        "the stats bar counts the two agents and not `cat`: `{}`",
        stats_bar(&deck)
    );
}
