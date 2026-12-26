#![cfg(feature = "e2e")]

//! PRD #89 Phase 2 — L2 (real-binary PTY) coverage for *auto-restore on
//! startup*.
//!
//! Phase 1 made the saved-session snapshot continuously fresh; Phase 2 makes
//! restoring it UNCONDITIONAL on every TUI startup — no `--continue` flag.
//! Precedence: try daemon hydration first; if hydration produced any panes the
//! daemon state wins and snapshot restore is skipped; if hydration produced
//! zero panes (fresh daemon / crash recovery), load and apply the disk
//! snapshot; if both are empty, land at an empty dashboard.
//!
//! These tests drive the REAL binary through a PTY with `DOT_AGENT_DECK_SESSION`
//! redirected to a test-owned path. No LLM tokens are spent — restored/spawned
//! panes run `sleep 600` (Agent: none).
//!
//! Decision 6: gated behind the `e2e` feature so `cargo test-fast` never
//! compiles it.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::path::Path;
use std::time::Duration;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{DOT_AGENT_DECK_PANE_ID, TabMembership};
use dot_agent_deck::daemon_protocol::AttachRequest;
use dot_agent_deck::event::AgentType;
use spec::spec;

/// The `DOT_AGENT_DECK_PANE_ID` of the live orchestration role `role` on the
/// daemon behind `attach_socket`, once it is registered.
fn role_pane(attach_socket: &Path, role: &str) -> Option<String> {
    common::agent_records_on(attach_socket)
        .into_iter()
        .find(|record| {
            matches!(
                &record.tab_membership,
                Some(TabMembership::Orchestration { role_name, .. }) if role_name == role
            )
        })
        .and_then(|record| record.pane_id_env)
}

/// Wait up to `timeout` for a message containing `needle` to be posted to the
/// inbox of orchestration role `role` (PRD #1666: the deck posts the replayed
/// orchestrator prompt to the start role's inbox rather than typing it).
fn wait_for_role_inbox(attach_socket: &Path, role: &str, needle: &str, timeout: Duration) -> bool {
    common::wait_until(timeout, || {
        role_pane(attach_socket, role)
            .is_some_and(|pane| inbox_view::count_containing(attach_socket, &pane, needle) > 0)
    })
}

/// Stage a saved-session `session.toml` at `session_file` describing each
/// `(name, command)` pane, all rooted at `dir` (which must already exist on
/// disk so the restore path's dir-exists check does not skip them). Hand-rolled
/// TOML mirroring `dot_agent_deck::config::SavedPane` — the multi-pane analogue
/// of the harness's private `write_continue_session_file`, but usable WITHOUT
/// `--continue` (we write only the file; the launch passes no flag).
fn stage_session_snapshot(session_file: &Path, dir: &Path, panes: &[(&str, &str)]) {
    let dir = dir.to_str().expect("snapshot dir is UTF-8");
    let mut s = String::new();
    for (name, command) in panes {
        s.push_str("[[panes]]\n");
        s.push_str(&format!("dir = \"{}\"\n", toml_basic_escape(dir)));
        s.push_str(&format!("name = \"{}\"\n", toml_basic_escape(name)));
        s.push_str(&format!("command = \"{}\"\n\n", toml_basic_escape(command)));
    }
    std::fs::write(session_file, s).expect("write staged session.toml");
}

/// TOML basic-string escape for the values we embed (filesystem paths and pane
/// names). Backslash and double-quote were enough while every staged value was
/// a Linux tempdir path or a `restored-*` name, but `session/restore/015`
/// deliberately stages a pane name carrying an ESC, a CR and an LF — every one
/// of which is *invalid* raw inside a TOML basic string, so the snapshot would
/// not parse and the test would silently stage nothing. Follow TOML 1.0: the
/// named escapes for `\b`/`\t`/`\n`/`\f`/`\r`/`\\`/`"`, and `\uXXXX` for the
/// remaining C0 controls plus DEL. Mirrors the harness's private `toml_escape`.
fn toml_basic_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\u{0008}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{000c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            other => out.push(other),
        }
    }
    out
}

/// Hand-stage a `session.toml` describing a SINGLE saved pane that carries an
/// `[panes.orchestration]` block, using the EXACT serialized key names the coder
/// pinned for `OrchestrationSnapshot` (`version` / `roles` / `start_role_index`
/// / `orchestrator_prompt` / `config_name` / `project_path` /
/// `started_role_indices`). The daemon-empty restore path consumes this to
/// rebuild the orchestration tab (008) or to detect drift and fall back (009).
#[allow(clippy::too_many_arguments)]
fn stage_orchestration_snapshot(
    session_file: &Path,
    dir: &Path,
    pane_name: &str,
    command: &str,
    roles: &[&str],
    start_role_index: usize,
    orchestrator_prompt: &str,
    config_name: &str,
    project_path: &Path,
    started_role_indices: &[usize],
    // PRD #89 review-fix F4: an optional user-typed orchestration tab title
    // (`Tab::Orchestration.name`). `OrchestrationSnapshot` carries no
    // `display_title` field yet, but it sets no `#[serde(deny_unknown_fields)]`,
    // so an extra key here parses (ignored) today and is consumed once the coder
    // adds the field + capture + restore threading. `None` omits the key (the
    // pre-F4 behavior the existing callers rely on).
    display_title: Option<&str>,
) {
    let dir = dir.to_str().expect("snapshot dir is UTF-8");
    let project_path = project_path.to_str().expect("project_path is UTF-8");
    let roles_list = roles
        .iter()
        .map(|r| format!("\"{}\"", toml_basic_escape(r)))
        .collect::<Vec<_>>()
        .join(", ");
    let started_list = started_role_indices
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let mut s = String::new();
    s.push_str("[[panes]]\n");
    s.push_str(&format!("dir = \"{}\"\n", toml_basic_escape(dir)));
    s.push_str(&format!("name = \"{}\"\n", toml_basic_escape(pane_name)));
    s.push_str(&format!("command = \"{}\"\n\n", toml_basic_escape(command)));
    s.push_str("[panes.orchestration]\n");
    s.push_str("version = 1\n");
    s.push_str(&format!("roles = [{roles_list}]\n"));
    s.push_str(&format!("start_role_index = {start_role_index}\n"));
    s.push_str(&format!(
        "orchestrator_prompt = \"{}\"\n",
        toml_basic_escape(orchestrator_prompt)
    ));
    s.push_str(&format!(
        "config_name = \"{}\"\n",
        toml_basic_escape(config_name)
    ));
    s.push_str(&format!(
        "project_path = \"{}\"\n",
        toml_basic_escape(project_path)
    ));
    s.push_str(&format!("started_role_indices = [{started_list}]\n"));
    if let Some(title) = display_title {
        s.push_str(&format!(
            "display_title = \"{}\"\n",
            toml_basic_escape(title)
        ));
    }
    std::fs::write(session_file, s).expect("write staged orchestration session.toml");
}

/// The `version` and `started_role_indices` of the single orchestration block in
/// the saved session at `session_file`, read through the deck's own schema.
fn saved_started_roles(session_file: &Path) -> (u32, Vec<usize>) {
    let text = std::fs::read_to_string(session_file).expect("read the saved session");
    let session: dot_agent_deck::config::SavedSession =
        toml::from_str(&text).unwrap_or_else(|e| panic!("parse the saved session: {e}\n{text}"));
    let block = session
        .panes
        .iter()
        .find_map(|pane| pane.orchestration.clone())
        .unwrap_or_else(|| panic!("the saved session carries no orchestration block:\n{text}"));
    (block.version, block.started_role_indices)
}

/// Write an orchestration `.dot-agent-deck.toml` into `project_dir`: a single
/// `[[orchestrations]]` named `config_name` whose roles are `(name, command)`
/// pairs in order, with the role at `start_idx` flagged `start = true`. The
/// staged snapshot's `config_name` + `project_path` point here so the restore
/// branch can re-resolve the `OrchestrationConfig` (008), or — when the names
/// no longer match — detect drift (009).
fn write_orchestration_config(
    project_dir: &Path,
    config_name: &str,
    roles: &[(&str, &str)],
    start_idx: usize,
) {
    let mut s = String::new();
    s.push_str("[[orchestrations]]\n");
    s.push_str(&format!(
        "name = \"{}\"\n\n",
        toml_basic_escape(config_name)
    ));
    for (i, (name, command)) in roles.iter().enumerate() {
        s.push_str("[[orchestrations.roles]]\n");
        s.push_str(&format!("name = \"{}\"\n", toml_basic_escape(name)));
        s.push_str(&format!("command = \"{}\"\n", toml_basic_escape(command)));
        if i == start_idx {
            s.push_str("start = true\n");
        }
        s.push('\n');
    }
    std::fs::write(project_dir.join(".dot-agent-deck.toml"), s)
        .expect("write orchestration .dot-agent-deck.toml");
}

/// Write an orchestration `.dot-agent-deck.toml` whose single orchestration
/// `config_name` has an EXPLICIT empty role list (`roles = []`). Unlike
/// [`write_orchestration_config`], which emits `[[orchestrations.roles]]`
/// array-of-tables (so an empty slice would omit the required `roles` key and
/// fail to deserialize), this writes the inline empty array so the config LOADS
/// with zero roles — `load_project_config` runs no `config_validation`, so the
/// re-resolved `OrchestrationConfig` is structurally valid but role-less. That
/// is exactly the un-validated, whittled-down config the F2 restore path must
/// survive (drift + plain-pane fallback) instead of indexing an empty
/// `role_pane_ids` at the start-role cursor and panicking at startup.
fn write_zero_role_orchestration_config(project_dir: &Path, config_name: &str) {
    let mut s = String::new();
    s.push_str("[[orchestrations]]\n");
    s.push_str(&format!("name = \"{}\"\n", toml_basic_escape(config_name)));
    s.push_str("roles = []\n");
    std::fs::write(project_dir.join(".dot-agent-deck.toml"), s)
        .expect("write zero-role orchestration .dot-agent-deck.toml");
}

