#![cfg(all(feature = "e2e", unix))]

//! Upstream PR #918 review fix round: PTY-attached L2 coverage for `pane
//! restart <role>` — the coverage gap every existing `pane/restart/*` entry
//! (`tests/pane_restart.rs`) leaves open. Those tests all call
//! `handle_restart_role_with_state` directly, bypassing the CLI/socket layer
//! AND a real attached TUI entirely — they prove the daemon's own
//! registry/`delegate_targets` bookkeeping survives a restart, never that an
//! ALREADY-ATTACHED viewer keeps rendering the pane correctly once the
//! daemon quietly swaps out its agent underneath it. That is fundamentally
//! an attached-view question no handler-level test can exercise — exactly
//! why this file is a genuine L2, PTY-attached test (modeled directly on
//! `tests/e2e_pane_spawn_live.rs`'s `spawn_005`, the established real-TUI-
//! via-PTY + real daemon + real CLI-subprocess technique for this same
//! `pane <verb>` family), not another entry in `tests/pane_restart.rs`.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod inbox_view;

use std::time::Duration;

use common::{TuiDeck, agent_records_on, retry_pane_restart_until_success, write_hook_line};
use dot_agent_deck::agent_pty::TabMembership;
use spec::spec;

const CODER_ROLE: &str = "coder";

/// The mutated running config `coder` is swapped onto after it crashes: same
/// orchestration/role shape as the fixture, but `coder` now runs the
/// long-lived `cat` instead of the short-lived boot command, so the pane
/// `pane restart` produces does not race its own second self-exit before
/// this test can prove anything about it. `clear = false` keeps the later
/// `delegate` reachability check from respawning `coder` a second time.
const LONG_LIVED_CONFIG: &str = "[[orchestrations]]\n\
     name = \"restart-orch\"\n\
     \n\
     [[orchestrations.roles]]\n\
     name = \"orchestrator\"\n\
     command = \"cat\"\n\
     start = true\n\
     \n\
     [[orchestrations.roles]]\n\
     name = \"coder\"\n\
     command = \"cat\"\n\
     clear = false\n";

/// Drive the new-pane dialog to open the (single) orchestration in the
/// `pane-restart-live` fixture. The Mode chip
/// row is `[dispatcher] [No mode] [Orch: restart-orch] [schedule]` and the
/// form opens on `dispatcher` in the harness's git work dir (issue #2895), so
/// TWO Rights select the orchestration; selecting an orchestration HIDES the Command field, so
/// a second Enter submits the form. Mirrors
/// `tests/e2e_pane_spawn_live.rs`'s own `open_orchestration` helper.
fn open_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n -> directory picker
    deck.send_keys(b" "); // Space -> confirm current dir -> new-pane form
    deck.wait_for_string("No mode"); // form up, Mode field focused at "dispatcher"
    deck.send_keys(b"\x1b[C\x1b[C"); // Right x2 -> [Orch: restart-orch]
    deck.send_keys(b"\r"); // Mode -> Name
    deck.send_keys(b"\r"); // submit (Command hidden for an orchestration)
}

/// Run the real `dot-agent-deck delegate` CLI as a subprocess from
/// `caller_pane`'s identity, mirroring `tests/e2e_dispatcher_mode.rs`'s own
/// `run_delegate_to` — reimplemented locally since integration test binaries
/// cannot share helpers across files.
fn run_delegate_cli(
    deck: &TuiDeck,
    caller_pane: &str,
    to: &str,
    task: &str,
) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_dot-agent-deck"))
        .arg("delegate")
        .arg("--to")
        .arg(to)
        .arg("--task")
        .arg(task)
        .env("DOT_AGENT_DECK_SOCKET", deck.hook_socket_path())
        .env("DOT_AGENT_DECK_PANE_ID", caller_pane)
        .output()
        .expect("run the real `dot-agent-deck delegate` CLI")
}

