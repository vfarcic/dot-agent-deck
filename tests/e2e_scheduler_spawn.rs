#![cfg(all(feature = "e2e", unix))]

//! L2 spawn-primitive tests for the daemon-hosted scheduler (PRD #127 Phase 2A,
//! M2.1 + M2.3). A scheduled fire (cron tick or run-now) must call the spawn
//! primitive once: auto-create the working_dir, branch on the target dir's
//! `.dot-agent-deck.toml` (orchestration tab vs single-agent card), spawn the
//! task's required `command`, and deliver the prompt into the PTY.
//!
//! Per the task's LATITUDE CLAUSE, these tests observe ONLY externally-visible
//! behavior — the daemon's agent registry (`ListAgents` / `AttachResponse`),
//! the spawned PTY's output stream (prompt echo), on-disk effects (mkdir,
//! command side effects), the failure-surfacing notifier (daemon stderr), and
//! daemon liveness. They drive the existing `RunNow` control message and do NOT
//! reference any internal `spawn()` signature, so the coder is free to choose
//! the daemon-side integration. They are RED today because
//! `make_schedule_callback` is still a logging no-op (no agent is ever spawned).

dot_agent_deck_test_harness::link!();

#[cfg(all(feature = "e2e", unix))]
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[cfg(all(feature = "e2e", unix))]
#[path = "support/inbox_route.rs"]
mod route;
#[path = "support/inbox_view.rs"]
mod view;

use std::time::Duration;

use dot_agent_deck::agent_pty::TabMembership;
use dot_agent_deck::state::SessionStatus;
use spec::spec;

const PROMPT_MARKER: &str = "SCHEDPROMPTMARKER";

/// The words of the one line an orchestrator receives when it is handed a
/// composed context with a task in it (`orchestrator_prompt_line`).
const CONTEXT_POINTER: &str = "and your task under `## Your task`";

/// Issue #222: a scheduled fire that opens an orchestration hands its
/// orchestrator (pane `pane_id`) the composed context, as `dispatch
/// --orchestration` does: one line in its inbox pointing at a context file
/// that carries the role instructions, the delegation protocol, the
/// unattended-run notice and the task's prompt as the task. The raw prompt is
/// never posted on its own. Returns the context file's text.
fn assert_orchestrator_got_its_context(daemon: &common::DaemonProc, pane_id: &str) -> String {
    assert!(
        view::wait_for(
            &daemon.attach_socket,
            pane_id,
            CONTEXT_POINTER,
            Duration::from_secs(10),
        ),
        "the orchestrator must be pointed at its composed context, not handed the bare \
         prompt; its inbox holds {:?}",
        view::text(&daemon.attach_socket, pane_id)
    );
    assert_eq!(
        view::count_containing(&daemon.attach_socket, pane_id, PROMPT_MARKER),
        0,
        "the prompt belongs inside the context file, not in the orchestrator's inbox"
    );
    let path = daemon
        .agent_records()
        .into_iter()
        .find(|r| r.pane_id_env.as_deref() == Some(pane_id))
        .and_then(|r| r.orchestrator_context_path)
        .unwrap_or_else(|| {
            panic!(
                "the orchestrator's record must name the context file it was given, got {:?}",
                daemon.agent_records()
            )
        });
    let context = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read the orchestrator context {path}: {e}"));
    for section in [
        "## Delegation protocol",
        "## Unattended run",
        "## Your task",
    ] {
        assert!(
            context.contains(section),
            "the context must carry {section:?}:\n{context}"
        );
    }
    let task = &context[context.find("## Your task").unwrap()..];
    assert!(
        task.contains(PROMPT_MARKER),
        "the task's prompt must be the context's task:\n{context}"
    );
    context
}

/// Build one `[[scheduled_tasks]]` block. `command` is written into the TOML
/// when `Some` and omitted when `None`.
fn task_block(name: &str, working_dir: &str, command: Option<&str>) -> String {
    task_block_with_shape(name, working_dir, command, None)
}