/// Write a recorder "agent" script into `project_dir` and return its ABSOLUTE
/// path (to use as a role command). The script records that it started, self-
/// posts a synthetic `SessionStart` via the real `dot-agent-deck hook` path (the
/// readiness signal the orchestrator-prompt delivery gate waits on), then
/// appends every stdin line it receives to an ABSOLUTE `record-<role>.log` under
/// `project_dir` — so a replayed prompt surfaces as a recorded line, immune to
/// PTY echo AND independent of the role pane's working directory. The same
/// recorder shape as the authoring-agent shims in `e2e_scheduler_manager.rs`.
fn write_recorder_agent(project_dir: &Path, role: &str) -> String {
    let bin = env!("CARGO_BIN_EXE_dot-agent-deck");
    let script_path = project_dir.join(format!("agent-{role}.sh"));
    let started = project_dir.join(format!("started-{role}.log"));
    let record = project_dir.join(format!("record-{role}.log"));
    let body = format!(
        "#!/bin/sh\n\
         echo started >> \"{started}\"\n\
         {hook}\
         while IFS= read -r l; do printf '%s\\n' \"$l\" >> \"{record}\"; done\n",
        started = started.display(),
        record = record.display(),
        hook = common::claude_session_start_line(bin, &format!("restore-{role}")),
    );
    std::fs::write(&script_path, body).expect("write recorder agent script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod recorder agent script");
    }
    script_path
        .to_str()
        .expect("recorder script path is UTF-8")
        .to_string()
}

/// Scenario: Stage a `session.toml` describing two dashboard panes (`r-alpha`,
/// `r-beta`, both `sleep 600`) at the path `DOT_AGENT_DECK_SESSION` points to,
/// then launch the deck against a fresh (empty) daemon with NO `--continue`
/// flag. Auto-restore must recreate both saved panes as dashboard cards, under
/// their saved names, without any flag — the snapshot load in `run_tui` is
/// unconditional since PRD #89 Phase 2, so a dashboard still reading "No active
/// sessions" (or showing only one of the two) is a regression.
#[spec("session/restore/001")]
#[test]
fn restore_001_no_flag_startup_restores_panes_from_snapshot() {
    // A test-owned snapshot dir the deck's `session_path()` reads via
    // `DOT_AGENT_DECK_SESSION`. It also doubles as the restored panes' working
    // directory — it exists on disk, so the restore path's `dir.is_dir()` guard
    // keeps both panes (rather than skipping them as missing-dir).
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_session_snapshot(
        &session_file,
        session_dir.path(),
        &[("r-alpha", "sleep 600"), ("r-beta", "sleep 600")],
    );

    // No `--continue` — `launch_with_fixture` only passes the flag when a
    // `with_continue_session(...)` was staged, which it was not. The daemon
    // this deck lazy-spawns is brand new (empty), so hydration yields nothing
    // and the disk snapshot is the only possible source of panes.
    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");

    // After Phase 2, both saved panes auto-restore as dashboard cards, and both
    // names must be readable on the cards themselves.
    //
    // The names are deliberately SHORT. Cards render `<type> · <name>` and the
    // dashboard truncates the name to the card width (the same truncation the
    // OpenCode-badge assertion further down this file documents at length): with
    // the embedded pane column taking two thirds of the row, a card fits about
    // ten characters of name, so the original `restored-alpha` / `restored-beta`
    // rendered as `restored-…` and `restored-be…`. That still passed only because
    // the pane column used to draw a collapsed 1-row frame per non-focused
    // pane, whose title spelled out the second pane's full name in the pane
    // column. PRD #311 removes those frames — only the focused pane is drawn — so
    // the full `restored-beta` is no longer anywhere on screen and a full-name
    // match cannot succeed. Short names keep the assertion about what this test
    // is actually for (both panes come back, under their saved names) instead of
    // depending on a pane-column frame that no longer exists.
    // PRD #1258: load-scaled, because the deck lazy-spawns its daemon before it
    // can restore anything, and on a STARVED run that alone outlasted a fixed
    // 10 s (the daemon's pre-bind work measured 5.7 s in the same run).
    let restored = common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
        let grid = deck.snapshot_grid();
        grid.contains("r-alpha") && grid.contains("r-beta")
    });
    assert!(
        restored,
        "PRD #89 M2.1: launching with NO --continue and a 2-pane snapshot on disk must \
         auto-restore BOTH saved panes (`r-alpha`, `r-beta`) as dashboard cards, but they \
         never appeared.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Launch the deck on a one-pane snapshot (`name`, `sleep 600`) against a fresh
/// daemon whose every fresh spawn waits `delay_ms` first, as a daemon's first
/// installed Claude Code spawn does while it copies its editor helper (issue
/// #2421: 9 s measured on a loaded machine, where the deck gave up after 5 s).
fn launch_restoring_with_slow_starts(name: &str, delay_ms: u64) -> (TuiDeck, tempfile::TempDir) {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_session_snapshot(&session_file, session_dir.path(), &[(name, "sleep 600")]);
    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .with_env(
            dot_agent_deck::agent_pty::ENV_TEST_SPAWN_DELAY_MS,
            delay_ms.to_string(),
        )
        .launch_with_fixture("plain-project");
    (deck, session_dir)
}

/// Scenario: Stage a one-pane `session.toml` (`r-slow`, running `sleep 600`)
/// and launch the deck against a fresh daemon whose every start takes seven
/// seconds, longer than the five the deck used to wait for one. The pane must
/// come back as a quick restore brings it back: its card titled `r-slow`, and
/// the deck in pane input on it, not an unnamed card in command mode.
#[spec("session/restore/001")]
#[test]
fn restore_001_a_slow_start_still_restores_the_named_pane() {
    let (deck, _session_dir) = launch_restoring_with_slow_starts("r-slow", 7_000);
    let restored = common::wait_until(common::load_scaled(Duration::from_secs(30)), || {
        let grid = deck.snapshot_grid();
        grid.contains("r-slow") && grid.contains("[Command Mode Ctrl+D]")
    });
    assert!(
        restored,
        "issue #2421: a restore whose start takes 7 s must still bring the pane back named \
         `r-slow` and focused (the footer offering `[Command Mode Ctrl+D]`), as the desktop app \
         waits 15 s for the same start.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a one-pane `session.toml` (`r-late`, running `sleep 600`)
/// and launch the deck against a fresh daemon whose every start takes
/// seventeen seconds, longer than the deck waits for one. The deck gives up on
/// the restore, but the daemon still starts the agent, and its card must reach
/// the dashboard titled with the saved name `r-late`, not with its command.
#[spec("session/restore/001")]
#[test]
fn restore_001_a_start_the_deck_gave_up_on_keeps_its_saved_name() {
    let (deck, _session_dir) = launch_restoring_with_slow_starts("r-late", 17_000);
    // The control: the agent the daemon started after the deck stopped
    // waiting does reach the dashboard, whatever it is called.
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(45)), || {
            deck.snapshot_grid().contains("1 agent(s)")
        }),
        "the agent the daemon started late must reach the dashboard.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
    let named = common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
        deck.snapshot_grid().contains("r-late")
    });
    assert!(
        named,
        "issue #2421: an agent restored from `session.toml` must carry its saved name `r-late` \
         even when the deck stopped waiting for its start, rather than surfacing under its \
         command.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Launch the deck against a fresh (empty) daemon with NO snapshot on
/// disk and NO `--continue` flag — the both-empty case. The deck must land on a
/// clean empty dashboard ("No active agents") with no restore warning, and
/// remain interactive (Ctrl+N opens the new-pane directory picker). This locks
/// the post-Phase-2 invariant that making restore unconditional must still fall
/// through cleanly when there is nothing to restore from either source.
#[spec("session/restore/006")]
#[test]
fn restore_006_empty_daemon_and_no_snapshot_lands_on_clean_dashboard() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    // Nothing staged → `SavedSession::load()` returns the empty default.
    assert!(
        !session_file.exists(),
        "no snapshot must exist for the both-empty case, but one was found at {session_file:?}"
    );

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");

    // Empty daemon + empty snapshot → the empty-dashboard placeholder.
    deck.wait_for_string("No active agents");

    // No restore warning should be surfaced when there is nothing to restore.
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("Warning:"),
        "the both-empty startup must not surface any restore warning, but the dashboard \
         shows one.\nFinal grid:\n{grid}"
    );

    // Interactive: the global Ctrl+N opens the new-pane directory picker.
    deck.send_keys(b"\x0e");
    deck.wait_for_string("Select Directory");
}

