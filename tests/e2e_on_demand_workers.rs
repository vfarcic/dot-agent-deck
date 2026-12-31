#![cfg(all(feature = "e2e", unix))]

//! PTY-attached, credential-free coverage for on-demand orchestration instances.

dot_agent_deck_test_harness::link!();
#[path = "support/directory_repository.rs"]
#[cfg(target_os = "linux")]
mod directory;
#[path = "support/inbox_view.rs"]
mod view;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;
use std::cell::RefCell;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn has_role_card(grid: &str, name: &str) -> bool {
    let label = format!("· {name} ");
    grid.lines().any(|line| line.contains(&label))
}

fn launch() -> TuiDeck {
    launch_with(TuiDeck::builder())
}

fn launch_with(builder: common::TuiDeckBuilder) -> TuiDeck {
    let deck = builder
        .with_pty_size(160, 45)
        .with_env("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0")
        .launch_with_fixture("on-demand-workers");
    // Commands run inside the actual caller's pane with its daemon-minted
    // provenance. Each agent generation has its own sequential command queue.
    std::fs::write(
        deck.workdir().join("worker.sh"),
        r#"#!/bin/sh
n=1
while :; do
    base="actor-${DOT_AGENT_DECK_AGENT_ID}-$n"
    while [ ! -f "$base.sh" ]; do sleep 0.05; done
    sh "$base.sh" > "$base.out" 2>&1
    result=$?
    printf '%s\n' "$result" > "$base.rc.tmp"
    mv "$base.rc.tmp" "$base.rc"
    n=$((n + 1))
done
"#,
    )
    .expect("write synthetic worker");
    std::fs::write(
        deck.workdir().join("orchestrator.sh"),
        "#!/bin/sh\nprintf 'ON_DEMAND_ORCHESTRATOR_READY\\n'\nexec sh ./worker.sh\n",
    )
    .expect("write synthetic orchestrator");
    deck.wait_for_string("No active agents");
    deck
}

fn open_orchestration(deck: &TuiDeck) {
    deck.send_keys(b"\x0e"); // Ctrl+n: new pane.
    deck.send_keys(b" "); // Confirm current directory.
    deck.wait_for_string("No mode");
    // Issue #2895: the work dir is a git repository, so the form opens on
    // dispatcher; one Right reaches No mode, the next the orchestration.
    deck.send_keys(b"\x1b[C\x1b[C"); // Select the orchestration.
    deck.send_keys(b"\r"); // Name field.
    deck.send_keys(b"\r"); // Open the orchestration.
    deck.wait_for_string("ON_DEMAND_ORCHESTRATOR_READY");
}

// This synthetic shell reports the same lifecycle hooks as an interactive
// agent. No real agent or credential is used. Without these hooks a shell
// correctly displays No agent, so it cannot test the Idle status word.
fn enable_worker_status_hooks(deck: &TuiDeck) {
    let path = deck.workdir().join("worker.sh");
    let original = std::fs::read_to_string(&path).expect("read synthetic worker");
    let binary = common::contained_deck_binary()
        .to_string_lossy()
        .replace('\'', "'\\''");
    let preamble = format!(
        "#!/bin/sh\nstatus_hook() {{\n    printf '{{\"hook_event_name\":\"%s\",\"session_id\":\"on-demand-status-%s\"}}' \"$1\" \"$DOT_AGENT_DECK_AGENT_ID\" | '{binary}' hook --agent claude-code >/dev/null 2>&1 || exit 97\n}}\nstatus_hook SessionStart\n"
    );
    std::fs::write(
        path,
        original
            .replacen("#!/bin/sh\n", &preamble, 1)
            .replace("result=$?\n", "result=$?\n    status_hook Stop\n"),
    )
    .expect("install synthetic status hooks");
}

fn open_prepared_orchestration(deck: &TuiDeck) {
    open_prepared_orchestration_named(deck, "prepared-on-demand");
}

fn open_prepared_orchestration_named(deck: &TuiDeck, identity: &str) -> AgentRecord {
    use dot_agent_deck::daemon_protocol::AttachRequest;
    let cwd = std::fs::canonicalize(deck.workdir())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let prepared = common::attach_request_on(
        deck.attach_socket_path(),
        &AttachRequest::PrepareWorkflow {
            path: cwd.clone(),
            orchestration: "on-demand".into(),
            task: String::new(),
            config_revision: None,
        },
    )
    .expect("prepare the orchestration through the daemon");
    assert!(
        prepared.ok,
        "daemon preparation failed: {:?}",
        prepared.error
    );
    let prepared = prepared.workflow_prepared.expect("prepared orchestration");
    for (role_index, role) in prepared.roles.iter().enumerate() {
        if prepared.on_demand && !role.start {
            continue;
        }
        let started = common::attach_request_on(
            deck.attach_socket_path(),
            &AttachRequest::StartPreparedAgent {
                prep_token: prepared.token.clone(),
                command: None,
                cwd: Some(cwd.clone()),
                rows: 45,
                cols: 160,
                env: vec![(
                    "DOT_AGENT_DECK_PANE_ID".into(),
                    format!("{identity}-{role_index}"),
                )],
                display_name: Some(role.name.clone()),
                tab_membership: Some(TabMembership::Orchestration {
                    name: "on-demand".into(),
                    role_index,
                    role_name: role.name.clone(),
                    is_start_role: role.start,
                    orchestration_cwd: Some(cwd.clone()),
                    display_title: Some(identity.into()),
                    orchestration_id: Some(identity.into()),
                }),
                agent_type: None,
                seed: None,
                use_configured_command: true,
            },
        )
        .expect("start the prepared role through the daemon");
        assert!(started.ok, "prepared start failed: {:?}", started.error);
    }
    let find_actor = || {
        roles(deck).into_iter().find_map(|(name, record)| {
            (name == "orchestrator"
                && matches!(&record.tab_membership,
                    Some(TabMembership::Orchestration { orchestration_id: Some(id), .. })
                        if id == identity))
            .then_some(record)
        })
    };
    assert!(
        common::wait_until(TIMEOUT, || find_actor().is_some()),
        "the prepared orchestrator must start"
    );
    let actor = find_actor().expect("the prepared orchestrator");
    common::post_message_on(
        deck.attach_socket_path(),
        actor.pane_id_env.as_deref().unwrap(),
        &actor.id,
        &prepared.prompt,
    )
    .expect("the preparing client delivers the initial instructions");
    actor
}

fn roles(deck: &TuiDeck) -> Vec<(String, AgentRecord)> {
    common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .filter_map(|record| match &record.tab_membership {
            Some(TabMembership::Orchestration {
                name, role_name, ..
            }) if name == "on-demand" => Some((role_name.clone(), record)),
            _ => None,
        })
        .collect()
}

fn delegate(deck: &TuiDeck, number: usize) {
    let task = format!("ON_DEMAND_TASK_{number}");
    let result = cli(
        deck,
        &orchestrator(deck),
        &["delegate", "--to", "reviewer", "--task", &task],
    );
    result.succeeds("delegate to an on-demand role must start an instance");
}

fn orchestrator(deck: &TuiDeck) -> AgentRecord {
    roles(deck)
        .into_iter()
        .find_map(|(role, record)| (role == "orchestrator").then_some(record))
        .expect("orchestrator is live")
}

struct CliResult {
    code: i32,
    output: String,
}

impl CliResult {
    fn succeeds(&self, context: &str) {
        assert_eq!(self.code, 0, "{context}; output:\n{}", self.output);
    }

    fn refuses(&self, context: &str) {
        assert_ne!(self.code, 0, "{context}; output:\n{}", self.output);
        assert!(
            !self.output.trim().is_empty(),
            "{context}: explain the refusal"
        );
    }
}

fn cli(deck: &TuiDeck, actor: &AgentRecord, args: &[&str]) -> CliResult {
    // An agent of a cluster deck is in its clone, not in a folder of the deck's.
    let folder = actor.cwd.as_deref().filter(|_| actor.placement.is_none());
    let workdir = folder.map_or_else(|| deck.workdir().to_path_buf(), Into::into);
    let mut number = 1;
    let mut base = format!("actor-{}-{number}", actor.id);
    while workdir.join(format!("{base}.sh")).exists() {
        number += 1;
        base = format!("actor-{}-{number}", actor.id);
    }
    let quote = |word: &str| format!("'{}'", word.replace('\'', "'\\''"));
    let mut command = quote(&common::contained_deck_binary().to_string_lossy());
    for arg in args {
        command.push(' ');
        command.push_str(&quote(arg));
    }
    let script = workdir.join(format!("{base}.sh"));
    let temporary = script.with_extension("tmp");
    std::fs::write(&temporary, format!("#!/bin/sh\n{command}\n")).expect("write pane command");
    std::fs::rename(temporary, script).expect("publish pane command atomically");
    let result_file = workdir.join(format!("{base}.rc"));
    assert!(
        common::wait_until(TIMEOUT, || result_file.exists()),
        "pane {} CLI {args:?} did not finish; grid:\n{}",
        actor.id,
        deck.snapshot_grid()
    );
    CliResult {
        code: std::fs::read_to_string(result_file)
            .expect("read pane CLI exit status")
            .trim()
            .parse()
            .expect("numeric exit status"),
        output: std::fs::read_to_string(workdir.join(format!("{base}.out")))
            .expect("read pane CLI output"),
    }
}

fn wait_for_instance(deck: &TuiDeck, name: &str, task: &str) -> AgentRecord {
    let found = RefCell::new(None);
    assert!(
        common::wait_until(TIMEOUT, || {
            *found.borrow_mut() = roles(deck)
                .into_iter()
                .find_map(|(role, record)| (role == name).then_some(record));
            found.borrow().is_some()
        }),
        "delegate must start a new `{name}` instance; live roles: {:?}\ngrid:\n{}",
        roles(deck),
        deck.snapshot_grid()
    );
    let record = found.into_inner().expect("the named instance exists");
    let pane = record
        .pane_id_env
        .as_deref()
        .expect("instance has a pane id");
    assert!(
        view::wait_for(deck.attach_socket_path(), pane, task, TIMEOUT),
        "the task must reach {name}'s inbox: {}",
        view::text(deck.attach_socket_path(), pane)
    );
    assert!(
        view::messages(deck.attach_socket_path(), pane)
            .iter()
            .any(|message| {
                message.bind_agent.as_deref() == Some(record.id.as_str())
                    && message
                        .text
                        .as_deref()
                        .is_some_and(|body| body.contains(task))
            }),
        "the task must be bound to the newly started {name} agent"
    );
    record
}