/// [`task_block`] plus issue #835's optional `shape` scalar, written only when
/// `Some` so the no-shape blocks stay byte-identical to the pre-#835 ones.
fn task_block_with_shape(
    name: &str,
    working_dir: &str,
    command: Option<&str>,
    shape: Option<&str>,
) -> String {
    let mut s = String::new();
    s.push_str("[[scheduled_tasks]]\n");
    s.push_str(&format!("name = \"{name}\"\n"));
    // A schedule that will not fire on its own during the test window; the
    // tests trigger fires explicitly via run-now.
    s.push_str("cron = \"0 0 1 1 *\"\n");
    s.push_str(&format!("working_dir = \"{working_dir}\"\n"));
    if let Some(cmd) = command {
        s.push_str(&format!("command = \"{cmd}\"\n"));
    }
    s.push_str(&format!("prompt = \"{PROMPT_MARKER}\"\n"));
    if let Some(shape) = shape {
        s.push_str(&format!("shape = \"{shape}\"\n"));
    }
    s.push_str("enabled = true\n\n");
    s
}

#[cfg(unix)]
fn write_executable(path: &std::path::Path, contents: &str) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::write(path, contents).expect("write scheduler recorder executable");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .expect("chmod scheduler recorder executable");
}

/// Scenario: Register one task whose `working_dir` does not exist, one whose
/// `working_dir` is uncreatable (its parent is a regular file), and one control
/// task with a valid dir. Fire the missing-dir task via run-now and assert the
/// directory is created (`mkdir -p`) and an agent is spawned. Fire the
/// uncreatable task and assert the daemon does NOT crash, the path is not
/// created, a failure notification is surfaced (daemon stderr), and the control
/// task still spawns afterward — proving one bad fire doesn't wedge the daemon.
#[spec("scheduler/spawn/001")]
#[test]
fn spawn_001_mkdir_and_uncreatable_path() {
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let base = scratch.path();

    let missing_dir = base.join("created-on-fire");
    let good_dir = base.join("good");
    std::fs::create_dir_all(&good_dir).expect("create good dir");
    // A regular file whose "subdir" can never be created (ENOTDIR).
    let blocking_file = base.join("not-a-dir");
    std::fs::write(&blocking_file, b"x").expect("write blocking file");
    let uncreatable = blocking_file.join("sub");

    let mut toml = String::new();
    toml.push_str(&task_block(
        "mk",
        &missing_dir.to_string_lossy(),
        Some("cat"),
    ));
    toml.push_str(&task_block(
        "bad",
        &uncreatable.to_string_lossy(),
        Some("cat"),
    ));
    toml.push_str(&task_block(
        "good",
        &good_dir.to_string_lossy(),
        Some("cat"),
    ));

    let mut daemon = common::spawn_daemon_serve(Some(&toml), "0");

    // Missing dir: a fire creates it, then spawns.
    daemon.run_now("mk").expect("run-now mk");
    let records = daemon.wait_for_agent_count(1, Duration::from_secs(10));
    assert!(
        missing_dir.is_dir(),
        "fire into a missing working_dir must create it (mkdir -p)"
    );
    assert!(
        !records.is_empty(),
        "fire into a missing working_dir must spawn an agent, got {records:?}"
    );

    let count_before_bad = daemon.agent_records().len();

    // Uncreatable dir: a fire surfaces a notification and does not crash.
    daemon.run_now("bad").expect("run-now bad");
    assert!(
        daemon.wait_for_stderr_contains("sub", Duration::from_secs(10)),
        "uncreatable working_dir should surface a failure notification mentioning the path"
    );
    assert!(
        !uncreatable.exists(),
        "the uncreatable path must not have been created"
    );
    assert!(
        daemon.is_alive_public(),
        "daemon must not crash on a working_dir creation failure"
    );

    // Other tasks keep working after the bad fire.
    daemon.run_now("good").expect("run-now good");
    let after = daemon.wait_for_agent_count(count_before_bad + 1, Duration::from_secs(10));
    assert!(
        after.len() > count_before_bad,
        "a healthy task must still spawn after a sibling task's mkdir failure"
    );
}