/// Scenario: Stage an orchestration `.dot-agent-deck.toml` (`tdd-cycle` with an
/// `orchestrator`+`coder`+`reviewer` set, the orchestrator a recorder agent) in
/// a test-owned project dir, then hand-stage a `session.toml` whose single pane
/// carries a `[panes.orchestration]` block pointing `config_name`/`project_path`
/// at that dir (with `orchestrator_prompt = "Build the feature end to end"`,
/// `start_role_index = 0`). Launch against a fresh (empty) daemon with NO flag.
/// The daemon-empty restore must rebuild the orchestration tab: the `coder` and
/// `reviewer` role panes appear as deck cards in their saved order, and — unlike
/// warm hydration — the saved `orchestrator_prompt` is replayed to the start
/// (orchestrator) role, posted to its inbox. The snapshot is an old (`version =
/// 1`) one, whose `started_role_indices` was never an honest record, so every
/// declared role runs again (issue #929), and a clean detach re-saves it as
/// `version = 2` listing all three roles as started.
#[spec("session/restore/008")]
#[test]
fn restore_008_daemon_empty_snapshot_rebuilds_orchestration_tab() {
    // The orchestration config + the orchestrator recorder live in a test-owned
    // project dir the staged snapshot references, so `OrchestrationConfig`
    // re-resolution succeeds independently of the deck's own (fixture) cwd.
    let project_dir = common::race_safe_tempdir();
    let orchestrator_cmd = write_recorder_agent(project_dir.path(), "orchestrator");
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", orchestrator_cmd.as_str()),
            ("coder", "sleep 600"),
            ("reviewer", "sleep 600"),
        ],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &orchestrator_cmd,
        &["orchestrator", "coder", "reviewer"],
        0,
        "Build the feature end to end",
        "tdd-cycle",
        project_dir.path(),
        &[0, 1],
        None,
    );

    // No `--continue` flag; the lazy-spawned daemon is brand new (empty), so the
    // disk snapshot is the only possible source — the snapshot-fallback path.
    let mut deck = TuiDeck::builder()
        .trusting_project(project_dir.path())
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The orchestration tab must be rebuilt AND shown (start cursor): its
    // non-start role panes render as deck cards by role name, in saved order.
    let rebuilt = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let g = deck.snapshot_grid();
        g.contains("coder") && g.contains("reviewer")
    });
    assert!(
        rebuilt,
        "PRD #89 M2b.3: a daemon-empty launch with an orchestration snapshot on disk must \
         REBUILD the orchestration tab — the `coder` and `reviewer` role panes must appear as \
         deck cards — but they never did.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );

    // Saved display order: `coder` precedes `reviewer` in the role deck.
    let grid = deck.snapshot_grid();
    let coder_row = deck.find_in_grid("coder").map(|(_, r)| r);
    let reviewer_row = deck.find_in_grid("reviewer").map(|(_, r)| r);
    assert!(
        matches!((coder_row, reviewer_row), (Some(c), Some(rv)) if c < rv),
        "the rebuilt role panes must appear in the SAVED order (coder before reviewer), but \
         found coder at row {coder_row:?} and reviewer at row {reviewer_row:?}.\nFinal grid:\n{grid}"
    );

    // start_role_index honored + orchestrator_prompt replayed: the saved prompt
    // is posted to the START (orchestrator) role's inbox. The snapshot-fallback
    // path replays it (M2b.3), unlike warm hydration (session/restore/007), so
    // this proves both the prompt replay and that the start role was
    // identified from `start_role_index`.
    let attach = deck.attach_socket_path();
    let replayed = wait_for_role_inbox(
        attach,
        "orchestrator",
        "Build the feature end to end",
        common::load_scaled(Duration::from_secs(15)),
    );
    assert!(
        replayed,
        "PRD #89 M2b.3: the saved `orchestrator_prompt` must be replayed to the start \
         (orchestrator) role on the snapshot-fallback path, but it never reached that role's \
         inbox ({:?}).\nFinal grid:\n{}",
        role_pane(attach, "orchestrator").map(|pane| inbox_view::messages(attach, &pane)),
        deck.snapshot_grid()
    );

    // Issue #929: a `version = 1` snapshot's `started_role_indices` was always
    // `[start_role_index]`, whatever had been running, so it is no record of
    // what was live (this one even says `[0, 1]`). Every declared role must run
    // again, as it did before the field was read: the reviewer, which the list
    // leaves out, included.
    let roles = ["orchestrator", "coder", "reviewer"];
    let every_role_running =
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            roles.iter().all(|role| role_pane(attach, role).is_some())
        });
    assert!(
        every_role_running,
        "issue #929: an old (`version = 1`) snapshot must restore EVERY declared role, whatever \
         its `started_role_indices` says, but these roles have no agent on the daemon: {:?}",
        roles
            .iter()
            .filter(|role| role_pane(attach, role).is_none())
            .collect::<Vec<_>>()
    );

    // And the next save records what is live now, honestly: all three roles,
    // under the version that says the list can be believed.
    detach_and_collect_output(&mut deck);
    assert_eq!(
        saved_started_roles(&session_file),
        (2, vec![0, 1, 2]),
        "issue #929: re-saving a restored orchestration must record every live role in \
         `started_role_indices` under `version = 2`."
    );
}

/// Scenario: Stage `session/restore/008`'s three-role orchestration (each role a
/// recorder script that logs its own start) and hand-stage a current (`version =
/// 2`) snapshot recording only the orchestrator and `coder` as started, as a deck
/// writes once the `reviewer` pane was closed. Launch against a fresh (empty)
/// daemon: the tab comes back with the `reviewer` card on it but nothing running
/// behind it, while the orchestrator and `coder` run again, and a clean detach
/// re-saves the same `[0, 1]`, so the slot stays empty across another restart.
/// The orchestration is pre-approved, so no trust prompt holds the restore.
#[spec("session/restore/025")]
#[test]
fn restore_025_current_snapshot_restores_only_the_roles_that_were_running() {
    let project_dir = common::race_safe_tempdir();
    let orchestrator_cmd = write_recorder_agent(project_dir.path(), "orchestrator");
    let coder_cmd = write_recorder_agent(project_dir.path(), "coder");
    let reviewer_cmd = write_recorder_agent(project_dir.path(), "reviewer");
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", orchestrator_cmd.as_str()),
            ("coder", coder_cmd.as_str()),
            ("reviewer", reviewer_cmd.as_str()),
        ],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &orchestrator_cmd,
        &["orchestrator", "coder", "reviewer"],
        0,
        "",
        "tdd-cycle",
        project_dir.path(),
        &[0, 1],
        None,
    );
    let staged = std::fs::read_to_string(&session_file).expect("read the staged snapshot");
    std::fs::write(
        &session_file,
        staged.replacen("version = 1\n", "version = 2\n", 1),
    )
    .expect("mark the staged snapshot as the current version");

    // PRD #1885: pre-approved, so the restore under test is not held back for
    // a trust prompt (`config-trust/restore/005` covers the held one).
    let mut deck = TuiDeck::builder()
        .trusting_project(project_dir.path())
        .with_pty_size(160, 45)
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The tab is rebuilt with all three role cards, the empty one included, and
    // the two roles the snapshot lists are running.
    let attach = deck.attach_socket_path().to_path_buf();
    let rebuilt = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let grid = deck.snapshot_grid();
        grid.contains("coder")
            && grid.contains("reviewer")
            && role_pane(&attach, "orchestrator").is_some()
            && role_pane(&attach, "coder").is_some()
            && project_dir.path().join("started-coder.log").exists()
    });
    assert!(
        rebuilt,
        "issue #929: the orchestration tab must be rebuilt with the orchestrator and `coder` \
         running and a `reviewer` card on screen.\nGrid:\n{}",
        deck.snapshot_grid()
    );

    // The reviewer was not running when the snapshot was taken, so restore must
    // not start it. Read after the coder's start, which the same pass spawns.
    assert_eq!(
        role_pane(&attach, "reviewer"),
        None,
        "issue #929: a role the current snapshot does not list as started must come back as \
         an empty slot, but the daemon is running an agent for `reviewer`.\nGrid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !project_dir.path().join("started-reviewer.log").exists(),
        "issue #929: restore ran the `reviewer` role's command although the snapshot recorded \
         it as not started."
    );

    // The empty slot stays empty across the next save.
    detach_and_collect_output(&mut deck);
    assert_eq!(
        saved_started_roles(&session_file),
        (2, vec![0, 1]),
        "issue #929: re-saving must record the same two started roles, so the empty slot \
         stays empty across another restart."
    );
}

/// Scenario: Stage an orchestration `.dot-agent-deck.toml` whose orchestration is
/// named `renamed-orch`, then hand-stage a `session.toml` whose
/// `[panes.orchestration]` block still references the OLD `config_name =
/// "tdd-cycle"` (a config-drift: the orchestration was renamed/removed). Launch
/// against a fresh (empty) daemon with NO flag. The restore must NOT build a
/// half-broken orchestration tab, and (PRD #1885) must not restore the saved
/// pane as a plain card either, since that would run its saved command without
/// a trust check: the deck lands on the empty dashboard, the saved command
/// (which touches a sentinel file) never runs, and a clear `session_warnings`
/// message NAMING the missing orchestration (`tdd-cycle`) and saying it was
/// not restored is flushed to stderr at teardown.
#[spec("session/restore/009")]
#[test]
fn restore_009_orchestration_config_drift_warns_and_leaves_it_unrestored() {
    let project_dir = common::race_safe_tempdir();
    // The project config exists, but the orchestration was renamed — so the
    // snapshot's `config_name = "tdd-cycle"` no longer resolves.
    write_orchestration_config(
        project_dir.path(),
        "renamed-orch",
        &[("orchestrator", "sleep 600"), ("coder", "sleep 600")],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    let sentinel = session_dir.path().join("restore_009_saved_command_ran");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &sentinel_command(&sentinel),
        &["orchestrator", "coder", "reviewer"],
        0,
        "Build the feature end to end",
        "tdd-cycle", // missing now — the config was renamed to `renamed-orch`
        project_dir.path(),
        &[0, 1],
        None,
    );

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // Nothing of the drifted orchestration restores — no tab, and no plain
    // card running its saved command — so the deck lands on the empty
    // dashboard. PRD #1258: load-scaled, because the deck lazy-spawns its
    // daemon before it can restore anything.
    deck.wait_for_string("No active agents");
    assert_drifted_snapshot_left_unrestored(&deck, &sentinel);
}

/// The saved start-role command the drifted snapshots of `session/restore/009`,
/// `/010` and `/012` carry: it touches `sentinel` before it idles, so a restore
/// that ran it — as a plain pane or otherwise — leaves the file behind.
fn sentinel_command(sentinel: &Path) -> String {
    format!("touch '{}'; exec sleep 600", sentinel.display())
}

