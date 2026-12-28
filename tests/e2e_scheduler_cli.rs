#![cfg(feature = "e2e")]

//! L2 CLI-writer test for the daemon-hosted scheduler.
//! PRD #127 catalog `scheduler/cli/002` (M1.5).
//!
//! `dot-agent-deck schedule add` is the single validated writer: it must write
//! to the fixed global `schedules.toml` regardless of cwd and then trigger a
//! daemon reload so the running daemon picks the new task up live.

dot_agent_deck_test_harness::link!();

use spec::spec;

/// Scenario: Start `daemon serve` (idle disabled) with no schedules. From an
/// arbitrary cwd that is NOT the global config dir, run `dot-agent-deck
/// schedule add --name cli-task …` with `DOT_AGENT_DECK_SCHEDULES` pointing at
/// the global path. Assert the command succeeds, the entry lands in the global
/// `schedules.toml` (and nothing is written under the cwd), and the running
/// daemon registers the task via the add-triggered reload — probed by
/// `schedule run-now --name cli-task` exiting cleanly (it errors on an unknown
/// task).
#[spec("scheduler/cli/002")]
#[test]
fn cli_002_add_writes_global_and_daemon_reloads() {
    let daemon = common::spawn_daemon_serve(None, "0");

    // An arbitrary working directory, deliberately not the global config dir.
    let cwd = common::race_safe_tempdir();

    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "add",
            "--name",
            "cli-task",
            "--command",
            "claude",
            "--cron",
            "*/5 * * * * *",
            "--working-dir",
            "/tmp",
            "--prompt",
            "scheduled hello",
            "--enabled",
            "true",
        ],
    );
    assert!(
        out.status.success(),
        "schedule add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // (a) Entry written to the GLOBAL path, regardless of cwd.
    let global =
        std::fs::read_to_string(&daemon.schedules_path).expect("global schedules.toml exists");
    assert!(
        global.contains("cli-task"),
        "global schedules.toml should contain the new task, got:\n{global}"
    );
    assert!(
        !cwd.path().join("schedules.toml").exists(),
        "the writer must not drop a schedules.toml under the cwd"
    );

    // (b) Running daemon picked it up via the add-triggered reload.
    assert!(
        daemon.wait_for_schedule_registered("cli-task"),
        "daemon did not register cli-task via the add-triggered reload"
    );
}