/// Scenario: Open an on_demand orchestration through the TUI's new-pane form. Its orchestrator becomes visible, and neither the tab nor the daemon's live pane list contains the declared-but-unstarted reviewer or coder workers, and the tab's title counts one agent.
#[test]
#[spec("orchestration/on-demand/003")]
fn on_demand_003_open_starts_only_the_orchestrator() {
    let deck = launch();
    open_orchestration(&deck);
    let names: Vec<_> = roles(&deck).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        ["orchestrator"],
        "on_demand opening must not spawn declared worker panes; grid:\n{}",
        deck.snapshot_grid()
    );
    let grid = deck.snapshot_grid();
    assert!(
        !has_role_card(&grid, "reviewer") && !has_role_card(&grid, "coder"),
        "on-demand tab must not show declared-but-unstarted role slots:\n{grid}"
    );
    assert!(
        grid.contains("\u{2014} 1 agent(s)"),
        "the title must count the one agent, not the roles nothing started:\n{grid}"
    );
}

/// Scenario: Open an on_demand orchestration and have its synthetic orchestrator delegate twice to reviewer through the real CLI. Each task reaches a distinct reviewer-1 or reviewer-2 pane, both instance cards are visible in the tab, and the first agent remains open with its original task despite clear = true.
#[test]
#[spec("orchestration/on-demand/004")]
fn on_demand_004_each_delegate_starts_a_new_instance_and_preserves_its_predecessor() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    assert_ne!(first.id, second.id, "each delegate starts a new agent");
    assert_ne!(
        first.pane_id_env, second.pane_id_env,
        "each instance has its own pane"
    );
    let live = roles(&deck);
    assert!(
        live.iter()
            .any(|(name, record)| name == "reviewer-1" && record.id == first.id),
        "the first reviewer must stay open despite clear = true; live roles: {live:?}"
    );
    let mut names: Vec<_> = live.into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["orchestrator", "reviewer-1", "reviewer-2"]);
    let first_pane = first.pane_id_env.as_deref().expect("first instance pane");
    assert_eq!(
        view::count_containing(deck.attach_socket_path(), first_pane, "ON_DEMAND_TASK_1"),
        1
    );
    assert_eq!(
        view::count_containing(deck.attach_socket_path(), first_pane, "ON_DEMAND_TASK_2"),
        0
    );
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| {
            has_role_card(grid, "reviewer-1") && has_role_card(grid, "reviewer-2")
        }),
        "both reviewer instances must be visible together in the orchestration tab:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Delegate twice to synthetic workers emitting normal lifecycle hooks and let reviewer-1 report so its card becomes Idle, then focus its card and press Ctrl+W and confirm Close. Only reviewer-1 disappears from the tab and instance list; the orchestrator and reviewer-2 remain open.
#[test]
#[spec("orchestration/on-demand/010")]
fn on_demand_010_user_closes_an_idle_instance_from_its_tab() {
    let deck = launch();
    enable_worker_status_hooks(&deck);
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    report(
        &deck,
        &first,
        "ON_DEMAND_TASK_1",
        "ON_DEMAND_IDLE_FOR_USER_CLOSE",
    );
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| {
            grid.lines()
                .any(|line| line.contains("· reviewer-1") && line.contains("Idle"))
        }),
        "a forgotten reviewer-1 must be visibly Idle in its own card:\n{}",
        deck.snapshot_grid()
    );
    let (col, row) = deck.wait_for_in_grid("reviewer-1");
    deck.click(col, row);
    if !deck.snapshot_grid().contains("COMMAND") {
        deck.send_keys(b"\x04"); // Ctrl+D: leave typing before closing.
        deck.wait_for_string("COMMAND");
    }
    deck.send_keys(b"\x17"); // Ctrl+W: close the focused instance.
    deck.wait_for_string("Cancel");
    deck.send_keys(b"\x1b[B\r"); // Move from Cancel to Close and confirm.
    assert!(
        common::wait_until(TIMEOUT, || {
            !roles(&deck).iter().any(|(name, _)| name == "reviewer-1")
                && !has_role_card(&deck.snapshot_grid(), "reviewer-1")
        }),
        "user close must remove the instance card and agent:\n{}",
        deck.snapshot_grid()
    );
    assert_live(&deck, "reviewer-2", &second);
    let actor = orchestrator(&deck);
    let listed = cli(&deck, &actor, &["instance", "list", "--json"]);
    listed.succeeds("the orchestrator remains available after closing one instance");
    let entries: serde_json::Value = serde_json::from_str(&listed.output).expect("JSON list");
    assert_eq!(
        entries.as_array().unwrap().len(),
        1,
        "only the second instance remains: {}",
        listed.output
    );
    assert_eq!(entries[0]["name"], "reviewer-2");
}

/// Scenario: Delegate two instances, finish reviewer-1's task and close its pane with the ordinary user close CLI. The instance leaves both instance list and the visible tab while reviewer-2 and the orchestrator stay open.
#[test]
#[spec("orchestration/on-demand/010")]
fn on_demand_010_user_close_cli_removes_only_the_selected_instance() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    report(
        &deck,
        &first,
        "ON_DEMAND_TASK_1",
        "ON_DEMAND_USER_CLOSE_CLI",
    );
    let result = deck.run_deck_cli(
        deck.workdir(),
        &[
            "close",
            "--pane",
            first.pane_id_env.as_deref().unwrap(),
            "--json",
        ],
    );
    assert!(
        result.status.success(),
        "user close --pane must close one instance: {}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        common::wait_until(TIMEOUT, || !roles(&deck)
            .iter()
            .any(|(name, _)| name == "reviewer-1")),
        "closed instance agent remains"
    );
    assert_live(&deck, "reviewer-2", &second);
    let listed = cli(&deck, &orchestrator(&deck), &["instance", "list", "--json"]);
    listed.succeeds("list after a user close");
    assert!(
        !listed.output.contains("reviewer-1") && listed.output.contains("reviewer-2"),
        "user close must update the instance list: {}",
        listed.output
    );
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| !has_role_card(grid, "reviewer-1")
            && has_role_card(grid, "reviewer-2")),
        "user close must leave only the open instance visible:\n{}",
        deck.snapshot_grid()
    );
}

fn report(deck: &TuiDeck, worker: &AgentRecord, task: &str, body: &str) {
    let pane = worker.pane_id_env.as_deref().expect("worker pane");
    let task_id = view::messages(deck.attach_socket_path(), pane)
        .into_iter()
        .find(|message| {
            message
                .text
                .as_deref()
                .is_some_and(|text| text.contains(task))
        })
        .expect("worker received its commissioned task")
        .id
        .to_string();
    cli(deck, worker, &["inbox", "fetch"]).succeeds("worker fetches its task");
    cli(
        deck,
        worker,
        &["work-done", "--task-id", &task_id, "--task", body],
    )
    .succeeds("instance reports its commissioned task");
    let orchestrator = orchestrator(deck);
    let orchestrator_pane = orchestrator
        .pane_id_env
        .as_deref()
        .expect("orchestrator pane");
    assert!(
        view::wait_for(deck.attach_socket_path(), orchestrator_pane, body, TIMEOUT),
        "instance report must reach its orchestrator: {}",
        view::text(deck.attach_socket_path(), orchestrator_pane)
    );
}

fn assert_live(deck: &TuiDeck, name: &str, expected: &AgentRecord) {
    let live = roles(deck);
    assert!(
        live.iter().any(|(role, record)| role == name
            && record.id == expected.id
            && record.pane_id_env == expected.pane_id_env),
        "{name} must remain in the same live agent and pane; roles: {live:?}\ngrid:\n{}",
        deck.snapshot_grid()
    );
}

/// Scenario: Delegate two concurrent tasks to reviewer, then let each synthetic instance report through its own real work-done CLI. Each report reaching the orchestrator names its instance and says it stays open until closed, and both agents remain live afterwards.
#[test]
#[spec("orchestration/on-demand/005")]
fn on_demand_005_concurrent_reports_name_instances_and_leave_them_open() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    assert_ne!(first.id, second.id);
    assert_live(&deck, "reviewer-1", &first);
    assert_live(&deck, "reviewer-2", &second);
    report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_REPORT_FIRST");
    report(
        &deck,
        &second,
        "ON_DEMAND_TASK_2",
        "ON_DEMAND_REPORT_SECOND",
    );
    let orchestrator = orchestrator(&deck);
    let pane = orchestrator
        .pane_id_env
        .as_deref()
        .expect("orchestrator pane");
    let messages = view::messages(deck.attach_socket_path(), pane);
    for (name, marker) in [
        ("reviewer-1", "ON_DEMAND_REPORT_FIRST"),
        ("reviewer-2", "ON_DEMAND_REPORT_SECOND"),
    ] {
        let body = messages
            .iter()
            .filter_map(|message| message.text.as_deref())
            .find(|body| body.contains(marker))
            .expect("commissioned report is in the orchestrator inbox");
        assert!(
            body.contains(name),
            "report must name its instance {name}:\n{body}"
        );
        assert!(
            body.contains("stays open until closed"),
            "instance report must say `stays open until closed`:\n{body}"
        );
    }
    assert_live(&deck, "reviewer-1", &first);
    assert_live(&deck, "reviewer-2", &second);
}