/// The drifted orchestration snapshot of `session/restore/009`, `/010` and
/// `/012` restored nothing: no `orchestrator` card appears, the clean
/// teardown flushes a warning naming `tdd-cycle` and saying it was not
/// restored, and the saved command never ran (`sentinel` was never written).
/// PRD #1885: a snapshot that cannot be resolved cannot be trust-checked, so
/// it is never restored as a plain pane running its saved command.
fn assert_drifted_snapshot_left_unrestored(deck: &TuiDeck, sentinel: &Path) {
    // Checkpoint: the deck's first frame. The startup restore runs before the
    // deck draws anything, so once a frame shows the empty dashboard or a card
    // the restore pass is over, and a card it restored is on screen.
    let drawn = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let grid = deck.snapshot_grid();
        grid.contains("No active agents") || grid.contains("orchestrator")
    });
    assert!(
        drawn,
        "the deck never drew its dashboard after the restore.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
    assert!(
        !deck.snapshot_grid().contains("orchestrator"),
        "a drifted orchestration snapshot must not restore as a plain `orchestrator` card \
         (its saved command would run unchecked).\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
    // `session_warnings` are flushed to stderr at teardown, so detach-quit and
    // scan the cumulative byte stream. Nothing is focused, so Ctrl+C reaches
    // the global quit.
    deck.send_keys(b"\x03"); // Ctrl+C → quit-confirm modal
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r"); // Enter → Detach (default) → clean teardown + flush
    deck.wait_for_stream_string("tdd-cycle");
    deck.wait_for_stream_string("was not restored");
    // The restore is over by teardown; give a command it might have spawned
    // a moment to run before reading the sentinel.
    let ran = common::wait_until(Duration::from_secs(2), || sentinel.exists());
    assert!(
        !ran,
        "the drifted snapshot's saved command ran: {} was written",
        sentinel.display()
    );
}

/// Scenario: Stage an orchestration `.dot-agent-deck.toml` that still defines
/// `tdd-cycle` but with an EXPLICIT empty role set (`roles = []`), then hand-stage
/// a `session.toml` whose `[panes.orchestration]` block has an empty saved role
/// list (so the name+order drift guard passes — saved `[]` equals current `[]`)
/// but a `start_role_index` of 0 that is out of range for a role-less config.
/// Launch against a fresh (empty) daemon with NO flag. The restore must NOT
/// reach into the empty `role_pane_ids` at the start cursor and panic
/// (startup crash-loop): it must treat the zero-role re-resolution as drift,
/// leave the orchestration unrestored (PRD #1885: no plain card, and its saved
/// command, which touches a sentinel file, never runs), reach the empty
/// dashboard, and surface a `session_warnings` message naming the
/// orchestration (`tdd-cycle`), flushed to stderr on a clean detach-quit —
/// which a panicked process can never reach.
#[spec("session/restore/010")]
#[test]
fn restore_010_zero_role_reresolved_orchestration_is_left_unrestored_without_panic() {
    let project_dir = common::race_safe_tempdir();
    // The project config still names `tdd-cycle`, but its role set was whittled
    // to empty — load_project_config does not run config_validation, so this
    // re-resolves to a structurally valid yet role-less OrchestrationConfig.
    write_zero_role_orchestration_config(project_dir.path(), "tdd-cycle");

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    // Empty saved role set → the name+order drift guard passes (saved [] ==
    // current []), so the rebuild proceeds into the start-role index path; the
    // saved start cursor (0) is out of range for a zero-role config.
    let sentinel = session_dir.path().join("restore_010_saved_command_ran");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &sentinel_command(&sentinel),
        &[], // zero saved roles — matches the whittled config
        0,   // start cursor 0 — out of range for an empty role set
        "Build the feature end to end",
        "tdd-cycle",
        project_dir.path(),
        &[],
        None,
    );

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // No panic / crash-loop: the deck reaches its empty dashboard. A startup
    // panic indexing an empty `role_pane_ids` would never draw it.
    deck.wait_for_string("No active agents");
    assert_drifted_snapshot_left_unrestored(&deck, &sentinel);
}

/// Scenario: Stage an orchestration `.dot-agent-deck.toml` named `tdd-cycle`
/// whose CONFIG default start role is `orchestrator` (index 0, `start = true`),
/// with a recorder agent on BOTH roles (`orchestrator` at 0, `coder` at 1). Then
/// hand-stage a `session.toml` whose `[panes.orchestration]` block saves a
/// `start_role_index` of 1 (`coder`) — a cursor that DIFFERS from the config
/// default. Launch against a fresh (empty) daemon with NO flag. The saved start
/// cursor must be HONORED: the replayed `orchestrator_prompt` must be posted to
/// the inbox of the role at the SAVED index (`coder`, index 1), NOT to the
/// config-default start role (`orchestrator`, index 0) — and `daemon status`
/// must mark that same saved role, and only it, as the orchestrator, so the
/// pane holding the prompt is the pane allowed to delegate. It was written RED,
/// when the restore branch recomputed the start from the live config
/// (`roles.iter().position(|r| r.start)`) and never read `snap.start_role_index`,
/// so the prompt went to `orchestrator` and `coder` never received it.
#[spec("session/restore/011")]
#[test]
fn restore_011_saved_start_role_index_is_honored_over_config_default() {
    let project_dir = common::race_safe_tempdir();
    let orchestrator_cmd = write_recorder_agent(project_dir.path(), "orchestrator");
    let coder_cmd = write_recorder_agent(project_dir.path(), "coder");
    // Config default start = `orchestrator` (index 0). The snapshot will point
    // the saved cursor at `coder` (index 1) instead.
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", orchestrator_cmd.as_str()),
            ("coder", coder_cmd.as_str()),
        ],
        0, // start = true on `orchestrator` — the CONFIG DEFAULT cursor
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &orchestrator_cmd,
        &["orchestrator", "coder"],
        1, // SAVED start cursor = `coder` (index 1), NOT the config default
        "Build the feature end to end",
        "tdd-cycle",
        project_dir.path(),
        &[1],
        None,
    );

    let deck = TuiDeck::builder()
        .trusting_project(project_dir.path())
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The orchestration tab rebuilds: both roles are registered and the tab is
    // drawn. Read from the daemon rather than the cards, because where the coder
    // card shows its `✉1 queued` inbox line, and how much of its title is left
    // beside it, depends on the card's width.
    let rebuilt = common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
        let attach = deck.attach_socket_path();
        role_pane(attach, "orchestrator").is_some()
            && role_pane(attach, "coder").is_some()
            && deck.snapshot_grid().contains("tdd-cycle")
    });
    assert!(
        rebuilt,
        "the orchestration tab must rebuild (orchestrator + coder role panes) before the \
         start-cursor delivery can be observed.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );

    // HONORED: the role at the SAVED index (1 = `coder`) receives the replayed
    // prompt in its inbox. Before F3, restore used the config-default start
    // (0 = orchestrator), so coder's inbox never held it and this timed out.
    let attach = deck.attach_socket_path();
    let honored = wait_for_role_inbox(
        attach,
        "coder",
        "Build the feature end to end",
        Duration::from_secs(15),
    );
    assert!(
        honored,
        "PRD #89 review-fix F3: the SAVED `start_role_index` (1 = coder) must be honored on \
         restore — the orchestrator_prompt must be replayed to the role at the saved index — \
         but `coder`'s inbox never held it ({:?}). The restore path recomputes the start from \
         the config default instead.\nFinal grid:\n{}",
        role_pane(attach, "coder").map(|pane| inbox_view::messages(attach, &pane)),
        deck.snapshot_grid()
    );

    // And the config-default start role (0 = `orchestrator`) must NOT have
    // received it — proving the SAVED cursor, not the config `start` flag, drove
    // delivery. (Single-shot replay: once `coder` got it, this stays empty.)
    let orchestrator_pane =
        role_pane(attach, "orchestrator").expect("the orchestrator role is registered");
    assert!(
        !common::wait_until(Duration::from_secs(2), || {
            inbox_view::count_containing(attach, &orchestrator_pane, "Build the feature end to end")
                > 0
        }),
        "the config-default start role (`orchestrator`, index 0) must NOT receive the prompt \
         when the saved cursor points elsewhere — but its inbox holds it: {:?}",
        inbox_view::messages(attach, &orchestrator_pane)
    );

    // Issue #523 review: the saved cursor is the tab's ONE orchestrator, so the
    // pane the prompt went to is also the pane the daemon registered as allowed
    // to `delegate` — `daemon status` marks `coder`, and only `coder`. Before,
    // the daemon kept registering the config's `start = true` role while the
    // prompt went to the saved one: a prompt on one pane, delegate rights on
    // another.
    let marked = common::wait_until(Duration::from_secs(10), || {
        orchestrator_marked_roles(&deck) == vec!["coder (orchestrator)".to_string()]
    });
    assert!(
        marked,
        "the restored tab must seat exactly the saved role as its orchestrator;          `daemon status` marks: {:?}",
        orchestrator_marked_roles(&deck)
    );
}