/// Scenario: Start `daemon serve` (idle disabled) with no schedules. From an
/// arbitrary cwd, run `dot-agent-deck schedule add` with a complete, valid set
/// of flags (--name, --cron, --working-dir, --prompt, --enabled) but
/// deliberately NO --command. Assert the writer REJECTS it: the process exits
/// non-zero and prints a clear error to stderr indicating that --command is
/// required (a schedule needs an agent command to act on its prompt — a
/// silent fallback to a bare $SHELL cannot). This is the exact invocation
/// `cli_002` proves succeeds today, so asserting failure pins the new
/// required-command contract.
#[spec("scheduler/cli/003")]
#[test]
fn cli_003_add_requires_command() {
    let daemon = common::spawn_daemon_serve(None, "0");

    // An arbitrary working directory, deliberately not the global config dir.
    let cwd = common::race_safe_tempdir();

    // Same complete invocation as cli_002, MINUS --command.
    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "add",
            "--name",
            "needs-command",
            "--cron",
            "*/5 * * * * *",
            "--working-dir",
            "/tmp",
            "--prompt",
            "scheduled hello",
            "--enabled",
            "true",
        ],
    );

    // (a) Non-zero exit: the writer must reject a missing --command instead of
    // silently accepting it (which later falls back to a bare $SHELL).
    assert!(
        !out.status.success(),
        "schedule add without --command should FAIL with a non-zero exit, but it \
         exited successfully.\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // (b) Clear, observable error naming --command as the required field.
    let stderr = String::from_utf8_lossy(&out.stderr).to_lowercase();
    assert!(
        stderr.contains("command") && stderr.contains("required"),
        "stderr should clearly state that --command is required, got:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );
}

/// Scenario: Start `daemon serve` with no schedules. Run the real
/// `dot-agent-deck schedule add --shape single`, assert the flag lands in the
/// global `schedules.toml` and the running daemon registers the task. Then run
/// `schedule list` and assert it prints the shape (and `config-derived` for a
/// task without one). Then run `schedule update --shape orchestration:review`
/// and assert the running daemon re-registers the task — a shape-only edit is
/// fire-affecting. Finally assert an invalid `--shape` exits non-zero and does
/// not change the file.
#[spec("scheduler/cli/005")]
#[test]
fn cli_005_shape_flag_writes_lists_and_reloads() {
    let daemon = common::spawn_daemon_serve(None, "0");
    let cwd = common::race_safe_tempdir();

    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "add",
            "--name",
            "shaped-task",
            "--cron",
            "0 9 * * *",
            "--working-dir",
            "/tmp",
            "--command",
            "cat",
            "--prompt",
            "go",
            "--shape",
            "single",
        ],
    );
    assert!(
        out.status.success(),
        "schedule add --shape single should succeed.\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );

    // A second task with NO shape, so `list` can be checked for both states.
    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "add",
            "--name",
            "derived-task",
            "--cron",
            "0 10 * * *",
            "--working-dir",
            "/tmp",
            "--command",
            "cat",
            "--prompt",
            "go",
        ],
    );
    assert!(out.status.success(), "plain schedule add should succeed");

    // (a) The flag reaches the file and round-trips through the loader.
    let global =
        std::fs::read_to_string(&daemon.schedules_path).expect("global schedules.toml exists");
    let loaded = dot_agent_deck::config::LoadedSchedules::parse(&global);
    assert!(
        loaded.errors.is_empty(),
        "the written task must round-trip with no load errors, got: {:?}",
        loaded.errors
    );
    let shaped = loaded
        .tasks
        .iter()
        .find(|t| t.name == "shaped-task")
        .expect("shaped-task present after round-trip");
    assert_eq!(shaped.shape.as_deref(), Some("single"));
    let derived = loaded
        .tasks
        .iter()
        .find(|t| t.name == "derived-task")
        .expect("derived-task present after round-trip");
    assert!(
        derived.shape.is_none(),
        "an omitted --shape must stay unset"
    );

    // (b) The running daemon registered it via the add-triggered reload.
    assert!(
        daemon.wait_for_schedule_registered("shaped-task"),
        "the daemon must register a --shape task via the add-triggered reload"
    );

    // (c) `schedule list` shows the shape, including the unset case — the whole
    //     point of the column is that the ABSENCE is what surprises.
    let out = daemon.run_schedule_cli_from(cwd.path(), &["list"]);
    let listing = String::from_utf8_lossy(&out.stdout);
    let shaped_line = listing
        .lines()
        .find(|l| l.contains("shaped-task"))
        .expect("shaped-task row present in `schedule list`");
    let derived_line = listing
        .lines()
        .find(|l| l.contains("derived-task"))
        .expect("derived-task row present in `schedule list`");
    assert!(
        shaped_line.contains("shape=single"),
        "`schedule list` must show a set shape, got: {shaped_line:?}"
    );
    assert!(
        derived_line.contains("shape=config-derived"),
        "`schedule list` must spell out an unset shape, got: {derived_line:?}"
    );

    // (d) A shape-only `update` is fire-affecting: the running daemon must
    //     re-register the task rather than keep firing the old shape.
    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "update",
            "--name",
            "shaped-task",
            "--shape",
            "orchestration:review",
        ],
    );
    assert!(
        out.status.success(),
        "schedule update --shape should succeed.\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr),
    );
    let global =
        std::fs::read_to_string(&daemon.schedules_path).expect("global schedules.toml exists");
    let loaded = dot_agent_deck::config::LoadedSchedules::parse(&global);
    assert_eq!(
        loaded
            .tasks
            .iter()
            .find(|t| t.name == "shaped-task")
            .expect("shaped-task still present")
            .shape
            .as_deref(),
        Some("orchestration:review"),
        "the updated shape must be written"
    );
    assert!(
        daemon.wait_for_schedule_registered("shaped-task"),
        "a shape-only update must leave the task registered and firable"
    );

    // (e) An invalid shape is refused, non-zero, and changes nothing.
    let before =
        std::fs::read_to_string(&daemon.schedules_path).expect("global schedules.toml exists");
    let out = daemon.run_schedule_cli_from(
        cwd.path(),
        &[
            "add",
            "--name",
            "bad-shape",
            "--cron",
            "0 9 * * *",
            "--working-dir",
            "/tmp",
            "--command",
            "cat",
            "--prompt",
            "go",
            "--shape",
            "team",
        ],
    );
    assert!(
        !out.status.success(),
        "an invalid --shape must exit non-zero, got success.\nstdout:\n{}",
        String::from_utf8_lossy(&out.stdout),
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        combined.contains("shape"),
        "the rejection must name the field, got: {combined}"
    );
    // The message is read off a terminal, so it must not carry the source's own
    // indentation — `cargo fmt` once rewrote a line-continuation into real
    // spaces here, and no gate caught it.
    assert!(
        !combined.contains("shape \"team\":  "),
        "the rejection must not carry source indentation, got: {combined}"
    );
    let after =
        std::fs::read_to_string(&daemon.schedules_path).expect("global schedules.toml exists");
    assert_eq!(
        before, after,
        "a refused --shape must not modify schedules.toml"
    );
}