/// Scenario: Delegate to reviewer and let reviewer-1 report, then send a follow-up addressed to reviewer-1. The follow-up reaches the same agent's inbox in the same pane without creating reviewer-2, despite clear = true.
#[test]
#[spec("orchestration/on-demand/006")]
fn on_demand_006_named_follow_up_reaches_the_same_agent() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    report(
        &deck,
        &first,
        "ON_DEMAND_TASK_1",
        "ON_DEMAND_INITIAL_REVIEW",
    );
    cli(
        &deck,
        &orchestrator(&deck),
        &[
            "delegate",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_FOLLOW_UP",
        ],
    )
    .succeeds("delegate to the instance name must post a follow-up");
    let followed = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_FOLLOW_UP");
    assert_eq!(
        followed.id, first.id,
        "follow-up must not respawn the agent"
    );
    assert_eq!(followed.pane_id_env, first.pane_id_env);
    let mut names: Vec<_> = roles(&deck).into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(
        names,
        ["orchestrator", "reviewer-1"],
        "a named follow-up must not create another instance"
    );
    let pane = first.pane_id_env.as_deref().expect("first instance pane");
    assert_eq!(
        view::count_containing(deck.attach_socket_path(), pane, "ON_DEMAND_FOLLOW_UP"),
        1
    );
}

/// Scenario: Complete reviewer-1's task, refuse closes addressed to an unknown instance or the declared reviewer role, and explicitly close reviewer-1. Its agent and pane disappear from the TUI and CLI lists, and the next delegate creates reviewer-2 without reusing the number. Repeating the reviewer-1 close is refused without disturbing reviewer-2, which can also be closed while its task is outstanding.
#[test]
#[spec("orchestration/on-demand/007")]
fn on_demand_007_close_removes_the_instance_and_does_not_reuse_its_number() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_BEFORE_CLOSE");
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| has_role_card(grid, "reviewer-1")),
        "the instance must have a visible card before the orchestrator closes it:\n{}",
        deck.snapshot_grid()
    );
    let orchestrator = orchestrator(&deck);
    for name in ["reviewer-99", "reviewer"] {
        cli(&deck, &orchestrator, &["instance", "close", name])
            .refuses("instance close must refuse unknown or declared role names");
        assert_live(&deck, "reviewer-1", &first);
    }
    cli(&deck, &orchestrator, &["instance", "close", "reviewer-1"])
        .succeeds("instance close reviewer-1 must close the instance");
    assert!(
        common::wait_until(TIMEOUT, || {
            !common::agent_records_on(deck.attach_socket_path())
                .iter()
                .any(|record| record.id == first.id || record.pane_id_env == first.pane_id_env)
                && !has_role_card(&deck.snapshot_grid(), "reviewer-1")
        }),
        "closed instance agent and pane must disappear; roles: {:?}\ngrid:\n{}",
        roles(&deck),
        deck.snapshot_grid()
    );
    for args in [vec!["roles"], vec!["instance", "list"]] {
        let listed = cli(&deck, &orchestrator, &args);
        listed.succeeds("listing after closing an instance");
        assert!(
            !listed.output.contains("reviewer-1"),
            "closed instance must leave {args:?}: {}",
            listed.output
        );
    }
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    assert_ne!(first.id, second.id);
    assert!(!roles(&deck).iter().any(|(name, _)| name == "reviewer-1"));
    cli(&deck, &orchestrator, &["instance", "close", "reviewer-1"])
        .refuses("closing an instance twice must refuse the stale name");
    assert_live(&deck, "reviewer-2", &second);
    let listed = cli(&deck, &orchestrator, &["instance", "list", "--json"]);
    listed.succeeds("list the busy second instance before closing it");
    let entries: serde_json::Value =
        serde_json::from_str(&listed.output).expect("valid JSON instance list");
    assert_eq!(entries.as_array().expect("instance array").len(), 1);
    assert_eq!(entries[0]["name"], "reviewer-2");
    assert_eq!(entries[0]["state"], "busy");
    cli(&deck, &orchestrator, &["instance", "close", "reviewer-2"])
        .succeeds("an instance with an outstanding task can be explicitly closed");
    assert!(
        common::wait_until(TIMEOUT, || {
            !common::agent_records_on(deck.attach_socket_path())
                .iter()
                .any(|record| record.id == second.id || record.pane_id_env == second.pane_id_env)
                && !has_role_card(&deck.snapshot_grid(), "reviewer-2")
        }),
        "busy instance agent and pane must disappear; roles: {:?}\ngrid:\n{}",
        roles(&deck),
        deck.snapshot_grid()
    );
    let listed = cli(&deck, &orchestrator, &["instance", "list", "--json"]);
    listed.succeeds("list after closing the final busy instance");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&listed.output)
            .expect("valid JSON instance list"),
        serde_json::json!([]),
        "closing the final instance leaves an empty JSON array"
    );
}

fn assert_list_state(deck: &TuiDeck, actor: &AgentRecord, expected_state: &str) {
    let plain = cli(deck, actor, &["instance", "list"]);
    plain.succeeds("instance list must enumerate live instances");
    let entries: Vec<_> = plain
        .output
        .lines()
        .filter(|line| line.split_whitespace().next() == Some("reviewer-1"))
        .collect();
    assert_eq!(entries.len(), 1, "one line per instance: {}", plain.output);
    let fields: Vec<_> = entries[0].split_whitespace().collect();
    assert!(
        fields.contains(&"reviewer") && fields.contains(&expected_state),
        "instance list must show declared role reviewer and state {expected_state}: {}",
        plain.output
    );
    let json = cli(deck, actor, &["instance", "list", "--json"]);
    json.succeeds("instance list --json must succeed");
    let entries: serde_json::Value = serde_json::from_str(&json.output).unwrap_or_else(|error| {
        panic!(
            "instance list --json must be JSON: {error}: {}",
            json.output
        )
    });
    let entries = entries
        .as_array()
        .expect("instance list --json is an array");
    assert_eq!(
        entries.len(),
        1,
        "list contains instances, without declared roles or the orchestrator: {entries:?}"
    );
    assert_eq!(entries[0]["name"], "reviewer-1");
    assert_eq!(entries[0]["role"], "reviewer");
    assert_eq!(entries[0]["state"], expected_state);
}

/// Scenario: List an orchestration with no workers and receive an empty JSON array, then delegate a task and list reviewer-1 as busy in text and JSON. Listing from the worker is refused with an orchestrator-only explanation. After work-done the instance remains open and both listings say idle; a follow-up makes that same instance busy again.
#[test]
#[spec("orchestration/on-demand/008")]
fn on_demand_008_list_tracks_busy_and_idle_in_text_and_json() {
    let deck = launch();
    open_orchestration(&deck);
    let orchestrator = orchestrator(&deck);
    let empty = cli(&deck, &orchestrator, &["instance", "list", "--json"]);
    empty.succeeds("list before any instance has started");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&empty.output).expect("valid JSON instance list"),
        serde_json::json!([]),
        "an orchestration without instances lists an empty JSON array"
    );
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    for args in [vec!["instance", "list"], vec!["instance", "list", "--json"]] {
        let refused = cli(&deck, &first, &args);
        refused.refuses("only the orchestrator can list its instances");
        assert!(
            refused.output.to_lowercase().contains("orchestrator"),
            "worker refusal must explain the orchestrator-only restriction: {}",
            refused.output
        );
    }
    assert_live(&deck, "reviewer-1", &first);
    assert_list_state(&deck, &orchestrator, "busy");
    report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_LIST_REPORT");
    assert_live(&deck, "reviewer-1", &first);
    assert_list_state(&deck, &orchestrator, "idle");
    cli(
        &deck,
        &orchestrator,
        &[
            "delegate",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_LIST_FOLLOW_UP",
        ],
    )
    .succeeds("follow-up to an idle instance");
    let followed = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_LIST_FOLLOW_UP");
    assert_eq!(first.id, followed.id);
    assert_list_state(&deck, &orchestrator, "busy");
}

/// Scenario: Set on_demand = false in the same fixture, open it from the TUI, and see every declared role start and appear in the tab. Delegating to reviewer reaches its existing role pane without creating reviewer-1, and instance list refuses with an explanation.
#[test]
#[spec("orchestration/on-demand/013")]
fn on_demand_013_flag_off_keeps_eager_roles_and_ordinary_delegation() {
    let deck = launch();
    let config = deck.workdir().join(".dot-agent-deck.toml");
    let text = std::fs::read_to_string(&config).expect("read fixture config");
    std::fs::write(
        config,
        text.replace("on_demand = true", "on_demand = false"),
    )
    .expect("disable on-demand workers in the fixture");
    deck.approve_project_trust(deck.workdir());
    open_orchestration(&deck);
    assert!(
        common::wait_until(TIMEOUT, || roles(&deck).len() == 3),
        "flag-off orchestration must eagerly start every role: {:?}",
        roles(&deck)
    );
    let mut names: Vec<_> = roles(&deck).into_iter().map(|(name, _)| name).collect();
    names.sort();
    assert_eq!(names, ["coder", "orchestrator", "reviewer"]);
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| ["coder", "orchestrator", "reviewer"]
            .iter()
            .all(|role| has_role_card(grid, role))),
        "flag-off tab still shows every declared role:\n{}",
        deck.snapshot_grid()
    );
    let original = roles(&deck)
        .into_iter()
        .find(|(name, _)| name == "reviewer")
        .expect("eager reviewer")
        .1;
    delegate(&deck, 1);
    let worker = wait_for_instance(&deck, "reviewer", "ON_DEMAND_TASK_1");
    assert_eq!(
        worker.pane_id_env, original.pane_id_env,
        "ordinary clear=true delegation uses the existing role pane"
    );
    assert_eq!(roles(&deck).len(), 3);
    assert!(!roles(&deck).iter().any(|(name, _)| name == "reviewer-1"));
    cli(&deck, &orchestrator(&deck), &["instance", "list"])
        .refuses("instance list must refuse a non-on-demand orchestration");
}

fn context_deliveries(deck: &TuiDeck) -> Vec<(String, String)> {
    let actor = orchestrator(deck);
    view::messages(
        deck.attach_socket_path(),
        actor.pane_id_env.as_deref().expect("orchestrator pane"),
    )
    .into_iter()
    .filter_map(|message| {
        let body = message.text?;
        let start = body.find("orchestrator-context-")?;
        let tail = &body[start..];
        let end = tail.find(".md")? + 3;
        let file = deck.workdir().join(".dot-agent-deck").join(&tail[..end]);
        let context = std::fs::read_to_string(file).ok()?;
        assert_eq!(
            message.bind_agent.as_deref(),
            Some(actor.id.as_str()),
            "the instructions must be delivered to the live orchestrator"
        );
        Some((message.id.to_string(), format!("{body}\n{context}")))
    })
    .collect()
}