/// Scenario: Restore the same drifted snapshot as `session/restore/011` (config
/// seats `orchestrator`, the snapshot saved `coder`) into an external daemon, so
/// the daemon registers `coder` as the orchestrator; detach-quit, then attach a
/// FRESH deck with no saved session, which rebuilds the tab from the daemon's
/// live panes. Stepping off the rebuilt tab and back onto it, with no
/// remembered focus, must focus `coder`, the role the daemon lets delegate, not
/// the config's `orchestrator`.
#[spec("session/restore/021")]
#[test]
fn restore_021_reattach_seats_the_tab_where_the_daemon_registered_its_orchestrator() {
    let project_dir = common::race_safe_tempdir();
    let orchestrator_cmd = write_recorder_agent(project_dir.path(), "orchestrator");
    let coder_cmd = write_recorder_agent(project_dir.path(), "coder");
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", orchestrator_cmd.as_str()),
            ("coder", coder_cmd.as_str()),
        ],
        0, // the CONFIG seats `orchestrator`
    );
    let shared = common::race_safe_tempdir();
    let session_file = shared.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        &orchestrator_cmd,
        &["orchestrator", "coder"],
        1, // the SAVED cursor seats `coder`
        "Build the feature end to end",
        "tdd-cycle",
        project_dir.path(),
        &[1],
        None,
    );

    let daemon = common::spawn_daemon_serve(None, "0");
    // PRD #1885: the restored project is approved in the store of the daemon
    // these decks attach to, which is the one that answers the trust check.
    daemon.approve_project_trust(project_dir.path());
    let launch = |session: &Path| {
        TuiDeck::builder()
            .with_pty_size(160, 45)
            .with_env(
                "DOT_AGENT_DECK_ATTACH_SOCKET",
                daemon.attach_socket.to_string_lossy().to_string(),
            )
            .with_env(
                "DOT_AGENT_DECK_SOCKET",
                daemon.hook_socket.to_string_lossy().to_string(),
            )
            .with_env(
                "DOT_AGENT_DECK_SESSION",
                session.to_str().expect("session path is UTF-8"),
            )
            .launch_with_fixture("minimal")
    };

    // First deck: the daemon is empty, so the snapshot restore rebuilds the tab
    // seated on the saved cursor — and the daemon registers `coder` for it.
    let mut first = launch(&session_file);
    assert!(
        wait_for_role_inbox(
            &daemon.attach_socket,
            "coder",
            "Build the feature end to end",
            Duration::from_secs(15),
        ),
        "precondition: the restore must replay the prompt to the saved seat `coder`.\nGrid:\n{}",
        first.snapshot_grid()
    );
    let seated_coder = |records: &[dot_agent_deck::agent_pty::AgentRecord]| {
        let flagged: Vec<&str> = records
            .iter()
            .filter_map(|r| match &r.tab_membership {
                Some(dot_agent_deck::agent_pty::TabMembership::Orchestration {
                    role_name,
                    is_start_role: true,
                    ..
                }) => Some(role_name.as_str()),
                _ => None,
            })
            .collect();
        flagged == vec!["coder"]
    };
    let records = daemon.wait_for_agent_count(2, Duration::from_secs(10));
    assert!(
        seated_coder(&records),
        "precondition: the daemon must hold `coder` as the one orchestrator membership, or the \
         reattach below cannot tell the daemon's seat from the config's; got {records:?}"
    );

    // Detach-quit: the daemon and both role agents survive. The restore leaves
    // the deck in PaneInput, whose footer shows the Ctrl+D hint; wait for it to
    // be DRAWN before sending Ctrl+D, or its absence below could be observed
    // before the deck ever entered PaneInput, and Ctrl+C would then go to the
    // recorder pane instead of opening the quit dialog (Qodo, PR #1388).
    first.wait_for_string("[Command Mode Ctrl+D]");
    first.send_keys(b"\x04"); // Ctrl+D -> command mode
    first.wait_for_absence("[Command Mode Ctrl+D]");
    first.send_keys(b"\x03"); // Ctrl+C -> quit-confirm modal
    first.wait_for_string("Quit dot-agent-deck?");
    first.send_keys(b"\r"); // Enter -> Detach (default)
    assert_eq!(
        first.wait_for_exit_within(Duration::from_secs(30)),
        Some(true),
        "the first deck must detach cleanly.\nGrid:\n{}",
        first.snapshot_grid()
    );
    assert_eq!(
        daemon
            .wait_for_agent_count(2, Duration::from_secs(10))
            .len(),
        2
    );

    // Second deck: NO saved session (a path nothing wrote), so no remembered
    // focus. PRD #111 lands a reattach on the first rebuilt orchestration tab
    // with nothing focused, which the deck draws as card 0 whatever the seat —
    // so the seat is observed where it decides focus: switching INTO the tab
    // falls back to `role_pane_ids[start_role_index]`
    // (`restore_focus_on_switch_in`), and the deck draws only the
    // focused role's pane.
    let second = launch(&shared.path().join("no-session.toml"));
    second.wait_for_string("2 agent(s)");
    second.send_bytes(b"\x1b[D"); // Left -> previous tab -> Dashboard
    second.wait_until_grid("stepped off the rebuilt tab onto the Dashboard", |grid| {
        common::role_pane_left_edge(grid, "coder").is_none()
            && common::role_pane_left_edge(grid, "orchestrator").is_none()
    });
    second.send_bytes(b"\x1b[C"); // Right -> back onto the rebuilt tab
    second.wait_until_grid(
        "the reattached tab is focused on the daemon's seat `coder`, not the config's `orchestrator`",
        |grid| {
            common::role_pane_left_edge(grid, "coder").is_some()
                && common::role_pane_left_edge(grid, "orchestrator").is_none()
        },
    );
    drop(first);
}