/// Scenario: Register one task whose `working_dir` contains a
/// `.dot-agent-deck.toml` with an `[[orchestrations]]` block (an `orchestrator`
/// and a `coder` role, both running `cat`), and one task whose `working_dir`
/// has no config. Fire both via run-now. Assert the orchestration fire produces
/// an `orchestrator` and a `coder` role pane, each named by its role, and that
/// the orchestrator is pointed at a composed context listing the coder, the
/// delegation protocol and the prompt as its task (issue #222); assert the plain
/// fire produces a non-orchestration single-agent card with the prompt posted
/// to its inbox.
#[spec("scheduler/spawn/002")]
#[test]
fn spawn_002_orchestration_vs_single_agent() {
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let base = scratch.path();

    // Orchestration target dir.
    let orch_dir = base.join("orch");
    std::fs::create_dir_all(&orch_dir).expect("create orch dir");
    std::fs::write(
        orch_dir.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"digest\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
         [[orchestrations.roles]]\nname = \"coder\"\ncommand = \"cat\"\n\
         description = \"Writes the code CODERDESCRIPTIONMARKER\"\n",
    )
    .expect("write orchestration config");

    // Plain single-agent target dir (no .dot-agent-deck.toml).
    let single_dir = base.join("single");
    std::fs::create_dir_all(&single_dir).expect("create single dir");

    let mut toml = String::new();
    // `command` is required for every task to LOAD, even an orchestration
    // target whose fire is driven by the target dir's role command (so this
    // value is ignored at fire time). Without it the loader skips the entry and
    // `run-now orch` would error on an unknown task.
    toml.push_str(&task_block(
        "orch",
        &orch_dir.to_string_lossy(),
        Some("cat"),
    ));
    toml.push_str(&task_block(
        "single",
        &single_dir.to_string_lossy(),
        Some("cat"),
    ));

    let daemon = common::spawn_daemon_serve(Some(&toml), "0");

    // Orchestration fire → orchestrator-role agent in an orchestration tab.
    daemon.run_now("orch").expect("run-now orch");
    let records = daemon.wait_for_agent_count(2, Duration::from_secs(10));
    let orchestrator = records.iter().find(|r| {
        matches!(
            &r.tab_membership,
            Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
        )
    });
    let orchestrator = orchestrator.unwrap_or_else(|| {
        panic!("orchestration fire must spawn an `orchestrator` role pane, got {records:?}")
    });
    // Each role pane is named by its role, not by the task: the name a
    // reconnecting client titles the pane with.
    let mut names: Vec<_> = records
        .iter()
        .map(|r| r.display_name.clone().unwrap_or_default())
        .collect();
    names.sort();
    assert_eq!(names, ["coder", "orchestrator"], "{records:?}");
    let context = assert_orchestrator_got_its_context(
        &daemon,
        orchestrator
            .pane_id_env
            .as_deref()
            .expect("the agent's pane id"),
    );
    assert!(
        context.contains("CODERDESCRIPTIONMARKER"),
        "the context must list the coder among the available agents:\n{context}"
    );

    // Plain fire → single-agent (non-orchestration) card.
    daemon.run_now("single").expect("run-now single");
    let single = daemon
        .wait_for_agent_where(
            |r| !matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })),
            Duration::from_secs(10),
        )
        .expect("plain fire must spawn a non-orchestration single-agent card");
    assert!(
        view::wait_for(
            &daemon.attach_socket,
            single.pane_id_env.as_deref().expect("the agent's pane id"),
            PROMPT_MARKER,
            Duration::from_secs(10),
        ),
        "the prompt must be delivered to the single-agent card"
    );
}