/// Scenario: a running daemon holds three schedules: one whose folder cannot be
/// created, one whose team's instructions cannot be published, and a good one.
/// `schedule run-now` exits non-zero for the first two and prints why, without
/// saying `ran`; `schedule list` then shows the team's refusal. For the good one
/// it still prints `ran` and exits 0.
#[spec("scheduler/cli/006")]
#[test]
fn cli_006_run_now_reports_a_run_that_started_nothing() {
    let scratch = common::race_safe_tempdir();
    let file = scratch.path().join("a-file");
    std::fs::write(&file, b"in the way").unwrap();
    let team = scratch.path().join("team");
    let good = scratch.path().join("good");
    std::fs::create_dir(&team).unwrap();
    std::fs::create_dir(&good).unwrap();
    std::fs::write(
        team.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"team\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
         [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"cat\"\n",
    )
    .unwrap();
    std::fs::write(team.join(".dot-agent-deck"), b"in the way").unwrap();
    let task = |name: &str, dir: &std::path::Path| {
        format!(
            "[[scheduled_tasks]]\nname = \"{name}\"\ncron = \"0 0 1 1 *\"\n\
             working_dir = \"{}\"\ncommand = \"cat\"\nprompt = \"hello\"\nenabled = true\n\n",
            dir.display()
        )
    };
    let schedules = task("no-folder", &file.join("below"))
        + &task("no-instructions", &team)
        + &task("good", &good);
    let daemon = common::spawn_daemon_serve(Some(&schedules), "0");
    let run = |name: &str| {
        let out = daemon.run_schedule_cli(&["run-now", "--name", name]);
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };

    for (name, why) in [
        ("no-folder", "failed to create working_dir"),
        ("no-instructions", ".dot-agent-deck could not be created"),
    ] {
        let (ok, out, err) = run(name);
        assert!(!ok, "{name}: a run that started nothing fails: {out}{err}");
        assert!(!out.contains("ran "), "{name}: {out}");
        assert!(
            err.contains(&format!("not started {name}: ")) && err.contains(why),
            "{name}: says why: {err}"
        );
    }
    assert!(daemon.agent_records().is_empty(), "nothing was started");
    let listed = daemon.run_schedule_cli(&["list"]);
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    assert!(listed.contains("last fire refused"), "{listed}");

    let (ok, out, err) = run("good");
    assert!(ok && out.contains("ran good"), "{out}{err}");
}