fn rearm_context(deck: &TuiDeck, clear: bool) -> String {
    rearm_context_with_pruned_file(deck, clear, false)
}

fn rearm_context_with_pruned_file(deck: &TuiDeck, clear: bool, prune: bool) -> String {
    use dot_agent_deck::event::{AgentEvent, AgentType, EventType};
    assert!(
        common::wait_until(TIMEOUT, || !context_deliveries(deck).is_empty()),
        "initial orchestrator instructions must arrive before a re-arm"
    );
    let before: Vec<_> = context_deliveries(deck)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    if prune {
        // Retention can remove an old context file. The daemon then leaves
        // republishing to the attached TUI, exercising its real trust gate.
        for entry in std::fs::read_dir(deck.workdir().join(".dot-agent-deck")).unwrap() {
            let path = entry.unwrap().path();
            if path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("orchestrator-context-")
                && path.extension().is_some_and(|ext| ext == "md")
            {
                std::fs::remove_file(path).expect("prune the old context file");
            }
        }
    }
    let actor = orchestrator(deck);
    let event = AgentEvent {
        session_id: format!("on-demand-rearm-{}-{clear}", actor.id),
        agent_type: if clear {
            AgentType::ClaudeCode
        } else {
            AgentType::Codex
        },
        event_type: if clear {
            EventType::SessionStart
        } else {
            EventType::Compacting
        },
        tool_name: None,
        tool_detail: None,
        cwd: None,
        timestamp: chrono::Utc::now(),
        user_prompt: None,
        metadata: if clear {
            [(
                dot_agent_deck::event::CLEAR_SESSION_START_METADATA_KEY.to_string(),
                dot_agent_deck::event::CLEAR_SESSION_START_METADATA_VALUE.to_string(),
            )]
            .into()
        } else {
            Default::default()
        },
        pane_id: actor.pane_id_env.clone(),
        agent_id: Some(actor.id),
        agent_version: None,
        schema_version: None,
        live_target: None,
        background: None,
        background_revision: None,
    };
    common::write_hook_line(
        deck.hook_socket_path(),
        &serde_json::to_string(&event).unwrap(),
    )
    .expect("inject the synthetic compaction or clear hook");
    let received = RefCell::new(None);
    assert!(
        common::wait_until(TIMEOUT, || {
            *received.borrow_mut() = context_deliveries(deck)
                .into_iter()
                .find_map(|(id, context)| (!before.contains(&id)).then_some(context));
            received.borrow().is_some()
        }),
        "the daemon must deliver instructions after compaction/clear; grid:\n{}",
        deck.snapshot_grid()
    );
    received
        .into_inner()
        .expect("re-armed instructions received")
}

/// Scenario: Open an on-demand orchestration through the TUI and through daemon preparation, compact before delegating, then create idle reviewer-1 and busy reviewer-2 and clear the conversation. Both re-arm paths say when no instances are open and list each open instance's name, role and state after clear.
#[test]
#[spec("orchestration/on-demand/009")]
fn on_demand_009_rearm_lists_current_instances_including_idle_ones() {
    let mut missing = Vec::new();
    let mut evidence = String::new();
    for prepared in [false, true] {
        let deck = launch_with(TuiDeck::builder().impersonating_pane_signals());
        if prepared {
            open_prepared_orchestration(&deck);
        } else {
            open_orchestration(&deck);
        }
        let empty = rearm_context(&deck, false);
        delegate(&deck, 1);
        let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
        report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_REARM_IDLE");
        delegate(&deck, 2);
        wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
        let populated = rearm_context(&deck, true);
        let no_instances = empty.to_lowercase().lines().any(|line| {
            line.contains("instance")
                && (line.contains("none")
                    || line.contains("no open")
                    || line.contains("no instances"))
        });
        let has_entry = |name: &str, state: &str| {
            populated.lines().any(|line| {
                let fields: Vec<_> = line
                    .split(|c: char| !c.is_alphanumeric() && c != '-')
                    .filter(|field| !field.is_empty())
                    .collect();
                fields.contains(&name) && fields.contains(&"reviewer") && fields.contains(&state)
            })
        };
        missing.extend(
            [
                ("empty list says no instances are open", no_instances),
                ("reviewer-1 reviewer idle", has_entry("reviewer-1", "idle")),
                ("reviewer-2 reviewer busy", has_entry("reviewer-2", "busy")),
            ]
            .into_iter()
            .filter_map(|(label, present)| {
                (!present).then_some(format!("prepared={prepared}: {label}"))
            }),
        );
        evidence.push_str(&format!(
            "\nprepared={prepared}; empty re-arm:\n{empty}\npopulated re-arm:\n{populated}"
        ));
    }
    assert!(
        missing.is_empty(),
        "re-armed on-demand instructions are missing {missing:?};{evidence}"
    );
}

/// Scenario: Open the same orchestration with on_demand disabled and compact its orchestrator. The re-sent context retains ordinary delegation instructions and contains no instance commands or instance list.
#[test]
#[spec("orchestration/on-demand/009")]
fn on_demand_009_flag_off_rearm_keeps_ordinary_instructions() {
    let deck = launch_with(TuiDeck::builder().impersonating_pane_signals());
    let path = deck.workdir().join(".dot-agent-deck.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        path,
        config.replace("on_demand = true", "on_demand = false"),
    )
    .unwrap();
    deck.approve_project_trust(deck.workdir());
    open_prepared_orchestration(&deck);
    let context = rearm_context(&deck, false);
    assert!(
        context.contains("delegate --to <role-name>"),
        "ordinary delegation guidance survives re-arm:\n{context}"
    );
    for absent in ["<role>-N", "instance list", "instance close", "reviewer-1"] {
        assert!(
            !context.contains(absent),
            "flag-off re-arm must not add {absent:?}:\n{context}"
        );
    }
}

/// A deck whose on-demand roles are synthetic stand-ins for an agent the deck cannot resume, which the
/// automatic restore brings back after a daemon restart, with what
/// [`restart`] needs to start it again.
struct RestartableDeck {
    deck: TuiDeck,
    _saved: tempfile::TempDir,
    session: std::path::PathBuf,
    path: String,
    shell: std::path::PathBuf,
}

/// Launch [`RestartableDeck`]; `edit` changes the fixture's config text
/// before its trust is approved.
fn launch_restartable(edit: impl FnOnce(String) -> String) -> RestartableDeck {
    let saved = common::race_safe_tempdir();
    let session = saved.path().join("session.toml");
    use std::os::unix::fs::PermissionsExt;
    let bin = saved.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, script) in [
        (
            "pi",
            "#!/bin/sh\nexec sh \"./${ON_DEMAND_STAND_IN_ROLE}.sh\"\n",
        ),
        // Preserve the fixture PATH when the daemon probes its login shell;
        // the program it finds must always be our stand-in, never a host CLI.
        (
            "test-shell",
            "#!/bin/sh\nif [ \"$1\" = '-ilc' ]; then shift; exec /bin/sh -c \"$1\"; fi\nexec /bin/sh \"$@\"\n",
        ),
    ] {
        let file = bin.join(name);
        std::fs::write(&file, script).unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let path = format!("{}:{}", bin.display(), common::path_with_binary_dir());
    let shell = bin.join("test-shell");
    let deck = launch_with(
        TuiDeck::builder()
            .with_env("DOT_AGENT_DECK_SESSION", session.to_string_lossy())
            .with_env("PATH", &path)
            .with_env(
                dot_agent_deck::agent_registry::without_resume_for_test::ENV,
                "pi",
            )
            .with_env("SHELL", shell.to_string_lossy()),
    );
    // Bare synthetic Pi commands exercise the supported fresh-start path
    // for non-resumable agents. Ordinary `sh` agents deliberately do not
    // auto-restore; no genuine Pi binary or credential is used here.
    let config_path = deck.workdir().join(".dot-agent-deck.toml");
    let mut config = std::fs::read_to_string(&config_path).unwrap();
    for role in ["orchestrator", "worker"] {
        config = config.replace(
            &format!("command = \"sh ./{role}.sh\""),
            &format!("command = \"ON_DEMAND_STAND_IN_ROLE={role} exec pi\"\nagent = \"pi\""),
        );
    }
    std::fs::write(config_path, edit(config)).unwrap();
    deck.approve_project_trust(deck.workdir());
    RestartableDeck {
        deck,
        _saved: saved,
        session,
        path,
        shell,
    }
}

/// Detach `run`'s TUI, stop its private daemon, and start a new TUI and
/// daemon on the same state, which restores the saved orchestration.
fn restart(run: &mut RestartableDeck) -> TuiDeck {
    restart_with(run, &[])
}

/// [`restart`], with `env` added to the new TUI's and daemon's environment.
fn restart_with(run: &mut RestartableDeck, env: &[(&str, &str)]) -> TuiDeck {
    let deck = &mut run.deck;
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04");
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert_eq!(
        deck.wait_for_exit_within(TIMEOUT),
        Some(true),
        "detach must save the orchestration"
    );
    assert!(
        run.session.exists(),
        "clean detach must leave a saved session"
    );
    assert!(
        matches!(
            common::stop_fixture_daemon(deck.workdir(), deck.attach_socket_path()),
            common::FixtureDaemonStop::Stopped { .. }
        ),
        "stop the identified private daemon cleanly"
    );
    // The stand-in's command loop starts at 1 in the replacement process;
    // remove only the completed synthetic commands so they cannot replay.
    for entry in std::fs::read_dir(deck.workdir()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().starts_with("actor-") {
            std::fs::remove_file(entry.path()).unwrap();
        }
    }
    let mut builder = TuiDeck::builder();
    for (key, value) in env {
        builder = builder.with_env(*key, *value);
    }
    builder
        .with_pty_size(160, 45)
        .with_env(
            dot_agent_deck::agent_registry::without_resume_for_test::ENV,
            "pi",
        )
        .with_env("DOT_AGENT_DECK_SESSION", run.session.to_string_lossy())
        .with_env(
            "DOT_AGENT_DECK_STATE_DIR",
            deck.workdir().join("state").to_string_lossy(),
        )
        .with_env("HOME", deck.home_dir().to_string_lossy())
        .with_env("PATH", &run.path)
        .with_env("SHELL", run.shell.to_string_lossy())
        .with_env("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0")
        .trusting_project(deck.workdir())
        .launch_with_fixture("minimal")
}