/// Scenario: Register one task whose `working_dir` holds a config with THREE
/// `[[orchestrations]]` — a roleless placeholder first, then `first-real`, then
/// `chosen` carrying `default = true`, each spawnable role running `cat`. Fire it
/// via run-now and assert the fire opens the `chosen` orchestration's tab and
/// hands the prompt to its orchestrator role as its task: not a single-agent card (which
/// the roleless slot-0 used to produce), and not `first-real` (which file order
/// would produce).
#[spec("scheduler/spawn/008")]
#[test]
fn spawn_008_declared_default_orchestration_beats_slot_zero_and_file_order() {
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let target = scratch.path().join("multi");
    std::fs::create_dir_all(&target).expect("create target dir");

    // Both halves of issue #704 in one file. The roleless block in slot 0 is what
    // used to send this fire to a single-agent card; `chosen` sitting LAST is
    // what makes the declaration observable rather than coincidental.
    std::fs::write(
        target.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"placeholder\"\nroles = []\n\n\
         [[orchestrations]]\nname = \"first-real\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
         [[orchestrations]]\nname = \"chosen\"\ndefault = true\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
    )
    .expect("write multi-orchestration config");

    let toml = task_block("multi", &target.to_string_lossy(), Some("cat"));
    let daemon = common::spawn_daemon_serve(Some(&toml), "0");

    daemon.run_now("multi").expect("run-now multi");
    let records = daemon.wait_for_agent_count(1, Duration::from_secs(10));

    let orchestration_name = records.iter().find_map(|r| match &r.tab_membership {
        Some(TabMembership::Orchestration { name, .. }) => Some(name.clone()),
        _ => None,
    });
    let orchestration_name = orchestration_name.unwrap_or_else(|| {
        panic!(
            "the fire opened no orchestration tab at all — a roleless block in slot 0 must not \
             degrade a scheduled fire to a single-agent card while `--list-targets` is still \
             offering the repo's spawnable orchestrations. Records: {records:?}"
        )
    });
    assert_eq!(
        orchestration_name, "chosen",
        "the orchestration declaring `default = true` must win over the one that merely comes \
         first in the file — otherwise the declaration is decoration and reordering the file \
         still changes which provider every scheduled run uses"
    );

    let orchestrator = records
        .iter()
        .find(|r| {
            matches!(
                &r.tab_membership,
                Some(TabMembership::Orchestration { role_name, .. }) if role_name == "orchestrator"
            )
        })
        .expect("the chosen orchestration must bring up its start role");
    // And the scheduled prompt must actually reach it — selecting the right
    // orchestration and then delivering nowhere is the same outage with a
    // better-looking registry.
    assert_orchestrator_got_its_context(
        &daemon,
        orchestrator
            .pane_id_env
            .as_deref()
            .expect("the agent's pane id"),
    );
}

/// Scenario: Register one task whose explicit `command` touches a unique marker
/// file on startup. Fire it via run-now and assert the marker appears — proving
/// the scheduler spawns the configured `command` itself. (The former
/// omitted-command -> `$SHELL` fallback no longer exists: `command` is now a
/// required field, so there is no implicit-shell case left to exercise.)
#[spec("scheduler/spawn/003")]
#[test]
fn spawn_003_command_is_honored() {
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let base = scratch.path();

    let cmd_dir = base.join("cmd");
    std::fs::create_dir_all(&cmd_dir).expect("create cmd dir");

    let cmd_marker = base.join("CMD_RAN");

    let explicit_command = format!(
        "touch \\\"{}\\\"; exec sleep 30",
        cmd_marker.to_string_lossy()
    );

    let toml = task_block(
        "with-cmd",
        &cmd_dir.to_string_lossy(),
        Some(&explicit_command),
    );
    let daemon = common::spawn_daemon_serve(Some(&toml), "0");

    daemon.run_now("with-cmd").expect("run-now with-cmd");

    assert!(
        common::wait_for_path(&cmd_marker, Duration::from_secs(10)),
        "the configured command must be the process spawned (CMD_RAN marker)"
    );
}