/// Scenario: Open a real orchestration tab (`pane-restart-live` fixture:
/// `orchestrator` [start] + `coder`, `coder` running a short-lived command
/// so it exits on its own shortly after boot). Overwrite the RUNNING
/// orchestration's own `.dot-agent-deck.toml` (the same "operator edited the
/// config mid-session" technique `tests/e2e_pane_spawn_live.rs`'s `spawn_005`
/// uses) so `coder`'s command becomes the long-lived `cat` — the post-restart
/// respawn re-reads this file fresh, so without the swap the restarted pane
/// would just race its own second self-exit before this test could observe
/// anything. Then retry the REAL `dot-agent-deck pane restart coder` CLI
/// subprocess (no `--force` needed, since the pane genuinely crashes on its
/// own) until it succeeds, exactly as a real orchestrator agent would from
/// inside its own pane: `ListAgents`/`agent_records()` deliberately filters
/// out exited-but-not-reaped entries, so polling it for coder's `crashed ==
/// Some(true)` marker can never observe that marker firing — the real CLI
/// call itself, retried against the "has not crashed; pass --force" refusal
/// (`src/state.rs`) until coder's boot command has actually exited, is the
/// reliable signal available from outside the daemon. A successful restart
/// IS the proof the precondition held; any OTHER failure is a genuine test
/// failure, not a wait condition. Once restarted, prove the pane is
/// genuinely reachable — not merely that the daemon's own registry says so —
/// by running the REAL `dot-agent-deck delegate --to coder` CLI and
/// confirming the task is posted to `coder`'s inbox bound to the RESTARTED
/// generation (PRD #1666: the deck posts a task rather than typing it), then
/// focusing `coder` in the STILL-ATTACHED TUI and typing a probe that must
/// render as `cat`'s echo inside the restarted pane. A daemon that only fixes
/// its own bookkeeping but never gets an already-attached viewer to follow
/// the pane onto its new agent would pass every handler-level
/// `pane/restart/*` test and still fail this one.
#[spec("pane/restart/009")]
#[test]
fn restart_009_restarted_pane_stays_reachable_in_an_already_attached_tui() {
    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(120, 40)
        .launch_with_fixture("pane-restart-live");
    deck.wait_for_string("No active agents");

    open_orchestration(&deck);
    deck.wait_for_absence("┌ New Agent"); // form closed -> tab up, orchestrator focused
    deck.wait_for_string("[Command Mode Ctrl+D]"); // live PTY, PaneInput mode, orchestrator focused

    assert!(
        deck.wait_for_grid_string_within("coder", Duration::from_secs(10)),
        "the coder role card must be visible on the freshly-opened orchestration \
         tab before this test touches anything else.\nGrid:\n{}",
        deck.snapshot_grid()
    );

    // Read back the orchestrator's real (daemon-minted) pane id and cwd --
    // both come from the daemon's own registry, never reconstructed by hand,
    // matching `spawn_005`'s technique exactly.
    let records = agent_records_on(deck.attach_socket_path());
    let orchestrator_record = records
        .iter()
        .find(|r| {
            matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration { role_name, is_start_role: true, .. })
                    if role_name == "orchestrator"
            )
        })
        .expect("the orchestrator role must be registered with its tab membership");
    let orchestrator_pane_id = orchestrator_record
        .pane_id_env
        .clone()
        .expect("the orchestrator role must carry a DOT_AGENT_DECK_PANE_ID");
    let orchestration_cwd = orchestrator_record
        .cwd
        .clone()
        .expect("the orchestrator role must carry its cwd");

    // Swap coder's command to a long-lived one BEFORE the restart retry loop
    // below starts: the respawn re-reads this file fresh
    // (`lookup_orchestration_role_indexed` -> `load_project_config`), so this
    // is exactly what the restarted pane runs once a restart finally
    // succeeds.
    let running_config_path = std::path::Path::new(&orchestration_cwd).join(".dot-agent-deck.toml");
    std::fs::write(&running_config_path, LONG_LIVED_CONFIG)
        .expect("swap coder's command to a long-lived one before restarting it");
    // PRD #1885: this edit is setup, not the subject — approve it as the user would.
    deck.approve_project_trust(std::path::Path::new(&orchestration_cwd));

    // Retry the REAL `pane restart coder` CLI call itself until it succeeds,
    // instead of polling `ListAgents` for a `crashed` marker that
    // `agent_records()` never surfaces for an exited-but-not-reaped entry —
    // see `retry_pane_restart_until_success`'s own doc comment for why. A
    // successful restart IS the proof coder's short-lived boot command had
    // already exited.
    retry_pane_restart_until_success(
        deck.hook_socket_path(),
        &orchestrator_pane_id,
        CODER_ROLE,
        Duration::from_secs(30),
    );

    // The successful restart response orders the delegate below, and coder's
    // new generation listed by the daemon confirms it — a condition, not a
    // quiet screen: a live TUI keeps emitting redraw bytes, so terminal silence
    // is not a readiness signal.
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            role_agent_id(&deck, CODER_ROLE).is_some()
        }),
        "the restart must publish coder's new generation"
    );

    let delegate_output = run_delegate_cli(
        &deck,
        &orchestrator_pane_id,
        CODER_ROLE,
        "prove the restarted pane is reachable",
    );
    assert!(
        delegate_output.status.success(),
        "`delegate --to coder` must succeed against the just-restarted pane -- \
         stdout={}, stderr={}",
        String::from_utf8_lossy(&delegate_output.stdout),
        String::from_utf8_lossy(&delegate_output.stderr)
    );

    // The task reached the RESTARTED generation: one message in coder's inbox,
    // bound to the agent id the daemon lists for coder now.
    let (coder_agent, coder_pane) =
        role_agent_id(&deck, CODER_ROLE).expect("coder's restarted generation is listed");
    let task = "prove the restarted pane is reachable";
    assert!(
        inbox_view::wait_for(
            deck.attach_socket_path(),
            &coder_pane,
            task,
            Duration::from_secs(15)
        ),
        "the delegate to the just-restarted coder never reached its inbox; inbox = {:?}",
        inbox_view::messages(deck.attach_socket_path(), &coder_pane)
    );
    let bound: Vec<_> = inbox_view::messages(deck.attach_socket_path(), &coder_pane)
        .into_iter()
        .filter(|message| message.text.as_deref().is_some_and(|t| t.contains(task)))
        .collect();
    assert!(
        bound.len() == 1 && bound[0].bind_agent.as_deref() == Some(coder_agent.as_str()),
        "the delegated task must be one message bound to coder's restarted generation \
         {coder_agent}; matching messages = {bound:?}"
    );

    // Focus coder's own role pane (command mode via Ctrl+d, then `2` jumps to
    // role card 2 and focuses its pane -- coder is the second role declared
    // in the fixture, after the start-role orchestrator), then type a probe.
    // `cat`'s echo of it can only render if the still-attached TUI follows the
    // pane onto its restarted agent's live PTY.
    //
    // A single `2` press, then a pure wait -- not a retry. The digit jump
    // only resolves in `UiMode::Normal`; a successful `focus_deck` switches
    // straight to `UiMode::PaneInput`, so only the FIRST `2` after `\x04` is
    // ever interpreted as a jump -- resending `2` on a retry would land as a
    // literal keystroke forwarded into whichever pane is already focused.
    deck.send_bytes(b"\x04"); // PaneInput -> Command Mode
    deck.wait_for_absence("[Command Mode Ctrl+D]");
    deck.send_bytes(b"2"); // jump to role card 2 (coder) and focus it
    // Back in PaneInput: the probe below goes to the focused pane, never to
    // Command Mode's key bindings.
    deck.wait_for_string("[Command Mode Ctrl+D]");
    let probe = "RESTART-PROBE-009";
    deck.send_bytes(probe.as_bytes());
    assert!(
        deck.wait_for_grid_string_within(probe, Duration::from_secs(15)),
        "a role restarted via `pane restart` must stay genuinely reachable in an \
         ALREADY-ATTACHED TUI -- after focusing coder's role card, a probe typed into \
         it never rendered as the restarted `cat`'s echo, meaning a still-attached TUI \
         failed to render the restarted pane's live PTY once focused after the fact.\n\
         Grid:\n{}",
        deck.snapshot_grid()
    );
}