/// Wait until `restored` has brought back its orchestrator and `instance`.
fn wait_for_restored(restored: &TuiDeck, instance: &str) {
    assert!(
        common::wait_until(TIMEOUT, || roles(restored)
            .iter()
            .any(|(name, _)| name == "orchestrator")),
        "the ordinary start role must restore before checking instances; live roles: {:?}\ngrid:\n{}",
        roles(restored),
        restored.snapshot_grid()
    );
    assert!(
        common::wait_until(TIMEOUT, || roles(restored)
            .iter()
            .any(|(name, _)| name == instance)),
        "restart must restore the open {instance} under its original name; live roles: {:?}\ngrid:\n{}",
        roles(restored),
        restored.snapshot_grid()
    );
    // The registry publishes an agent before restore finishes writing its
    // successor link and registering its role. Wait for the public restore
    // status, without running instance list (which would itself adopt it).
    wait_for_settled(restored);
}

/// Wait until `restored`'s automatic restore reports that it has settled.
fn wait_for_settled(restored: &TuiDeck) {
    let phase = RefCell::new(None);
    assert!(
        common::wait_until(TIMEOUT, || {
            *phase.borrow_mut() = common::attach_request_on(
                restored.attach_socket_path(),
                &dot_agent_deck::daemon_protocol::AttachRequest::ListInterruptedWork { git: false },
            )
            .ok()
            .and_then(|response| response.interrupted_work)
            .and_then(|list| list.auto_restore)
            .map(|status| status.phase);
            *phase.borrow() == Some(dot_agent_deck::interrupted_work::AutoRestorePhase::Settled)
        }),
        "automatic restore must finish registering its roles before a follow-up; phase: {phase:?}"
    );
}

/// Wait until `deck`'s daemon has written `count` idle instances for the next
/// start to leave stopped: it looks at the instances once a second.
fn wait_for_idle_on_disk(deck: &TuiDeck, count: usize) {
    let store = deck.workdir().join("state/auto-restore");
    assert!(
        common::wait_until(TIMEOUT, || std::fs::read_dir(&store)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
            .any(|run| run["idle"].as_array().map_or(0, Vec::len) == count)),
        "the daemon must record {count} idle instance(s) under {}",
        store.display()
    );
}

/// Scenario: Delegate three times, let reviewer-1 report and stay open and idle, leave reviewer-2 on its task, and close reviewer-3, then detach and restart the private daemon. The orchestrator and reviewer-2, still owing its report, come back; idle reviewer-1 does not and the restart notice says why, closed reviewer-3 and never-started roles stay absent, and the next delegate starts reviewer-4.
#[test]
#[spec("orchestration/on-demand/011")]
fn on_demand_011_restart_restores_working_instances_and_leaves_idle_ones() {
    let mut run = launch_restartable(|config| config);
    let deck = &run.deck;
    open_orchestration(deck);
    delegate(deck, 1);
    let first = wait_for_instance(deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(deck, 2);
    wait_for_instance(deck, "reviewer-2", "ON_DEMAND_TASK_2");
    delegate(deck, 3);
    wait_for_instance(deck, "reviewer-3", "ON_DEMAND_TASK_3");
    // As in 014: closing the focused instance leaves typing, so let it land
    // before `restart` presses Ctrl+D.
    deck.wait_for_string("reviewer-3");
    cli(
        deck,
        &orchestrator(deck),
        &["instance", "close", "reviewer-3"],
    )
    .succeeds("explicitly close reviewer-3 before restarting");
    deck.wait_for_absence("[Command Mode Ctrl+D]");
    report(
        deck,
        &first,
        "ON_DEMAND_TASK_1",
        "ON_DEMAND_IDLE_BEFORE_RESTART",
    );
    wait_for_idle_on_disk(deck, 1);

    let restored = restart(&mut run);
    wait_for_restored(&restored, "reviewer-2");
    assert!(
        restored.wait_for_grid_predicate_within(TIMEOUT, |grid| {
            grid.contains("The deck restarted.") && !grid.contains("Bringing agents back")
        }),
        "wait for the visible restart result; grid:\n{}",
        restored.snapshot_grid()
    );
    let names: Vec<_> = roles(&restored).into_iter().map(|(name, _)| name).collect();
    assert!(
        !names
            .iter()
            .any(|name| ["reviewer-1", "reviewer-3", "reviewer", "coder"].contains(&name.as_str())),
        "idle reviewer-1, closed reviewer-3 and never-started roles must not return: {names:?}"
    );
    assert!(
        !has_role_card(&restored.snapshot_grid(), "reviewer-1"),
        "idle reviewer-1 must have no card:\n{}",
        restored.snapshot_grid()
    );
    let status = common::attach_request_on(
        restored.attach_socket_path(),
        &dot_agent_deck::daemon_protocol::AttachRequest::ListInterruptedWork { git: false },
    )
    .expect("list interrupted work")
    .interrupted_work
    .and_then(|list| list.auto_restore)
    .expect("the restart's outcomes");
    let left: Vec<_> = status
        .outcomes
        .iter()
        .filter(|outcome| {
            outcome.outcome == dot_agent_deck::interrupted_work::AutoRestoreOutcomeKind::NotRestored
        })
        .map(|outcome| (outcome.name.as_deref(), outcome.reason.as_deref()))
        .collect();
    assert_eq!(
        left,
        [(Some("reviewer-1"), Some("idle-instance"))],
        "only idle reviewer-1 is reported as not brought back"
    );

    let listed = cli(
        &restored,
        &orchestrator(&restored),
        &["instance", "list", "--json"],
    );
    listed.succeeds("instance list must work after restart");
    let entries: serde_json::Value = serde_json::from_str(&listed.output).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1, "{}", listed.output);
    assert_eq!(entries[0]["name"], "reviewer-2");
    assert_eq!(entries[0]["role"], "reviewer");
    assert_eq!(entries[0]["state"], "busy");
    delegate(&restored, 4);
    wait_for_instance(&restored, "reviewer-4", "ON_DEMAND_TASK_4");
}