/// Scenario: Fire a single scheduled task without a SessionStart hook. One agent and one bound inbox message appear; the pane fetches the prompt through its token-led doorbell rather than receiving prompt bytes on stdin.
#[spec("scheduler/spawn/004")]
#[test]
#[cfg(unix)]
fn spawn_004_fires_spawn_exactly_once_and_delivers() {
    route::scheduled(None);
}

/// Scenario: Fire one scheduled single-agent task whose command is bare Codex
/// and one scheduled orchestration whose start-role command is bare Codex, with
/// recorder binaries ahead of PATH. Both scheduler paths must launch through
/// `dot-agent-deck wrap --agent codex -- codex`, never bare Codex.
#[spec("scheduler/spawn/006")]
#[test]
#[cfg(unix)]
fn spawn_006_single_and_role_codex_commands_are_wrapped() {
    let scratch = common::harness_tempdir().expect("scheduler wrapper scratch");
    let bin_dir = scratch.path().join("bin");
    let single_dir = scratch.path().join("single");
    let orch_dir = scratch.path().join("orchestration");
    let record = scratch.path().join("launch.log");
    std::fs::create_dir_all(&bin_dir).expect("create recorder bin dir");
    std::fs::create_dir_all(&single_dir).expect("create single-agent dir");
    std::fs::create_dir_all(&orch_dir).expect("create orchestration dir");
    write_executable(
        &bin_dir.join("dot-agent-deck"),
        "#!/bin/sh\nprintf 'WRAPPED %s\\n' \"$*\" >> \"$CODEX_SCHED_RECORD\"\nexec cat\n",
    );
    write_executable(
        &bin_dir.join("codex"),
        "#!/bin/sh\nprintf 'BARE codex %s\\n' \"$*\" >> \"$CODEX_SCHED_RECORD\"\nexec cat\n",
    );
    std::fs::write(
        orch_dir.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"wrapped\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"codex\"\nstart = true\n",
    )
    .expect("write scheduler orchestration config");

    let mut schedules = task_block("single-codex", &single_dir.to_string_lossy(), Some("codex"));
    schedules.push_str(&task_block(
        "role-codex",
        &orch_dir.to_string_lossy(),
        Some("codex"),
    ));
    let path = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").expect("test runner PATH")
    );
    let wrap_bin = bin_dir.join("dot-agent-deck");
    let daemon = common::spawn_daemon_serve_with_env(
        Some(&schedules),
        "0",
        &[
            ("PATH", path.as_str()),
            (
                "CODEX_SCHED_RECORD",
                record.to_str().expect("record path UTF-8"),
            ),
            // The rewrite names the co-located build by absolute path now, so a
            // fake `dot-agent-deck` on PATH is no longer what the wrapper
            // resolves to. Point the rewrite at the recorder explicitly.
            (
                "DOT_AGENT_DECK_WRAP_BIN",
                wrap_bin.to_str().expect("wrap bin path UTF-8"),
            ),
        ],
    );

    daemon
        .run_now("single-codex")
        .expect("run single Codex schedule");
    assert!(
        common::wait_for_file_substr_count(&record, "WRAPPED", 1, Duration::from_secs(10)),
        "scheduled single-agent Codex command never launched"
    );
    daemon
        .run_now("role-codex")
        .expect("run role Codex schedule");
    assert!(
        common::wait_for_file_substr_count(&record, "WRAPPED", 2, Duration::from_secs(10)),
        "scheduled orchestration Codex role never launched"
    );
    // PRD #20 §4.2.1: the daemon's startup scoped-trust step runs `codex
    // app-server` to read Codex's own hook hashes, which this PATH recorder also
    // logs. It is a metadata probe, not an agent launch, so it is filtered out.
    let launches = common::recorded_agent_launches(&record);
    assert_eq!(
        launches,
        vec![
            "WRAPPED wrap --agent codex -- codex",
            "WRAPPED wrap --agent codex -- codex",
        ],
        "scheduled single-agent and role spawns must both cross the Wrapper strategy exactly once; observed:\n{}",
        launches.join("\n")
    );
}