/// The registry agent id `role` runs under right now, read from the daemon.
fn role_agent_id(deck: &TuiDeck, role: &str) -> Option<(String, String)> {
    agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|r| {
            matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration { role_name, .. }) if role_name == role
            )
        })
        .and_then(|r| r.pane_id_env.map(|pane| (r.id, pane)))
}

/// One hook frame as `agent_id`'s own hook would post it for `pane_id`.
fn session_start_hook(pane_id: &str, agent_id: &str, session_id: &str, prompt: &str) -> String {
    serde_json::json!({
        "session_id": session_id,
        "agent_type": "claude_code",
        "event_type": "session_start",
        "timestamp": chrono::Utc::now().to_rfc3339(),
        "pane_id": pane_id,
        "agent_id": agent_id,
        "user_prompt": prompt,
    })
    .to_string()
}

/// Scenario: Open the `pane-restart-late-start` orchestration, let `coder` exit on the test's go-ahead and restart it with the real `pane restart` CLI, so the daemon has published two generations on coder's pane. The new generation reports a `SessionStart` whose prompt marks its card; then a late `SessionStart` from the REPLACED generation arrives, as a slow-booting old agent's hook can. The attached TUI must keep showing the live generation's card and never draw the replaced one's (issue #320).
#[spec("pane/restart/014")]
#[test]
fn restart_014_a_replaced_generations_late_start_cannot_take_the_card_back() {
    let deck = TuiDeck::builder()
        .impersonating_pane_signals()
        .with_pty_size(160, 40)
        .launch_with_fixture("pane-restart-late-start");
    deck.wait_for_string("No active agents");
    open_orchestration(&deck);
    deck.wait_for_absence("┌ New Agent");
    deck.wait_for_string("[Command Mode Ctrl+D]");

    let records = agent_records_on(deck.attach_socket_path());
    let orchestrator = records
        .iter()
        .find(|r| {
            matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration {
                    is_start_role: true,
                    ..
                })
            )
        })
        .expect("the orchestrator role must be registered");
    let orchestrator_pane_id = orchestrator
        .pane_id_env
        .clone()
        .expect("the orchestrator role must carry a pane id");
    let cwd = orchestrator
        .cwd
        .clone()
        .expect("the orchestrator role must carry its cwd");
    // The roles spawn concurrently, so coder may not be listed yet; and it
    // stays listed only until it exits, which is why this fixture's coder
    // waits for the test's go-ahead instead of exiting on a timer.
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(15)), || {
            role_agent_id(&deck, CODER_ROLE).is_some()
        }),
        "coder must have a daemon record before it exits"
    );
    let (replaced, coder_pane) =
        role_agent_id(&deck, CODER_ROLE).expect("coder is held alive until the go-ahead below");
    std::fs::write(std::path::Path::new(&cwd).join("coder-may-exit"), b"")
        .expect("let coder's first generation exit");

    std::fs::write(
        std::path::Path::new(&cwd).join(".dot-agent-deck.toml"),
        LONG_LIVED_CONFIG,
    )
    .expect("swap coder's command to a long-lived one before restarting it");
    // PRD #1885: this edit is setup, not the subject — approve it as the user would.
    deck.approve_project_trust(std::path::Path::new(&cwd));
    retry_pane_restart_until_success(
        deck.hook_socket_path(),
        &orchestrator_pane_id,
        CODER_ROLE,
        Duration::from_secs(30),
    );
    let replaced_by_now = || role_agent_id(&deck, CODER_ROLE).filter(|(id, _)| *id != replaced);
    assert!(
        common::wait_until(Duration::from_secs(15), || replaced_by_now().is_some()),
        "the restart must publish a new generation on coder's pane"
    );
    let (live, live_pane) = replaced_by_now().expect("a new generation was just observed");
    assert_eq!(live_pane, coder_pane, "a restart keeps the role's pane");

    // Command mode, so the role cards are what the screen draws.
    deck.send_bytes(b"\x04");
    write_hook_line(
        deck.hook_socket_path(),
        &session_start_hook(
            &coder_pane,
            &live,
            "live-generation-320",
            "live-generation-marker",
        ),
    )
    .expect("post the live generation's SessionStart");
    assert!(
        deck.wait_for_grid_string_within("live-generation-marker", Duration::from_secs(10)),
        "precondition: the live generation's card must show its prompt.\nGrid:\n{}",
        deck.snapshot_grid()
    );

    // The late frame, then a barrier on the ORCHESTRATOR's pane, on one
    // connection: the daemon reads a connection's lines in order, so once the
    // barrier is drawn the late frame has been applied. The barrier is on
    // another pane so it retires nothing on coder's — a barrier from coder's
    // live generation would re-retire a card the late frame had wrongly taken
    // back, and hide the very thing this asserts.
    let late_then_barrier = format!(
        "{}\n{}",
        session_start_hook(
            &coder_pane,
            &replaced,
            "replaced-generation-320",
            "replaced-generation-marker",
        ),
        session_start_hook(
            &orchestrator_pane_id,
            &orchestrator.id,
            "orchestrator-barrier-320",
            "barrier-marker-320",
        ),
    );
    write_hook_line(deck.hook_socket_path(), &late_then_barrier)
        .expect("post the replaced generation's late SessionStart and the barrier");
    let drawn = deck.wait_for_grid_string_within("barrier-marker-320", Duration::from_secs(10));
    let grid = deck.snapshot_grid();
    assert!(
        drawn,
        "precondition: the barrier frame must be drawn.\nGrid:\n{grid}"
    );
    assert!(
        grid.contains("live-generation-marker") && !grid.contains("replaced-generation-marker"),
        "a late SessionStart from the generation `pane restart` replaced took coder's card \
         back in the attached TUI.\nGrid:\n{grid}"
    );
}