/// Scenario: Delegate twice, then close reviewer-2, the highest-numbered instance, and leave reviewer-1 on its task. After automatic restore reports that it has settled, and before anything lists instances, a follow-up that supersedes reviewer-1's task reaches it wrapped in the reviewer role's prompt template, reviewer-1's report tells the orchestrator it stays open until closed, and the next delegate starts reviewer-3 rather than a second reviewer-2.
#[test]
#[spec("orchestration/on-demand/014")]
fn on_demand_014_a_restored_instance_is_an_instance_before_anything_lists_it() {
    let mut run = launch_restartable(|config| {
        config.replacen(
            "name = \"reviewer\"\n",
            "name = \"reviewer\"\nprompt_template = \"ON_DEMAND_REVIEWER_TEMPLATE\"\n",
            1,
        )
    });
    let deck = &run.deck;
    open_orchestration(deck);
    delegate(deck, 1);
    wait_for_instance(deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(deck, 2);
    wait_for_instance(deck, "reviewer-2", "ON_DEMAND_TASK_2");
    // The tab focuses an instance as it shows it, so closing reviewer-2
    // closes the focused pane and the deck leaves typing by itself. Wait for
    // both: `restart` presses Ctrl+D when it sees the deck typing, and one
    // pressed after the deck left typing takes it back in.
    deck.wait_for_string("reviewer-2");
    cli(
        deck,
        &orchestrator(deck),
        &["instance", "close", "reviewer-2"],
    )
    .succeeds("close the highest-numbered instance before restarting");
    deck.wait_for_absence("[Command Mode Ctrl+D]");

    let restored = restart(&mut run);
    wait_for_restored(&restored, "reviewer-1");
    // Nothing lists instances before the follow-up and the report.
    cli(
        &restored,
        &orchestrator(&restored),
        &[
            "delegate",
            "--supersede",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_RESTORED_FOLLOW_UP",
        ],
    )
    .succeeds("named follow-up must reach the restored instance");
    let restored_first = wait_for_instance(&restored, "reviewer-1", "ON_DEMAND_RESTORED_FOLLOW_UP");
    let pane = restored_first
        .pane_id_env
        .as_deref()
        .expect("instance pane");
    assert!(
        view::messages(restored.attach_socket_path(), pane)
            .iter()
            .filter_map(|message| message.text.as_deref())
            .any(|body| {
                body.contains("ON_DEMAND_REVIEWER_TEMPLATE")
                    && body.contains("ON_DEMAND_RESTORED_FOLLOW_UP")
            }),
        "the follow-up must be wrapped in the reviewer role's template: {}",
        view::text(restored.attach_socket_path(), pane)
    );
    report(
        &restored,
        &restored_first,
        "ON_DEMAND_RESTORED_FOLLOW_UP",
        "ON_DEMAND_REPORT_AFTER_RESTART",
    );
    let orchestrator_pane = orchestrator(&restored)
        .pane_id_env
        .expect("orchestrator pane");
    let body = view::messages(restored.attach_socket_path(), &orchestrator_pane)
        .into_iter()
        .filter_map(|message| message.text)
        .find(|body| body.contains("ON_DEMAND_REPORT_AFTER_RESTART"))
        .expect("the report reached the orchestrator");
    assert!(
        body.contains("reviewer-1") && body.contains("stays open until closed"),
        "a restored instance's report must say it stays open:\n{body}"
    );
    delegate(&restored, 3);
    wait_for_instance(&restored, "reviewer-3", "ON_DEMAND_TASK_3");
    assert!(
        !roles(&restored)
            .iter()
            .any(|(name, _)| name == "reviewer-2"),
        "the closed reviewer-2's number must not be handed out again"
    );
}

/// Scenario: Leave reviewer-1 on its task, restart the deck, and hold the automatic restore at the moment reviewer-1's agent is back but its role is not registered yet. A follow-up to reviewer-1 sent as soon as it appears, without waiting for the restore to settle, is refused with "send it again" rather than "reached no worker"; once the restore goes on, the same follow-up reaches reviewer-1 in the reviewer role's template.
#[test]
#[spec("orchestration/on-demand/017")]
fn on_demand_017_a_follow_up_while_the_restore_registers_the_instance_is_not_lost() {
    const PAUSES: &str = "on-demand-017-pauses";
    const SEAM: &str = "auto-restore-role-registration";
    let mut run = launch_restartable(|config| {
        config.replacen(
            "name = \"reviewer\"\n",
            "name = \"reviewer\"\nprompt_template = \"ON_DEMAND_REVIEWER_TEMPLATE\"\n",
            1,
        )
    });
    let deck = &run.deck;
    open_orchestration(deck);
    delegate(deck, 1);
    wait_for_instance(deck, "reviewer-1", "ON_DEMAND_TASK_1");
    // Armed before the new daemon starts: its restore stops at reviewer-1
    // only, once the agent is published and before its role is registered.
    let pauses = deck.home_dir().join(PAUSES);
    std::fs::create_dir_all(&pauses).unwrap();
    std::fs::write(pauses.join(format!("{SEAM}.armed")), "reviewer-1").unwrap();

    let restored = restart_with(
        &mut run,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", PAUSES)],
    );
    assert!(
        common::wait_until(TIMEOUT, || pauses.join(format!("{SEAM}.reached")).exists()),
        "fixture: the restore must reach reviewer-1's registration; live roles: {:?}",
        roles(&restored)
    );
    assert!(
        common::wait_until(TIMEOUT, || {
            let names: Vec<String> = roles(&restored).into_iter().map(|(n, _)| n).collect();
            names.iter().any(|n| n == "orchestrator") && names.iter().any(|n| n == "reviewer-1")
        }),
        "fixture: the orchestrator and reviewer-1 must be back; live roles: {:?}",
        roles(&restored)
    );
    let early = cli(
        &restored,
        &orchestrator(&restored),
        &[
            "delegate",
            "--supersede",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_EARLY_FOLLOW_UP",
        ],
    );
    assert!(
        !early.output.contains("reached no worker"),
        "a follow-up to an instance the restore is bringing back must not be told it reached \
         no worker; output:\n{}",
        early.output
    );
    early.refuses("the follow-up cannot be routed while reviewer-1 is not registered");
    assert!(
        early.output.contains("still bringing back")
            && early.output.contains("reviewer-1")
            && early.output.contains("send it again"),
        "the refusal must say reviewer-1 is coming back and to send again; output:\n{}",
        early.output
    );
    assert!(
        !pauses.join(format!("{SEAM}.timed-out")).exists(),
        "fixture: the pause must still hold when the follow-up is answered"
    );

    std::fs::write(pauses.join(format!("{SEAM}.release")), b"").unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let again = cli(
            &restored,
            &orchestrator(&restored),
            &[
                "delegate",
                "--supersede",
                "--to",
                "reviewer-1",
                "--task",
                "ON_DEMAND_EARLY_FOLLOW_UP",
            ],
        );
        if again.code == 0 {
            break;
        }
        assert!(
            again.output.contains("send it again") && std::time::Instant::now() < deadline,
            "once the restore goes on, the follow-up must reach reviewer-1; output:\n{}",
            again.output
        );
    }
    let restored_first = wait_for_instance(&restored, "reviewer-1", "ON_DEMAND_EARLY_FOLLOW_UP");
    let pane = restored_first
        .pane_id_env
        .as_deref()
        .expect("instance pane");
    let bodies: Vec<String> = view::messages(restored.attach_socket_path(), pane)
        .into_iter()
        .filter_map(|message| message.text)
        .filter(|body| body.contains("ON_DEMAND_EARLY_FOLLOW_UP"))
        .collect();
    assert_eq!(
        bodies.len(),
        1,
        "the refused follow-up must not have been delivered as well: {bodies:?}"
    );
    assert!(
        bodies[0].contains("ON_DEMAND_REVIEWER_TEMPLATE"),
        "the follow-up must be wrapped in the reviewer role's template: {}",
        bodies[0]
    );
}

/// Scenario: Leave reviewer-1 on its task, restart the deck, and hold the automatic restore at reviewer-1's role registration. A delegate to both the reviewer role and reviewer-1 is refused with "send it again" and starts no new reviewer; once the restore goes on, the same delegate starts reviewer-2, the next number, and reaches both workers.
#[test]
#[spec("orchestration/on-demand/018")]
fn on_demand_018_a_mixed_delegate_refused_during_the_restore_starts_nothing() {
    const PAUSES: &str = "on-demand-018-pauses";
    const SEAM: &str = "auto-restore-role-registration";
    let mut run = launch_restartable(|config| config);
    let deck = &run.deck;
    open_orchestration(deck);
    delegate(deck, 1);
    wait_for_instance(deck, "reviewer-1", "ON_DEMAND_TASK_1");
    let pauses = deck.home_dir().join(PAUSES);
    std::fs::create_dir_all(&pauses).unwrap();
    std::fs::write(pauses.join(format!("{SEAM}.armed")), "reviewer-1").unwrap();

    let restored = restart_with(
        &mut run,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", PAUSES)],
    );
    assert!(
        common::wait_until(TIMEOUT, || pauses.join(format!("{SEAM}.reached")).exists()),
        "fixture: the restore must reach reviewer-1's registration; live roles: {:?}",
        roles(&restored)
    );
    assert!(
        common::wait_until(TIMEOUT, || {
            let names: Vec<String> = roles(&restored).into_iter().map(|(n, _)| n).collect();
            names.iter().any(|n| n == "orchestrator") && names.iter().any(|n| n == "reviewer-1")
        }),
        "fixture: the orchestrator and reviewer-1 must be back; live roles: {:?}",
        roles(&restored)
    );
    let mixed = [
        "delegate",
        "--supersede",
        "--to",
        "reviewer",
        "--to",
        "reviewer-1",
        "--task",
        "ON_DEMAND_MIXED_TASK",
    ];
    let early = cli(&restored, &orchestrator(&restored), &mixed);
    early.refuses("the delegate cannot be routed while reviewer-1 is not registered");
    assert!(
        early.output.contains("send it again"),
        "the refusal must ask for the delegate again; output:\n{}",
        early.output
    );
    assert!(
        !pauses.join(format!("{SEAM}.timed-out")).exists(),
        "fixture: the pause must still hold when the delegate is answered"
    );
    let reviewers: Vec<String> = roles(&restored)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("reviewer"))
        .collect();
    assert_eq!(
        reviewers,
        vec!["reviewer-1".to_string()],
        "a refused delegate must start no new reviewer"
    );

    std::fs::write(pauses.join(format!("{SEAM}.release")), b"").unwrap();
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let again = cli(&restored, &orchestrator(&restored), &mixed);
        if again.code == 0 {
            break;
        }
        assert!(
            again.output.contains("send it again") && std::time::Instant::now() < deadline,
            "once the restore goes on, the delegate must go through; output:\n{}",
            again.output
        );
    }
    wait_for_instance(&restored, "reviewer-2", "ON_DEMAND_MIXED_TASK");
    wait_for_instance(&restored, "reviewer-1", "ON_DEMAND_MIXED_TASK");
    let reviewers: Vec<String> = roles(&restored)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("reviewer"))
        .collect();
    assert_eq!(
        reviewers.len(),
        2,
        "the retry must start exactly one new reviewer, and the refusals none: {reviewers:?}"
    );
}

/// Scenario: Leave reviewer-1 on its task, restart the deck, and hold the automatic restore once reviewer-1's agent is back but before its role is registered. Close reviewer-1's pane with the user close CLI in that moment, then let the restore go on. Once it settles, instance list does not show reviewer-1 and its card is gone, so the restore did not put back the worker the user closed.
#[test]
#[spec("orchestration/on-demand/019")]
fn on_demand_019_a_worker_closed_while_the_restore_registers_it_stays_closed() {
    const PAUSES: &str = "on-demand-019-pauses";
    const SEAM: &str = "auto-restore-role-registration";
    let mut run = launch_restartable(|config| config);
    let deck = &run.deck;
    open_orchestration(deck);
    delegate(deck, 1);
    wait_for_instance(deck, "reviewer-1", "ON_DEMAND_TASK_1");
    let pauses = deck.home_dir().join(PAUSES);
    std::fs::create_dir_all(&pauses).unwrap();
    std::fs::write(pauses.join(format!("{SEAM}.armed")), "reviewer-1").unwrap();

    let restored = restart_with(
        &mut run,
        &[("DOT_AGENT_DECK_TEST_WORK_DONE_PAUSE_DIR", PAUSES)],
    );
    assert!(
        common::wait_until(TIMEOUT, || pauses.join(format!("{SEAM}.reached")).exists()),
        "fixture: the restore must reach reviewer-1's registration; live roles: {:?}",
        roles(&restored)
    );
    let back = RefCell::new(None);
    assert!(
        common::wait_until(TIMEOUT, || {
            *back.borrow_mut() = roles(&restored)
                .into_iter()
                .find_map(|(name, record)| (name == "reviewer-1").then_some(record));
            back.borrow().is_some()
        }),
        "fixture: reviewer-1 must be back; live roles: {:?}",
        roles(&restored)
    );
    let back = back.into_inner().expect("reviewer-1 is back");
    let closed = restored.run_deck_cli(
        restored.workdir(),
        &[
            "close",
            "--pane",
            back.pane_id_env.as_deref().unwrap(),
            "--force",
            "--json",
        ],
    );
    assert!(
        closed.status.success(),
        "user close --pane must close reviewer-1 while its registration is held: {}\n{}",
        String::from_utf8_lossy(&closed.stdout),
        String::from_utf8_lossy(&closed.stderr)
    );
    assert!(
        common::wait_until(TIMEOUT, || !roles(&restored)
            .iter()
            .any(|(name, _)| name == "reviewer-1")),
        "the closed reviewer-1 agent remains"
    );
    assert!(
        !pauses.join(format!("{SEAM}.timed-out")).exists(),
        "fixture: the pause must still hold when the close lands"
    );

    std::fs::write(pauses.join(format!("{SEAM}.release")), b"").unwrap();
    wait_for_settled(&restored);
    let listed = cli(
        &restored,
        &orchestrator(&restored),
        &["instance", "list", "--json"],
    );
    listed.succeeds("list after the restore settled");
    assert!(
        !listed.output.contains("reviewer-1"),
        "the restore must not list the worker the user closed: {}",
        listed.output
    );
    assert!(
        restored.wait_for_grid_predicate_within(TIMEOUT, |grid| !has_role_card(grid, "reviewer-1")),
        "the closed reviewer-1 must not be visible:\n{}",
        restored.snapshot_grid()
    );
}