/// Scenario: Fire a plain scheduled task through the real daemon `RunNow` callback so it reaches `spawn_or_reuse`, then report `running` from the spawned pane through the real non-`SessionStart` `agent-event` CLI. Assert `ListAgents` joins the resulting `Thinking` lifecycle snapshot to that scheduler-created registry record instead of leaving its live status empty.
#[spec("scheduler/spawn/007")]
#[test]
fn spawn_007_scheduler_agent_event_joins_registry_record() {
    let scratch = common::harness_tempdir().expect("scheduler status-join scratch");
    let work = scratch.path().join("status-join");
    std::fs::create_dir_all(&work).expect("create scheduled status-join working dir");
    let schedules = task_block("status-join", &work.to_string_lossy(), Some("cat"));
    // This CLI is an outside sender impersonating the scheduled pane.
    let daemon = common::spawn_daemon_serve_with_env(
        Some(&schedules),
        "0",
        &[("DOT_AGENT_DECK_HOOK_PROVENANCE", "warn")],
    );

    daemon
        .run_now("status-join")
        .expect("fire scheduled status-join task through RunNow");
    let records = daemon.wait_for_agent_count(1, Duration::from_secs(10));
    let record = records
        .first()
        .unwrap_or_else(|| panic!("scheduled spawn never registered an agent: {records:?}"));
    let agent_id = record.id.clone();
    let pane_id = record
        .pane_id_env
        .clone()
        .expect("scheduler-created pane must carry its generated pane id");

    let output = daemon.run_agent_event(&pane_id, Some(&agent_id), "running");
    assert!(
        output.status.success(),
        "the real non-SessionStart `agent-event --type running` CLI failed for the scheduled pane: status={:?} stdout={:?} stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let joined = daemon.wait_for_agent_where(
        |candidate| {
            candidate.id == agent_id
                && candidate.pane_id_env.as_deref() == Some(pane_id.as_str())
                && candidate
                    .live
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.status == SessionStatus::Thinking)
        },
        Duration::from_secs(10),
    );
    assert!(
        joined.is_some(),
        "the scheduler's spawn_or_reuse pane must be admitted into daemon state so its real lifecycle report joins the registry record; expected agent={agent_id:?} pane={pane_id:?}, got {:?}",
        daemon.agent_records()
    );
}