/// The `role` labels `daemon status --json` marks `(orchestrator)` for this
/// deck's agents.
fn orchestrator_marked_roles(deck: &TuiDeck) -> Vec<String> {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .args(["daemon", "status", "--json"])
        .env("DOT_AGENT_DECK_ATTACH_SOCKET", deck.attach_socket_path())
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env("HOME", deck.home_dir())
        .current_dir(deck.workdir())
        .output()
        .expect("run daemon status --json");
    let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    doc["agents"]
        .as_array()
        .map(|agents| {
            agents
                .iter()
                .filter_map(|a| a["role"].as_str())
                .filter(|r| r.contains("(orchestrator)"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Scenario: Stage TWO directories — a legitimate saved working dir (no
/// orchestration config) and a SEPARATE planted dir whose `.dot-agent-deck.toml`
/// defines a `tdd-cycle` orchestration with a uniquely-named `phantom-reviewer`
/// role. Hand-stage a `session.toml` whose saved pane `dir` points at the saved
/// dir while its `[panes.orchestration]` `project_path` points at the planted
/// dir (a DIVERGENCE: capture always writes them equal, so this only happens via
/// tampering). Launch against a fresh (empty) daemon with NO flag. The divergent
/// `project_path` config must NOT be auto-run: the planted `phantom-reviewer`
/// role must never materialize as a deck card, and (PRD #1885) the saved pane
/// is not restored as a plain card either — its saved command, which touches a
/// sentinel file, never runs — while the teardown warning names `tdd-cycle` as
/// not restored.
#[spec("session/restore/012")]
#[test]
fn restore_012_divergent_project_path_does_not_auto_run_planted_config() {
    // The legitimate saved working directory — what `saved_pane.dir` records. It
    // holds NO orchestration config, so a re-resolution from HERE correctly
    // drifts and leaves the orchestration unrestored.
    let saved_dir = common::race_safe_tempdir();

    // A separate, attacker-influenced directory whose planted config defines a
    // uniquely-named `phantom-reviewer` role. The snapshot's `project_path`
    // points HERE while `saved_pane.dir` points at `saved_dir`.
    let planted_dir = common::race_safe_tempdir();
    write_orchestration_config(
        planted_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", "sleep 600"),
            ("phantom-reviewer", "sleep 600"),
        ],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    // `dir` (saved_pane.dir) = saved_dir; `project_path` = planted_dir — the
    // divergence. The saved role set matches the planted config, so the
    // name+order role check alone would accept it; the path-divergence check is
    // what has to refuse the restore before the planted config is ever loaded.
    let sentinel = session_dir.path().join("restore_012_saved_command_ran");
    stage_orchestration_snapshot(
        &session_file,
        saved_dir.path(), // saved_pane.dir — the legitimate working dir
        "orchestrator",
        &sentinel_command(&sentinel),
        &["orchestrator", "phantom-reviewer"],
        0,
        "Build the feature end to end",
        "tdd-cycle",
        planted_dir.path(), // project_path — DIVERGES from saved_pane.dir
        &[0],
        None,
    );

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The divergent-path config must NOT be executed: poll for its uniquely-named
    // `phantom-reviewer` role to (wrongly) appear. `true` would mean restore
    // auto-ran the planted config — the regression this test guards against.
    let auto_ran = common::wait_until(Duration::from_secs(10), || {
        deck.snapshot_grid().contains("phantom-reviewer")
    });
    assert!(
        !auto_ran,
        "PRD #89 review-fix F1: a snapshot whose `project_path` diverges from `saved_pane.dir` \
         must NOT auto-run the config planted at `project_path`, but the `phantom-reviewer` \
         role from {planted} was executed.\nFinal grid:\n{grid}",
        planted = planted_dir.path().display(),
        grid = deck.snapshot_grid()
    );

    // Positive guard: restore still ran and refused — the teardown warning
    // names the orchestration as not restored, proving the test asserted a
    // refusal, not a no-op load.
    assert_drifted_snapshot_left_unrestored(&deck, &sentinel);
}

/// Scenario: Stage an orchestration `.dot-agent-deck.toml` (`tdd-cycle` with an
/// `orchestrator`+`coder` set) and hand-stage a `session.toml` whose
/// `[panes.orchestration]` block carries a custom `display_title`
/// (`MYDECKTITLE`) distinct from the canonical config name. Launch against a
/// fresh (empty) daemon with NO flag. The rebuilt orchestration tab must show the
/// user's saved title in the tab bar — not the canonical `tdd-cycle` config/cwd
/// name. It was written RED, before `OrchestrationSnapshot` carried a
/// `display_title` field, when the staged key was dropped on load and the tab
/// came back titled `tdd-cycle`.
#[spec("session/restore/013")]
#[test]
fn restore_013_custom_orchestration_tab_title_is_preserved_on_restore() {
    let project_dir = common::race_safe_tempdir();
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[("orchestrator", "sleep 600"), ("coder", "sleep 600")],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        "sleep 600",
        &["orchestrator", "coder"],
        0,
        "Build the feature end to end",
        "tdd-cycle",
        project_dir.path(),
        &[0],
        Some("MYDECKTITLE"), // custom user title, distinct from `tdd-cycle`
    );

    let deck = TuiDeck::builder()
        .trusting_project(project_dir.path())
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The tab rebuilds (non-start role card appears), so a title exists to check.
    let rebuilt = common::wait_until(Duration::from_secs(15), || {
        deck.snapshot_grid().contains("coder")
    });
    assert!(
        rebuilt,
        "the orchestration tab must rebuild before its title can be observed.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );

    // The rebuilt tab must carry the user's saved title in the tab bar, read
    // from the snapshot's `display_title`, not the canonical `tdd-cycle` name.
    let titled = common::wait_until(Duration::from_secs(5), || {
        deck.snapshot_grid().contains("MYDECKTITLE")
    });
    assert!(
        titled,
        "PRD #89 review-fix F4: a custom orchestration tab `display_title` (`MYDECKTITLE`) \
         saved in the snapshot must be preserved on restore — the rebuilt tab must show the \
         user title, not the canonical config/cwd name (`tdd-cycle`).\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Stage a saved plain pane whose test-owned command is an executable
/// named `opencode`, then launch against an empty daemon without emitting any
/// hook event. The restored card must immediately identify the agent and render
/// `Idle`, rather than showing `No agent` until the first prompt.
#[spec("session/restore/014")]
#[test]
fn restore_014_recognized_agent_is_idle_before_first_hook() {
    let session_dir = common::race_safe_tempdir();
    let fake_opencode = session_dir.path().join("opencode");
    // It also hangs when the daemon asks it `--version` before the spawn (PRD
    // #2050), and that is kept on purpose: the probe's bound must leave the
    // TUI's start time to hear the reply, or the restored pane comes up
    // without its saved name, which the first wait below catches.
    std::fs::write(&fake_opencode, "#!/bin/sh\nsleep 600\n")
        .expect("write fake opencode executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_opencode, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake opencode executable");
    }

    let session_file = session_dir.path().join("session.toml");
    stage_session_snapshot(
        &session_file,
        session_dir.path(),
        &[(
            "restored-opencode",
            fake_opencode.to_str().expect("command path is UTF-8"),
        )],
    );

    let deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    deck.wait_for_string("restored-opencode");
    // Match the card's `<type> ·` badge, not the display name. Cards render
    // `<type> · <name>` and the dashboard truncates the name to the card width,
    // so with the embedded pane taking most of the row this one reads
    // `OpenCode · restored-open…` — a full-name match on this line cannot
    // succeed. That is what silently broke here when the type badge landed
    // (#217, one day after this test): the behaviour stayed correct while the
    // predicate stopped matching. `src/ui.rs` documents `<type> · …` as the
    // shape callers match on, so it is the stable thing to assert; the
    // `wait_for_string` above already proved the restored name is on screen, and
    // the unrecognized state this guards against renders the badge as
    // `No agent` (the `AgentType` Display), so the badge alone distinguishes it.
    let idle = common::wait_until(Duration::from_secs(10), || {
        let grid = deck.snapshot_grid();
        grid.lines().any(|line| {
            line.contains("OpenCode ·") && line.contains("Idle") && !line.contains("No agent")
        })
    });
    assert!(
        idle,
        "a restored command already recognized as OpenCode must render Idle before any hook \
         event, not No agent.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );
}

/// The first control character immediately following any occurrence of `mark`
/// in `stream`, if any. `session/restore/015` stages one control character
/// directly after each of its sentinels, so "is the next character still a
/// control" is the exact property — and, unlike a literal `contains("MARK\n")`
/// needle, it is immune to the PTY's ONLCR rewriting `\n` to `\r\n` on the way
/// out, which would otherwise make the LF assertion silently unfalsifiable.
fn first_control_after(stream: &str, mark: &str) -> Option<char> {
    stream
        .match_indices(mark)
        .filter_map(|(idx, _)| stream[idx + mark.len()..].chars().next())
        .find(|c| c.is_control())
}

/// Scenario: Hand-stage a `session.toml` whose single saved pane points at a
/// directory that does not exist — so the restore loop pushes its "skipping
/// pane … directory … not found" `session_warnings` entry, interpolating the
/// saved pane NAME raw — and give that name an ANSI escape, a carriage return
/// and a newline, each bracketed by a unique sentinel. Launch with no flag
/// against an empty daemon, land on the empty dashboard, then Ctrl+C → Enter to
/// detach-quit so the warnings are flushed AFTER `ratatui::restore()`, straight
/// to the real terminal. Drain the process to exit and assert on the final byte
/// stream: the sentinels are there (the warning really was flushed), but no raw
/// ESC/CR/LF follows any of them, and the whole warning stays on ONE line — a
/// name cannot repaint the terminal or forge an extra line of deck output.
#[spec("session/restore/015")]
#[test]
fn restore_015_flushed_warning_escapes_control_characters_in_pane_name() {
    // Unique sentinels so every assertion below names exactly the bytes this
    // test staged — the deck writes plenty of legitimate escape sequences of
    // its own, and a bare `contains("\x1b[31m")` would match those instead.
    const ESC_MARK: &str = "DAD576-ESC>";
    const CR_MARK: &str = "DAD576-CR>";
    const LF_MARK: &str = "DAD576-LF>";
    const END_MARK: &str = "<DAD576-END";

    // The payload a daemon-supplied display name / agent id (or a saved dir)
    // could carry: an SGR sequence that repaints the shell the user is dropped
    // back into, a CR that overwrites the line just printed, and an LF that
    // forges a whole additional line of deck output.
    let hostile_name = format!(
        "{ESC_MARK}\u{1b}[31m{CR_MARK}\rSPOOFED{LF_MARK}\nWarning: everything is fine{END_MARK}"
    );

    let session_dir = common::race_safe_tempdir();
    // Deliberately NOT created: `stage_session_snapshot`'s contract is that the
    // dir exists so panes restore, and this test wants the opposite branch —
    // the dir-not-found skip, which is the cheapest push site that interpolates
    // an attacker-influenced value into a warning.
    let missing_dir = session_dir.path().join("vanished-project");
    assert!(
        !missing_dir.exists(),
        "the staged pane dir must NOT exist so the restore loop takes the \
         dir-not-found warning branch, but {missing_dir:?} is present"
    );

    let session_file = session_dir.path().join("session.toml");
    stage_session_snapshot(
        &session_file,
        &missing_dir,
        &[(hostile_name.as_str(), "sleep 600")],
    );

    // `mut` for `wait_for_exit_within` below, which reaps the child.
    let mut deck = TuiDeck::builder()
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // The only saved pane was skipped, so the deck lands on the empty dashboard.
    deck.wait_for_string("No active agents");

    // Detach-quit: the clean teardown path that reaches the post-`restore()`
    // flush. A killed process never gets there, so the drain below is what
    // makes the whole assertion meaningful.
    deck.send_keys(b"\x03"); // Ctrl+C → quit-confirm modal
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r"); // Enter → Detach (default) → clean teardown + flush

    let exited_cleanly = deck.wait_for_exit_within(Duration::from_secs(30));
    assert_eq!(
        exited_cleanly,
        Some(true),
        "the deck did not exit cleanly after the detach-quit ({exited_cleanly:?}; None = still \
         running at the 30s ceiling). The warning flush only happens on an orderly exit, so \
         the byte-stream assertions below are only trustworthy once the process is \
         gone.\nFinal grid:\n{}",
        deck.snapshot_grid()
    );

    // The FINAL stream: the process is gone, so nothing more can be appended.
    let stream = deck.stream_text();

    // Guard against a vacuous pass: if the warning never reached the terminal
    // at all, every "must not contain" below would trivially hold.
    assert!(
        stream.contains(ESC_MARK),
        "the dir-not-found session warning naming the saved pane was never flushed to the \
         terminal ({ESC_MARK:?} absent), so this test would pass vacuously. Check the \
         staged snapshot parsed and the detach-quit reached the post-`restore()` \
         flush.\nStream:\n{stream:?}"
    );

    // The defect (issue #576): `session_warnings` are flushed by an `eprintln!`
    // loop that runs AFTER `ratatui::restore()`, with no widget layer in
    // between — unlike the in-session sink, where ratatui-core drops every
    // `char::is_control` before it can reach the tty.
    //
    // Checked as "the character right after each sentinel is not a control",
    // not as a literal `contains("MARK\n")`: the PTY's ONLCR turns the deck's
    // `\n` into `\r\n` on the wire, so a literal-LF needle can never match and
    // that assertion would pass vacuously against the very byte it exists to
    // catch. All three are collected and reported together so one RED run shows
    // every control character that got through, rather than only the first.
    let violations: Vec<String> = [
        (ESC_MARK, "ESC", "emit arbitrary SGR/OSC sequences into the shell the user is dropped back into"),
        (CR_MARK, "CR", "overwrite the warning line the deck just printed"),
        (LF_MARK, "LF", "forge additional lines that read as the deck's own output"),
    ]
    .iter()
    .filter_map(|(mark, name, harm)| {
        let got = first_control_after(&stream, mark)?;
        Some(format!("  {name} (staged after {mark:?}) reached the terminal as {got:?} — a saved pane name can {harm}"))
    })
    .collect();
    assert!(
        violations.is_empty(),
        "issue #576: control characters from the saved pane name reached the real terminal in \
         the post-`restore()` warning flush:\n{}\nStream:\n{stream:?}",
        violations.join("\n")
    );

    // User altitude: one warning, one line. This is the assertion that survives
    // whichever escape spelling the fix picks.
    let warning_line = stream
        .lines()
        .find(|line| line.contains(ESC_MARK))
        .expect("the flushed warning line, already proven present above");
    assert!(
        warning_line.contains(END_MARK),
        "issue #576: the flushed warning was split across lines — the tail after the staged \
         newline ({END_MARK:?}) is not on the same line as {ESC_MARK:?}, so the pane name \
         forged an extra line of deck output.\nWarning line:\n{warning_line:?}\nStream:\n{stream:?}"
    );
}

// ---------------------------------------------------------------------------
// Issue #949 — reattach lands the user back where they were.
// ---------------------------------------------------------------------------

/// Launch a real TUI in a PTY pointed at `daemon`'s hook + attach sockets, with
/// its saved-session snapshot redirected to `session_file`.
///
/// Both overrides are load-bearing for a reattach test. The sockets make the
/// deck reuse the already-running external daemon instead of lazy-spawning one
/// inside its own tempdir — which is also what lets the daemon and its agents
/// outlive the first deck. The session-file override is what models production:
/// two attaches by the same user on the same machine read one
/// `~/.config/dot-agent-deck/session.toml`, whereas the harness mints a fresh
/// `HOME` per launch purely for isolation, so without this the second deck
/// would read a snapshot no deck ever wrote.
fn launch_deck_against(daemon: &common::DaemonProc, session_file: &Path) -> TuiDeck {
    TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("orch-reattach-focus")
}

/// The role name fused into the top border of the ONE expanded role-pane box.
/// the deck draws only the FOCUSED role's pane (PRD #311), so this
/// answers "which role is the deck focused on", and `None` means no
/// orchestration role pane is expanded at all (the Dashboard tab).
fn focused_role_pane(grid: &str) -> Option<&'static str> {
    ["lead", "helper", "scout"]
        .into_iter()
        .find(|role| common::role_pane_left_edge(grid, role).is_some())
}

/// Whether the tab strip is highlighting the `Dashboard` tab. `render_tab_strip`
/// marks the ACTIVE tab by inverting the terminal's own fg/bg in place
/// (`Modifier::REVERSED`) and adds no text marker, so the styled cells under the
/// label are the only thing that says which tab the user is looking at.
fn dashboard_tab_is_active(deck: &TuiDeck) -> bool {
    deck.visible_text_cell_styles("Dashboard")
        .is_some_and(|cells| cells.iter().all(|c| c.inverse))
}

/// Scenario: Start one external daemon and open the `orch-reattach-focus`
/// fixture's 3-role orchestration (`lead` start role, plus `helper` and
/// `scout`) in a real PTY deck. Put the deck where a user would actually leave
/// it: focus walked off the start role onto `scout`, then switched back to the
/// Dashboard tab to supervise. Detach-quit (agents and daemon survive), then
/// launch a FRESH deck against the same daemon and the same `session.toml` and
/// assert it comes back to exactly that position — the Dashboard tab is the
/// highlighted one, and stepping Right onto the orchestration tab expands
/// `scout`'s pane carrying its live sentinel. Pre-fix RED on both halves,
/// because nothing persists focus and nothing carries it on attach: the
/// reattach lands on the orchestration tab (PRD #111's
/// first-rebuilt-orchestration landing, which knows nothing about where the
/// user was) and that tab focuses its own start role `lead` through
/// `restore_focus_on_switch_in`'s fallback — a different agent than the one the
/// user left.
#[spec("session/restore/016")]
#[test]
fn restore_016_reattach_restores_active_tab_and_focused_pane() {
    let daemon = common::spawn_daemon_serve(None, "0");
    // Owned by the test, not by either deck: it has to outlive the first deck's
    // tempdir, since it is the whole channel between the two attaches.
    let shared = common::race_safe_tempdir();
    let session_file = shared.path().join("session.toml");

    let mut first = launch_deck_against(&daemon, &session_file);
    first.wait_for_string("No active agents");
    // PRD #1885: the fixture's project is approved in the store of the daemon
    // both decks attach to, which is the one that answers the trust check.
    daemon.approve_project_trust(first.workdir());

    // Open the orchestration. The mode-chip
    // row is `[dispatcher] [No mode] [Orch: reattach-orch] [schedule]`, opening
    // on dispatcher in the git work dir (issue #2895), so TWO Rights select it; selecting an orchestration hides the Command field, so a second Enter
    // submits the form.
    first.send_bytes(b"\x0e"); // Ctrl+n -> directory picker
    first.send_bytes(b" "); // Space -> confirm current dir -> new-pane form
    first.wait_for_string("No mode");
    first.send_bytes(b"\x1b[C\x1b[C"); // Right ×2 -> [Orch: reattach-orch]
    first.send_bytes(b"\r"); // Mode -> Name
    first.send_bytes(b"\r"); // submit
    first.wait_for_string("scout"); // 3rd role card -> the tab is up
    first.wait_for_string("LEAD_SENTINEL"); // the start role is the expanded one

    // Walk focus off the start role, two roles down. `j` in command mode moves
    // the orchestration deck's focused/expanded role pane.
    first.send_bytes(b"\x04"); // Ctrl+D -> command mode
    first.send_bytes(b"j"); // lead -> helper
    first.send_bytes(b"j"); // helper -> scout
    first.wait_until_grid("focus walked onto the non-start `scout` role", |grid| {
        focused_role_pane(grid) == Some("scout")
    });

    // Then step back to the Dashboard to supervise — this is the position the
    // reattach has to reproduce.
    first.send_bytes(b"\x1b[D"); // Left -> previous tab -> Dashboard
    first.wait_until_grid("deck switched back to the Dashboard tab", |grid| {
        focused_role_pane(grid).is_none()
    });
    assert!(
        dashboard_tab_is_active(&first),
        "the Dashboard tab must be the highlighted one before the detach, otherwise the \
         post-reattach tab assertion proves nothing.\nGrid:\n{}",
        first.snapshot_grid()
    );

    // Detach-quit: agents and daemon survive, and the clean teardown is what
    // flushes the final saved-session snapshot to `session_file`.
    first.send_bytes(b"\x03"); // Ctrl+C -> quit-confirm modal
    first.wait_for_string("Quit dot-agent-deck?");
    first.send_bytes(b"\r"); // Enter -> Detach (default)
    let exited = first.wait_for_exit_within(Duration::from_secs(30));
    assert_eq!(
        exited,
        Some(true),
        "the first deck did not exit cleanly after the detach-quit ({exited:?}; None = still \
         running at the 30s ceiling), so no final snapshot was flushed.\nGrid:\n{}",
        first.snapshot_grid()
    );
    // NOTE: `first` is deliberately NOT dropped. Its process is gone, but the
    // struct owns the tempdir holding the fixture the daemon recorded as each
    // role's `orchestration_cwd`; dropping it would delete that directory and
    // send the second deck down PRD #111's synthesised-config path instead of
    // the ordinary one a real reattach takes.

    // Guard against a vacuous pass from the other direction: the position has to
    // be ON DISK before a second deck could possibly restore it. Reading the
    // file the deck just wrote also pins WHERE the fix lives — `session.toml`,
    // not the attach handshake — so a future change that moved the mechanism
    // onto the wire would redden here rather than pass quietly.
    let written =
        std::fs::read_to_string(&session_file).expect("the detaching deck wrote a snapshot");
    assert!(
        written.contains("[focus]") && written.contains("dashboard_active = true"),
        "the detach must have flushed a `[focus]` table recording the Dashboard as the active \
         tab; without one the reattach assertions below could only pass by accident.\n\
         session.toml:\n{written}"
    );

    // All three role agents outlived the detach — otherwise the reattach has
    // nothing to land on and the assertions below would be about a rebuild
    // failure rather than about focus.
    let records = daemon.wait_for_agent_count(3, Duration::from_secs(10));
    assert_eq!(
        records.len(),
        3,
        "all three role agents must survive the detach; got {records:?}"
    );

    let second = launch_deck_against(&daemon, &session_file);

    // Half 1 — the ACTIVE TAB. The remembered Dashboard is a real position, so
    // it wins over PRD #111's land-on-the-orchestration-tab default.
    //
    // The header's `N/M agent(s)` count is the precondition, not the claim:
    // it says all three roles hydrated (M == 3) before anything is asserted
    // about which tab is highlighted. The Dashboard filters out panes that
    // belong to a mode/orchestration tab, so `0/3` is what a faithfully
    // restored Dashboard looks like on a deck whose every pane lives in the
    // orchestration tab — the same empty overview the user was looking at when
    // they detached, which is exactly the position being restored.
    assert!(
        common::wait_until(Duration::from_secs(15), || {
            let grid = second.snapshot_grid();
            grid.contains("3 agent(s)")
                && dashboard_tab_is_active(&second)
                && focused_role_pane(&grid).is_none()
        }),
        "reattach must come back on the Dashboard tab the user left; pre-fix it lands on the \
         rebuilt orchestration tab instead (PRD #111), which is why a role pane is expanded \
         here.\nGrid:\n{}",
        second.snapshot_grid()
    );

    // Half 2 — the PER-TAB focused pane. Stepping onto the orchestration tab
    // must restore `scout`, not the start role the fallback would pick. This is
    // the half the active tab alone cannot cover: the tab was not active at
    // detach, so its remembered pane only survives if every tab's focus was
    // captured, not just the visible one.
    second.send_bytes(b"\x1b[C"); // Right -> next tab -> the orchestration
    second.wait_for_string("scout"); // the rebuilt tab's third role card
    second.wait_until_grid(
        "the orchestration tab comes back focused on the remembered `scout` role",
        |grid| focused_role_pane(grid) == Some("scout"),
    );
    let grid = second.snapshot_grid();
    assert_eq!(
        focused_role_pane(&grid),
        Some("scout"),
        "the rebuilt orchestration tab must restore the role the user left (`scout`); `lead` \
         here is `restore_focus_on_switch_in`'s start-role fallback winning because nothing \
         remembered the focus across the detach.\nGrid:\n{grid}"
    );
}

/// Scenario: Hand-stage a `session.toml` that carries BOTH an orchestration
/// snapshot (so the daemon-empty path rebuilds a 3-role orchestration tab) and a
/// `[focus]` table remembering the Dashboard as active plus a pane id — and
/// launch against a brand-new empty daemon, the one path where the restored
/// panes are freshly allocated rather than adopted from a daemon. The remembered
/// tab KIND must be honoured (the deck lands on the Dashboard, not on the
/// rebuilt orchestration tab it would otherwise land on), the remembered pane id
/// must be IGNORED (nothing hydrated, so the daemon-supplied id set is empty and
/// a rebuild's counters are not the ids that were remembered — honouring one
/// could focus a different role), and the deck must be in
/// command mode rather than the PaneInput the restore block leaves behind — that
/// mode on a tab with no pane of its own would send keystrokes to a pane that is
/// not drawn.
#[spec("session/restore/019")]
#[test]
fn restore_019_cold_start_honours_the_remembered_tab_but_not_a_rebuilt_pane_id() {
    let project_dir = common::race_safe_tempdir();
    write_orchestration_config(
        project_dir.path(),
        "tdd-cycle",
        &[
            ("orchestrator", "sleep 600"),
            ("coder", "sleep 600"),
            ("reviewer", "sleep 600"),
        ],
        0,
    );

    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_orchestration_snapshot(
        &session_file,
        project_dir.path(),
        "orchestrator",
        "sleep 600",
        &["orchestrator", "coder", "reviewer"],
        0,
        "",
        "tdd-cycle",
        project_dir.path(),
        &[0],
        None,
    );
    // Append the remembered position. `active_pane`/`tab_panes` name "2" — the
    // id a three-pane rebuild really does mint for its middle role, so this is
    // the id that WOULD resolve, which is what makes ignoring it observable
    // rather than vacuous.
    let mut staged = std::fs::read_to_string(&session_file).expect("read the staged snapshot");
    staged.push_str("\n[focus]\nversion = 1\ndashboard_active = true\nactive_pane = \"2\"\ntab_panes = [\"2\"]\n");
    std::fs::write(&session_file, staged).expect("append the [focus] table");

    let deck = TuiDeck::builder()
        .trusting_project(project_dir.path())
        .with_pty_size(160, 45)
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("minimal");

    // Precondition: the orchestration tab really was rebuilt, so "the Dashboard
    // is active" below is a choice between two tabs and not the only option.
    // Read from the TAB STRIP (`Dashboard │ tdd-cycle [×]`) rather than from a
    // role card, because the role cards live on that tab and the Dashboard
    // filters out panes belonging to one — the same reason the restored
    // overview here reads `0/3 agent(s)`, which the predicate below also
    // requires so the count proves all three roles came back.
    deck.wait_for_string("tdd-cycle");

    assert!(
        common::wait_until(Duration::from_secs(15), || {
            let grid = deck.snapshot_grid();
            grid.contains("3 agent(s)")
                && dashboard_tab_is_active(&deck)
                // No role pane is expanded: the Dashboard is what is drawn.
                && common::role_pane_left_edge(&grid, "orchestrator").is_none()
                && common::role_pane_left_edge(&grid, "coder").is_none()
                // And the deck is in command mode, not the PaneInput the
                // snapshot-restore block leaves behind.
                && grid.contains("[New Agent n/Ctrl+N]")
                && !grid.contains("[Command Mode Ctrl+D]")
        }),
        "a cold start must honour the remembered Dashboard, ignore the rebuilt pane id, and \
         come up in command mode.\nGrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Detach through the quit dialog and return the complete terminal stream,
/// including warnings written to stderr after terminal mode is restored.
fn detach_and_collect_output(deck: &mut TuiDeck) -> String {
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04");
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(Duration::from_secs(30)),
        Some(true),
        "the deck must stay responsive through a clean detach-quit"
    );
    deck.stream_text()
}

/// Scenario: Start the real TUI with an older session snapshot whose pane has a
/// workspace mode name. The pane appears as a dashboard card without a mode
/// tab, and a clean detach prints the legacy-mode warning.
#[spec("session/restore/022")]
#[test]
fn restore_022_legacy_mode_snapshot_becomes_dashboard_card() {
    let session_dir = common::race_safe_tempdir();
    let session_file = session_dir.path().join("session.toml");
    stage_session_snapshot(
        &session_file,
        session_dir.path(),
        &[("old-pane", "sleep 600")],
    );
    let mut snapshot = std::fs::read_to_string(&session_file).expect("read staged snapshot");
    snapshot.push_str("mode = \"legacy-ops\"\n");
    std::fs::write(&session_file, snapshot).expect("stage legacy mode field");

    let mut deck = TuiDeck::builder()
        .with_pty_size(160, 40)
        .with_env(
            "DOT_AGENT_DECK_SESSION",
            session_file.to_str().expect("session path is UTF-8"),
        )
        .launch_with_fixture("plain-project");

    deck.wait_until_grid("legacy pane is shown on a dashboard card", |grid| {
        grid.lines()
            .any(|line| line.contains("No agent · old-pane"))
            && grid
                .lines()
                .next()
                .is_some_and(|header| header.contains("dot-agent-deck — 1 agent(s)"))
            && !grid.contains("legacy-ops")
    });
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("legacy-ops"),
        "a legacy snapshot must not open a mode tab; grid:\n{grid}"
    );

    // The card can render before restore has entered PaneInput. Wait for its
    // footer before the detach helper samples the mode, or Ctrl+C can reach
    // the restored pane instead of opening the quit dialog under CI load.
    deck.wait_for_string("[Command Mode Ctrl+D]");
    let output = detach_and_collect_output(&mut deck);
    let warning = "Workspace modes were removed (#1199): pane 'old-pane' was saved in mode 'legacy-ops' and was restored as a plain pane.";
    assert!(
        output.contains(warning),
        "the clean exit must print the saved-mode warning to the terminal; output:\n{output}"
    );
}

/// Scenario: Seed a running daemon agent with the old workspace-mode membership,
/// then attach a fresh real TUI. It shows the agent as a dashboard card with no
/// mode tab and prints the hydration warning after a clean detach.
#[spec("session/restore/023")]
#[test]
fn restore_023_legacy_mode_daemon_agent_becomes_dashboard_card() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let project = common::harness_tempdir().expect("create project directory");
    let cwd = std::fs::canonicalize(project.path())
        .expect("canonicalize project directory")
        .to_string_lossy()
        .into_owned();
    let response = daemon
        .send_attach_request(&AttachRequest::StartAgent {
            repository: None,
            size: None,
            command: Some("sleep 600".into()),
            cwd: Some(cwd),
            rows: 24,
            cols: 80,
            env: vec![(
                DOT_AGENT_DECK_PANE_ID.into(),
                "legacy-mode-0123456789abcdef".into(),
            )],
            display_name: Some("old-agent".into()),
            tab_membership: Some(TabMembership::Mode {
                name: "legacy-ops".into(),
            }),
            agent_type: AgentType::from_command(Some("sleep 600")),
            seed: None,
            authoring_kind: None,
            client_seeded_kind: None,
            remember_command: false,
            from_snapshot: false,
        })
        .expect("start legacy-mode agent over attach socket");
    assert!(
        response.ok,
        "daemon rejected legacy-mode agent: {:?}",
        response.error
    );
    daemon.wait_for_agent_count(1, Duration::from_secs(10));

    let mut deck = TuiDeck::builder()
        .with_pty_size(160, 40)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .launch_with_fixture("minimal");

    deck.wait_until_grid("legacy daemon agent is shown on a dashboard card", |grid| {
        grid.lines()
            .any(|line| line.contains("No agent · old-agent"))
            && grid
                .lines()
                .next()
                .is_some_and(|header| header.contains("dot-agent-deck — 1 agent(s)"))
            && !grid.contains("legacy-ops")
    });
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("legacy-ops"),
        "reattaching a legacy-mode agent must not open a mode tab; grid:\n{grid}"
    );

    let output = detach_and_collect_output(&mut deck);
    let warning = "Workspace modes were removed (#1199): panes started under mode(s) legacy-ops were placed on the dashboard as plain panes.";
    assert!(
        output.contains(warning),
        "the clean exit must print the daemon-mode warning to the terminal; output:\n{output}"
    );
}

/// The orchestration start a client older than v0.35.0 sends: a membership
/// with no per-tab `orchestration_id`.
fn tokenless_orchestration_start(cwd: &str) -> AttachRequest {
    AttachRequest::StartAgent {
        repository: None,
        size: None,
        command: Some("sleep 600".into()),
        cwd: Some(cwd.to_string()),
        rows: 24,
        cols: 80,
        env: vec![(
            DOT_AGENT_DECK_PANE_ID.into(),
            "tokenless-0123456789abcdef".into(),
        )],
        display_name: Some("old-orchestrator".into()),
        tab_membership: Some(TabMembership::Orchestration {
            name: "legacy-review".into(),
            role_index: 0,
            role_name: "orchestrator".into(),
            is_start_role: true,
            orchestration_cwd: Some(cwd.to_string()),
            display_title: None,
            orchestration_id: None,
        }),
        agent_type: AgentType::from_command(Some("sleep 600")),
        seed: None,
        authoring_kind: None,
        client_seeded_kind: None,
        remember_command: false,
        from_snapshot: false,
    }
}

/// Scenario: A daemon built from this branch refuses an orchestration start
/// that carries no per-tab id, the shape only a client older than v0.35.0
/// sends. Then a daemon that accepted one, as an older daemon did, is attached
/// by a fresh real TUI: the agent shows as a dashboard card with no
/// orchestration tab, and a clean detach prints the warning naming the
/// orchestration.
#[spec("session/restore/024")]
#[test]
fn restore_024_tokenless_orchestration_agent_becomes_dashboard_card() {
    let project = common::harness_tempdir().expect("create project directory");
    let cwd = std::fs::canonicalize(project.path())
        .expect("canonicalize project directory")
        .to_string_lossy()
        .into_owned();

    // The real binary's daemon refuses the start and runs nothing (issue #463).
    let current = common::spawn_daemon_serve(None, "0");
    let refused = current
        .send_attach_request(&tokenless_orchestration_start(&cwd))
        .expect("send token-less orchestration start");
    assert!(
        !refused.ok,
        "a token-less orchestration start must be refused by this build's daemon"
    );
    let error = refused.error.unwrap_or_default();
    assert!(
        error.starts_with(dot_agent_deck::daemon_protocol::START_ERR_ORCHESTRATION_ID_REQUIRED)
            && error.contains("v0.35.0"),
        "the refusal must carry the stable prefix and name the cut-off; got: {error}"
    );
    current.wait_for_agent_count(0, Duration::from_secs(5));
    drop(current);

    // A daemon that serves it, standing in for one from before #463 that is
    // still running an old client's orchestration agent.
    let daemon = common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[("DOT_AGENT_DECK_TEST_SERVE_TOKENLESS_ORCHESTRATION", "1")],
    );
    let response = daemon
        .send_attach_request(&tokenless_orchestration_start(&cwd))
        .expect("start token-less orchestration agent over attach socket");
    assert!(
        response.ok,
        "the seam daemon rejected the token-less agent: {:?}",
        response.error
    );
    daemon.wait_for_agent_count(1, Duration::from_secs(10));

    let mut deck = TuiDeck::builder()
        .with_pty_size(160, 40)
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            daemon.attach_socket.to_string_lossy().to_string(),
        )
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            daemon.hook_socket.to_string_lossy().to_string(),
        )
        .launch_with_fixture("minimal");

    deck.wait_until_grid(
        "token-less orchestration agent is a dashboard card",
        |grid| {
            grid.lines()
                .any(|line| line.contains("No agent · old-orchestrator"))
                && grid
                    .lines()
                    .next()
                    .is_some_and(|header| header.contains("dot-agent-deck — 1 agent(s)"))
                && !grid.contains("legacy-review")
        },
    );
    let grid = deck.snapshot_grid();
    assert!(
        !grid.contains("legacy-review"),
        "a token-less orchestration agent must not rebuild an orchestration tab; grid:\n{grid}"
    );

    let output = detach_and_collect_output(&mut deck);
    let warning = "Panes of orchestration(s) legacy-review were started by a client older than v0.35.0, which is no longer supported (#463), and were placed on the dashboard as plain panes.";
    assert!(
        output.contains(warning),
        "the clean exit must print the token-less orchestration warning; output:\n{output}"
    );
}