/// Scenario: Delegate twice to workers that report status hooks so reviewer-1 and reviewer-2 are open, detach the TUI, move the project's .dot-agent-deck.toml away and attach a new TUI to the same daemon. Without the file, the reattached tab still shows reviewer-1 and reviewer-2 side by side, and after focusing reviewer-2 with its card's number key, Ctrl+W asks to close that instance only, not the whole tab.
#[test]
#[spec("orchestration/on-demand/020")]
fn on_demand_020_reconnect_without_the_project_file_keeps_each_instance() {
    let mut deck = launch();
    enable_worker_status_hooks(&deck);
    open_orchestration(&deck);
    delegate(&deck, 1);
    wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    if deck.snapshot_grid().contains("[Command Mode Ctrl+D]") {
        deck.send_keys(b"\x04");
        deck.wait_for_absence("[Command Mode Ctrl+D]");
    }
    deck.send_keys(b"\x03");
    deck.wait_for_string("Quit dot-agent-deck?");
    deck.send_keys(b"\r");
    assert!(
        deck.wait_for_exit_within(TIMEOUT).is_some(),
        "the TUI must detach"
    );
    let config = deck.workdir().join(".dot-agent-deck.toml");
    std::fs::rename(&config, config.with_extension("toml.away")).unwrap();

    let reattached = TuiDeck::builder()
        .with_pty_size(160, 45)
        .with_env("HOME", deck.home_dir().to_string_lossy())
        .with_env(
            "DOT_AGENT_DECK_SOCKET",
            deck.hook_socket_path().to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_ATTACH_SOCKET",
            deck.attach_socket_path().to_string_lossy(),
        )
        .with_env(
            "DOT_AGENT_DECK_STATE_DIR",
            deck.workdir().join("state").to_string_lossy(),
        )
        .launch_with_fixture("minimal");
    assert!(
        reattached.wait_for_grid_predicate_within(TIMEOUT, |grid| {
            has_role_card(grid, "reviewer-1") && has_role_card(grid, "reviewer-2")
        }),
        "both instances must keep their own cards without the project file:\n{}",
        reattached.snapshot_grid()
    );
    // Focus reviewer-2's pane by its card's number, as a user does with
    // the digit keys.
    let grid = reattached.snapshot_grid();
    let number = grid
        .lines()
        .find(|line| has_role_card(line, "reviewer-2"))
        .and_then(|line| {
            line.split_whitespace()
                .find_map(|word| word.parse::<u8>().ok().filter(|n| (1..=9).contains(n)))
        })
        .unwrap_or_else(|| panic!("reviewer-2's card has a number:\n{grid}"));
    reattached.send_keys(number.to_string().as_bytes());
    reattached.wait_for_string("TYPING");
    reattached.send_keys(b"\x04"); // Ctrl+D: leave typing before closing.
    reattached.wait_for_string("COMMAND");
    reattached.send_keys(b"\x17"); // Ctrl+W on the instance.
    reattached.wait_for_string("Cancel");
    let dialog = reattached.snapshot_grid();
    assert!(
        dialog.contains("Close this instance only?")
            && !dialog.contains("Close this tab and all its agents?"),
        "Ctrl+W on reviewer-2 must offer to close that instance only:\n{dialog}"
    );
    reattached.send_keys(b"\x1b"); // Leave the dialog without closing.
}

/// Scenario: Open two on-demand orchestrations in one daemon and delegate to reviewer from each orchestrator. Each starts its own reviewer-1, lists only its own instances, and cannot close an instance belonging only to the other orchestration; closing the shared name stops only the caller's instance.
#[test]
#[spec("orchestration/on-demand/015")]
fn on_demand_015_instances_and_numbers_belong_to_the_calling_orchestration() {
    let deck = launch();
    let first = open_prepared_orchestration_named(&deck, "isolation-first");
    let second = open_prepared_orchestration_named(&deck, "isolation-second");
    let list = |actor: &AgentRecord| -> Vec<serde_json::Value> {
        let result = cli(&deck, actor, &["instance", "list", "--json"]);
        result.succeeds("list only the caller's instances");
        serde_json::from_str(&result.output).expect("JSON instance list")
    };
    let instance = |actor: &AgentRecord, name: &str, task: &str| {
        cli(
            &deck,
            actor,
            &["delegate", "--to", "reviewer", "--task", task],
        )
        .succeeds("delegate within one orchestration");
        let entries = list(actor);
        let pane = entries
            .iter()
            .find(|entry| entry["name"] == name)
            .and_then(|entry| entry["pane_id"].as_str())
            .expect("the caller lists its new instance's pane")
            .to_string();
        assert!(
            view::wait_for(deck.attach_socket_path(), &pane, task, TIMEOUT),
            "the task must reach the instance belonging to its caller"
        );
        pane
    };
    assert!(list(&first).is_empty());
    assert!(list(&second).is_empty());
    let first_pane = instance(&first, "reviewer-1", "ISOLATION_FIRST_TASK");
    assert!(
        list(&second).is_empty(),
        "the other orchestration has no instances yet"
    );
    let second_pane = instance(&second, "reviewer-1", "ISOLATION_SECOND_TASK");
    assert_ne!(first_pane, second_pane);
    for (actor, pane) in [(&first, &first_pane), (&second, &second_pane)] {
        let entries = list(actor);
        assert_eq!(
            entries.len(),
            1,
            "a list must not include a sibling orchestration"
        );
        assert_eq!(
            entries[0]["name"], "reviewer-1",
            "numbers start at one in each orchestration"
        );
        assert_eq!(entries[0]["pane_id"], *pane);
    }
    let second_extra = instance(&second, "reviewer-2", "ISOLATION_SECOND_EXTRA");
    cli(&deck, &first, &["instance", "close", "reviewer-2"])
        .refuses("an instance belonging only to the other orchestration is unknown");
    assert_eq!(list(&second).len(), 2);
    cli(&deck, &first, &["instance", "close", "reviewer-1"])
        .succeeds("close only the caller's reviewer-1");
    assert!(list(&first).is_empty());
    let remaining = list(&second);
    assert_eq!(remaining.len(), 2);
    assert_eq!(remaining[0]["pane_id"], second_pane);
    assert_eq!(remaining[1]["pane_id"], second_extra);
    let live = common::agent_records_on(deck.attach_socket_path());
    assert!(
        !live
            .iter()
            .any(|record| record.pane_id_env.as_deref() == Some(&first_pane))
    );
    for pane in [&second_pane, &second_extra] {
        assert!(
            live.iter()
                .any(|record| record.pane_id_env.as_deref() == Some(pane)),
            "the other orchestration's instance must remain live"
        );
    }
    instance(&first, "reviewer-2", "ISOLATION_FIRST_NEXT");
    assert_eq!(list(&second).len(), 2);
}

/// Scenario: Open an approved on-demand orchestration that declares a reviewer-1 role, then delegate to reviewer to open reviewer-2. Prune the old context file and compact the orchestrator so the attached TUI must republish through its trust gate; fresh instructions list the still-open reviewer-2 and preserve the declared reviewer-1 role.
#[test]
#[spec("orchestration/on-demand/016")]
fn on_demand_016_compaction_with_open_instances_passes_the_tui_trust_gate() {
    let deck = launch_with(TuiDeck::builder().impersonating_pane_signals());
    let path = deck.workdir().join(".dot-agent-deck.toml");
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{config}\n[[orchestrations.roles]]\nname = \"reviewer-1\"\ncommand = \"sh ./worker.sh\"\n")).unwrap();
    deck.approve_project_trust(deck.workdir());
    open_orchestration(&deck);
    delegate(&deck, 1);
    let worker = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_1");
    assert!(
        deck.wait_for_grid_predicate_within(TIMEOUT, |grid| has_role_card(grid, "reviewer-2")),
        "the attached tab must have adopted the open instance before compaction"
    );
    let context = rearm_context_with_pruned_file(&deck, false, true);
    assert!(
        context.lines().any(|line| line.contains("reviewer-2")
            && line.contains("reviewer")
            && line.contains("busy")),
        "the re-arm must list the open instance with its declared role and state:\n{context}"
    );
    assert!(
        context.contains("reviewer-1"),
        "the declared role must survive the trust check:\n{context}"
    );
    assert_live(&deck, "reviewer-2", &worker);
}