/// Scenario: Point three tasks at ONE `working_dir` that defines two
/// `[[orchestrations]]` (`team`, and `other` carrying `default = true`), so
/// every fire would derive an orchestration if left to the config. Fire a task
/// carrying `shape = "single"` and assert it opens a NON-orchestration card that
/// actually runs the task's own `command` (an on-disk marker) with the prompt
/// delivered; fire one carrying `shape = "orchestration:team"` and assert it
/// opens the NAMED team rather than the declared default; fire one carrying
/// `shape = "orchestration:nope"` and assert the fire is abandoned — a
/// notification naming the bad value and listing what IS available, no new
/// agent, and a daemon that keeps serving.
#[spec("scheduler/spawn/009")]
#[test]
fn spawn_009_declared_shape_overrides_the_target_dirs_config() {
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let base = scratch.path();

    // ONE target dir for all three tasks: the override has to be what separates
    // their outcomes, not the directory. `other` carries `default = true` so the
    // `orchestration:team` case proves the NAME won rather than the default.
    let target = base.join("repo");
    std::fs::create_dir_all(&target).expect("create target dir");
    std::fs::write(
        target.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"team\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n\n\
         [[orchestrations]]\nname = \"other\"\ndefault = true\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
    )
    .expect("write orchestration config");

    // The marker is the proof that `command` was not merely stored but RUN —
    // "the schedule silently ignores its own command" is the defect under test,
    // and a single-agent card alone would not distinguish it from a card running
    // something else.
    let cmd_marker = base.join("SINGLE_SHAPE_CMD_RAN");
    let single_command = format!("touch \\\"{}\\\"; exec cat", cmd_marker.to_string_lossy());

    let mut toml = String::new();
    toml.push_str(&task_block_with_shape(
        "forced-single",
        &target.to_string_lossy(),
        Some(&single_command),
        Some("single"),
    ));
    toml.push_str(&task_block_with_shape(
        "forced-named",
        &target.to_string_lossy(),
        Some("cat"),
        Some("orchestration:team"),
    ));
    toml.push_str(&task_block_with_shape(
        "forced-missing",
        &target.to_string_lossy(),
        Some("cat"),
        Some("orchestration:nope"),
    ));

    let mut daemon = common::spawn_daemon_serve(Some(&toml), "0");

    // `shape = "single"` in a dir that defines orchestrations → ONE plain card,
    // running the task's own command, with the prompt delivered to it.
    daemon
        .run_now("forced-single")
        .expect("run-now forced-single");
    let single = daemon
        .wait_for_agent_where(
            |r| !matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })),
            Duration::from_secs(10),
        )
        .unwrap_or_else(|| {
            panic!(
                "`shape = \"single\"` must open a single-agent card even though the dir \
                 defines [[orchestrations]], got {:?}",
                daemon.agent_records()
            )
        });
    assert!(
        common::wait_for_path(&cmd_marker, Duration::from_secs(10)),
        "`shape = \"single\"` must actually RUN the task's `command` (marker file), \
         not merely open a card"
    );
    assert!(
        view::wait_for(
            &daemon.attach_socket,
            single.pane_id_env.as_deref().expect("the agent's pane id"),
            PROMPT_MARKER,
            Duration::from_secs(10),
        ),
        "the prompt must be delivered to the forced single-agent card"
    );
    assert_eq!(
        daemon
            .agent_records()
            .iter()
            .filter(|r| matches!(r.tab_membership, Some(TabMembership::Orchestration { .. })))
            .count(),
        0,
        "`shape = \"single\"` must spawn NO orchestration role panes, got {:?}",
        daemon.agent_records()
    );

    // `shape = "orchestration:team"` → the NAMED orchestration, not the one
    // carrying `default = true`.
    daemon
        .run_now("forced-named")
        .expect("run-now forced-named");
    let named = daemon
        .wait_for_agent_where(
            |r| {
                matches!(
                    &r.tab_membership,
                    Some(TabMembership::Orchestration { name, .. })
                        if name == "team"
                )
            },
            Duration::from_secs(10),
        )
        .unwrap_or_else(|| {
            panic!(
                "`shape = \"orchestration:team\"` must open the NAMED orchestration, not the \
                 `default = true` one, got {:?}",
                daemon.agent_records()
            )
        });
    // The prompt reaches the named orchestration's start role, as its task.
    assert_orchestrator_got_its_context(
        &daemon,
        named.pane_id_env.as_deref().expect("the agent's pane id"),
    );

    // `shape = "orchestration:nope"` → abandoned fire, surfaced, nothing spawned.
    let before = daemon.agent_records().len();
    daemon
        .run_now("forced-missing")
        .expect("run-now forced-missing");
    assert!(
        daemon.wait_for_stderr_contains("nope", Duration::from_secs(10)),
        "a shape naming an undefined orchestration must surface a notification naming it"
    );
    assert!(
        daemon.wait_for_stderr_contains("team", Duration::from_secs(10)),
        "the failure notification must list the orchestrations that ARE available"
    );
    // Never a silent degrade to some other shape: that is the defect #835 removes.
    // No settle wait is needed and none is allowed (Decision 21): the two stderr
    // waits above are the positive signal that this fire ran to completion and
    // was abandoned, so the registry count is meaningful the moment they return.
    assert_eq!(
        daemon.agent_records().len(),
        before,
        "an unresolvable shape must fire NOTHING (no degrade to a card or another \
         orchestration), got {:?}",
        daemon.agent_records()
    );
    assert!(
        daemon.is_alive_public(),
        "daemon must not crash on an unresolvable shape"
    );
}

/// Scenario: Register one task whose `working_dir` defines a one-role
/// orchestration (`orchestrator`, running `cat`), and fire it via run-now: one
/// orchestrator comes up, handed its context. Fire it again with the same
/// prompt: the fire goes into the same orchestration, with no new agent. Change
/// the prompt with `schedule update` and fire once more: a second orchestration
/// opens, and its orchestrator's context carries the new prompt as its task,
/// so a later compaction cannot re-arm the first orchestrator's old task for
/// the new prompt (issue #222).
#[spec("scheduler/spawn/010")]
#[test]
fn spawn_010_a_changed_prompt_opens_a_new_orchestration_rather_than_reusing_one() {
    const NEW_PROMPT: &str = "CHANGEDSCHEDPROMPT";
    let scratch = common::harness_tempdir().expect("scratch tempdir");
    let orch_dir = scratch.path().join("orch");
    std::fs::create_dir_all(&orch_dir).expect("create orch dir");
    std::fs::write(
        orch_dir.join(".dot-agent-deck.toml"),
        "[[orchestrations]]\nname = \"digest\"\n\n\
         [[orchestrations.roles]]\nname = \"orchestrator\"\ncommand = \"cat\"\nstart = true\n",
    )
    .expect("write orchestration config");
    let toml = task_block("orch", &orch_dir.to_string_lossy(), Some("cat"));
    let daemon = common::spawn_daemon_serve(Some(&toml), "0");

    daemon.run_now("orch").expect("first run-now");
    let first = daemon.wait_for_agent_count(1, Duration::from_secs(10));
    let first_pane = first[0].pane_id_env.clone().expect("the agent's pane id");
    assert_orchestrator_got_its_context(&daemon, &first_pane);

    // The same prompt: the fire reuses the orchestration it opened.
    daemon.run_now("orch").expect("second run-now");
    assert!(
        view::wait_for(
            &daemon.attach_socket,
            &first_pane,
            PROMPT_MARKER,
            Duration::from_secs(10),
        ),
        "the second fire's prompt must be posted to the same orchestrator"
    );
    assert_eq!(
        daemon.agent_records().len(),
        1,
        "a fire with the task the orchestrator already carries reuses its tab: {:?}",
        daemon.agent_records()
    );

    // A changed prompt: a second orchestration, carrying the new task.
    let out = daemon.run_schedule_cli(&["update", "--name", "orch", "--prompt", NEW_PROMPT]);
    assert!(
        out.status.success(),
        "schedule update failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    daemon.run_now("orch").expect("third run-now");
    let records = daemon.wait_for_agent_count(2, Duration::from_secs(10));
    let second_pane = records
        .iter()
        .filter_map(|r| r.pane_id_env.clone())
        .find(|pane| *pane != first_pane)
        .expect("the changed prompt opens a second orchestrator");
    let context = std::fs::read_to_string(
        records
            .iter()
            .find(|r| r.pane_id_env.as_deref() == Some(second_pane.as_str()))
            .and_then(|r| r.orchestrator_context_path.clone())
            .expect("the second orchestrator's record names its context"),
    )
    .expect("read the second orchestrator's context");
    let task = &context[context.find("## Your task").expect("a task section")..];
    assert!(
        task.contains(NEW_PROMPT) && !task.contains(PROMPT_MARKER),
        "the new orchestrator's task must be the changed prompt:\n{context}"
    );
    assert_eq!(
        view::count_containing(&daemon.attach_socket, &first_pane, NEW_PROMPT),
        0,
        "the changed prompt must not be posted into the first orchestrator"
    );
}