/// Scenario: Delegate once so reviewer-1 is open and let it report, then overwrite the daemon's on-demand-instance-numbers.json with text that does not parse. A delegate to the reviewer role is refused with a message naming that file and saying deleting it restarts numbering, no new instance starts and the file is left as it was, while a follow-up to reviewer-1, instance list and instance close still work; after the file is deleted the next delegate starts a new instance.
#[test]
#[spec("orchestration/on-demand/021")]
fn on_demand_021_an_unreadable_numbers_file_refuses_new_instances_only() {
    let deck = launch();
    open_orchestration(&deck);
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_BEFORE_DAMAGE");
    let numbers = deck
        .workdir()
        .join("state")
        .join("on-demand-instance-numbers.json");
    assert!(
        numbers.exists(),
        "the first start must record its number in {}",
        numbers.display()
    );
    const DAMAGED: &str = "{ this is not the numbers file";
    std::fs::write(&numbers, DAMAGED).unwrap();
    let orchestrator = orchestrator(&deck);

    let refused = cli(
        &deck,
        &orchestrator,
        &[
            "delegate",
            "--to",
            "reviewer",
            "--task",
            "ON_DEMAND_REFUSED",
        ],
    );
    refused.refuses("a new instance must not start past an unreadable numbers file");
    assert!(
        refused.output.contains("on-demand-instance-numbers.json")
            && refused.output.contains("Delete that file")
            && refused.output.contains("restart from 1"),
        "the refusal must name the file and how to recover:\n{}",
        refused.output
    );
    let names: Vec<_> = roles(&deck).into_iter().map(|(name, _)| name).collect();
    assert!(
        !names.iter().any(|name| name == "reviewer-2"),
        "no new instance may start: {names:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&numbers).unwrap(),
        DAMAGED,
        "the damaged file must be left as it was"
    );

    cli(
        &deck,
        &orchestrator,
        &[
            "delegate",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_FOLLOW_UP_PAST_DAMAGE",
        ],
    )
    .succeeds("a follow-up to a running instance must still be delivered");
    wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_FOLLOW_UP_PAST_DAMAGE");
    let listed = cli(&deck, &orchestrator, &["instance", "list", "--json"]);
    listed.succeeds("instance list must still work");
    let entries: serde_json::Value = serde_json::from_str(&listed.output).unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 1, "{}", listed.output);
    assert_eq!(entries[0]["name"], "reviewer-1");
    cli(&deck, &orchestrator, &["instance", "close", "reviewer-1"])
        .succeeds("instance close must still work");
    assert!(
        common::wait_until(TIMEOUT, || !common::agent_records_on(
            deck.attach_socket_path()
        )
        .iter()
        .any(|record| record.id == first.id)),
        "the closed instance's agent must go; roles: {:?}",
        roles(&deck)
    );
    assert_eq!(std::fs::read_to_string(&numbers).unwrap(), DAMAGED);

    std::fs::remove_file(&numbers).unwrap();
    delegate(&deck, 2);
    // The running daemon still remembers reviewer-1, so the next one is 2.
    wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
}

/// The reminders in the orchestrator's inbox, by message id.
fn reminders(deck: &TuiDeck, pane: &str) -> std::collections::BTreeSet<String> {
    view::messages(deck.attach_socket_path(), pane)
        .into_iter()
        .filter(|message| {
            message
                .text
                .as_deref()
                .is_some_and(|text| text.contains("have been idle for"))
        })
        .map(|message| message.id.to_string())
        .collect()
}

/// Scenario: With the reminder steps shortened to one and two seconds, delegate twice. While both reviewers owe their reports the orchestrator gets no reminder; once both have reported it gets one, not one per reviewer, naming the list, ask and close commands, and no second one while that waits unread. After it fetches its inbox the second step's reminder comes, then at most one more, for a reviewer the daemon saw idle a look after the other, and then none; reviewer-1 alone then gets a follow-up and reports, which brings exactly its two steps again, the second only after a fetch, and no more, and both reviewers stay open throughout.
#[test]
#[spec("orchestration/on-demand/023")]
fn on_demand_023_an_orchestrator_is_reminded_of_idle_instances() {
    let deck = launch_with(
        TuiDeck::builder().with_env("DOT_AGENT_DECK_TEST_IDLE_REMINDER_SCHEDULE_MS", "1000,2000"),
    );
    // Longer than both steps and the daemon's once-a-second look together.
    let quiet = Duration::from_secs(5);
    open_orchestration(&deck);
    let orchestrator = orchestrator(&deck);
    let pane = orchestrator.pane_id_env.clone().expect("orchestrator pane");
    delegate(&deck, 1);
    let first = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    delegate(&deck, 2);
    let second = wait_for_instance(&deck, "reviewer-2", "ON_DEMAND_TASK_2");
    assert!(
        !common::wait_until(quiet, || !reminders(&deck, &pane).is_empty()),
        "instances that owe a report are not idle: {}",
        view::text(deck.attach_socket_path(), &pane)
    );

    report(&deck, &first, "ON_DEMAND_TASK_1", "ON_DEMAND_FIRST_DONE");
    report(&deck, &second, "ON_DEMAND_TASK_2", "ON_DEMAND_SECOND_DONE");
    assert!(
        common::wait_until(TIMEOUT, || !reminders(&deck, &pane).is_empty()),
        "the orchestrator must be reminded of its idle instances: {}",
        view::text(deck.attach_socket_path(), &pane)
    );
    let text = view::text(deck.attach_socket_path(), &pane);
    for command in [
        "dot-agent-deck instance list",
        "dot-agent-deck delegate --to <name>",
        "dot-agent-deck instance close <name>",
    ] {
        assert!(text.contains(command), "{command}: {text}");
    }
    assert!(
        !common::wait_until(quiet, || reminders(&deck, &pane).len() > 1),
        "one reminder at a time, for the whole orchestration: {}",
        view::text(deck.attach_socket_path(), &pane)
    );

    let mut seen = reminders(&deck, &pane);
    // One can come after the wait's last look, and would pass for seen below.
    assert_eq!(
        seen.len(),
        1,
        "one reminder at a time, for the whole orchestration: {}",
        view::text(deck.attach_socket_path(), &pane)
    );
    // Whether a new reminder comes within `wait`; never two at once. Counted in
    // the list that `seen` takes in, so one after the wait's last look counts.
    let mut another = |wait: Duration| {
        common::wait_until(wait, || {
            reminders(&deck, &pane).iter().any(|id| !seen.contains(id))
        });
        let now = reminders(&deck, &pane);
        let new = now.difference(&seen).count();
        assert!(
            new <= 1,
            "one reminder at a time: {}",
            view::text(deck.attach_socket_path(), &pane)
        );
        seen.extend(now);
        new == 1
    };
    let read = || {
        cli(&deck, &orchestrator, &["inbox", "fetch"]).succeeds("the orchestrator reads its inbox");
    };
    let inbox = || view::text(deck.attach_socket_path(), &pane);
    read();
    assert!(
        another(TIMEOUT),
        "the second step's reminder must follow once the first is read: {}",
        inbox()
    );
    // Both reviewers were due while the first reminder waited, so the second
    // covered both. It was the last step of each, unless the daemon saw one
    // go idle a look after the other and the first reminder covered only the
    // other: that one has a single step left.
    read();
    if another(quiet) {
        read();
        assert!(
            !another(quiet),
            "no reminder follows the last step of either reviewer: {}",
            inbox()
        );
    }

    cli(
        &deck,
        &orchestrator,
        &[
            "delegate",
            "--to",
            "reviewer-1",
            "--task",
            "ON_DEMAND_FOLLOW_UP",
        ],
    )
    .succeeds("give reviewer-1 new work");
    wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_FOLLOW_UP");
    // The daemon has seen reviewer-1 at work: only reviewer-2 is idle.
    wait_for_idle_on_disk(&deck, 1);
    report(&deck, &first, "ON_DEMAND_FOLLOW_UP", "ON_DEMAND_AGAIN_DONE");
    // Only reviewer-1 has steps left, so from here the count is exact.
    assert!(
        another(TIMEOUT),
        "new work starts reviewer-1's schedule over: {}",
        inbox()
    );
    assert!(
        !another(quiet),
        "reviewer-1's second step waits for the first to be read: {}",
        inbox()
    );
    read();
    assert!(
        another(TIMEOUT),
        "reviewer-1's second step must follow once the first is read: {}",
        inbox()
    );
    read();
    assert!(
        !another(quiet),
        "no reminder follows the last step: {}",
        inbox()
    );
    assert_live(&deck, "reviewer-1", &first);
    assert_live(&deck, "reviewer-2", &second);
}

/// Scenario: On a cluster deck, on the direct host stand-in, open New agent, review an on_demand team of a repository and start it, then delegate to reviewer. reviewer-1 must run in Substrate, with its task in its inbox, as the orchestrator does. `instance close reviewer-1` closes it at once and ends its process.
#[cfg(target_os = "linux")]
#[test]
#[spec("orchestration/on-demand/025")]
fn on_demand_025_an_instance_on_a_cluster_deck_runs_there_and_its_close_ends_it() {
    let deck = launch_with(
        TuiDeck::builder()
            .with_env("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "1")
            .with_env("PATH", directory::path(None))
            .without_agent_credentials(),
    );
    let config_path = deck.workdir().join(".dot-agent-deck.toml");
    let config = std::fs::read_to_string(&config_path).unwrap();
    let placed = config.replace(
        "command = \"sh ./worker.sh\"\n",
        &format!(
            "command = \"sh -c 'echo $$ > {}/reviewer.pid; exec cat'\"\nagent = \"pi\"\n",
            deck.workdir().display()
        ),
    );
    assert_ne!(placed, config, "the fixture's reviewer command");
    // The orchestrator takes this test's commands from the folder the test has.
    let placed = placed.replace(
        "\"sh ./orchestrator.sh\"",
        &format!(
            "\"sh -c 'cd {}; exec sh ./orchestrator.sh'\"",
            deck.workdir().display()
        ),
    );
    std::fs::write(&config_path, placed).unwrap();

    directory::review::review_team(&deck, &directory::serve(deck.workdir(), None), "");
    directory::review::start(&deck);
    deck.wait_for_string("ON_DEMAND_ORCHESTRATOR_READY");
    delegate(&deck, 1);
    let instance = wait_for_instance(&deck, "reviewer-1", "ON_DEMAND_TASK_1");
    let actor = orchestrator(&deck);
    for record in [&instance, &actor] {
        assert!(record.placement.is_some(), "runs in Substrate: {record:?}");
    }
    let pid = || -> Option<i32> {
        std::fs::read_to_string(deck.workdir().join("reviewer.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    assert!(
        common::wait_until(TIMEOUT, || pid().is_some()),
        "the instance runs"
    );

    cli(&deck, &actor, &["instance", "close", "reviewer-1"]).succeeds("instance close");
    assert!(
        !roles(&deck).iter().any(|(name, _)| name == "reviewer-1"),
        "the instance is closed"
    );
    assert!(
        common::wait_until(TIMEOUT, || unsafe { libc::kill(pid().unwrap(), 0) } == -1),
        "its process is gone"
    );
}
