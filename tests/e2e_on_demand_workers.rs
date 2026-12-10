#![cfg(all(feature = "e2e", unix))]

//! PTY-attached, credential-free coverage for on-demand orchestration instances.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_view.rs"]
mod view;

use common::TuiDeck;
use dot_agent_deck::agent_pty::{AgentRecord, TabMembership};
use spec::spec;
use std::cell::RefCell;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

fn launch() -> TuiDeck {
    let deck = TuiDeck::builder()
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
    deck.send_keys(b"\x1b[C"); // Select the orchestration.
    deck.send_keys(b"\r"); // Name field.
    deck.send_keys(b"\r"); // Open the orchestration.
    deck.wait_for_string("ON_DEMAND_ORCHESTRATOR_READY");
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
    let mut number = 1;
    let mut base = format!("actor-{}-{number}", actor.id);
    while deck.workdir().join(format!("{base}.sh")).exists() {
        number += 1;
        base = format!("actor-{}-{number}", actor.id);
    }
    let quote = |word: &str| format!("'{}'", word.replace('\'', "'\\''"));
    let mut command = quote(&common::contained_deck_binary().to_string_lossy());
    for arg in args {
        command.push(' ');
        command.push_str(&quote(arg));
    }
    let script = deck.workdir().join(format!("{base}.sh"));
    let temporary = script.with_extension("tmp");
    std::fs::write(&temporary, format!("#!/bin/sh\n{command}\n")).expect("write pane command");
    std::fs::rename(temporary, script).expect("publish pane command atomically");
    let result_file = deck.workdir().join(format!("{base}.rc"));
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
        output: std::fs::read_to_string(deck.workdir().join(format!("{base}.out")))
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

/// Scenario: Open an on_demand orchestration through the TUI's new-pane form. Its orchestrator becomes visible, and the daemon's live pane list contains the orchestrator without the declared reviewer or coder workers.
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
}

/// Scenario: Open an on_demand orchestration and have its synthetic orchestrator delegate twice to reviewer through the real CLI. Each task reaches a distinct reviewer-1 or reviewer-2 pane, and the first agent remains open with its original task despite clear = true.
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
                && !deck.snapshot_grid().contains("reviewer-1")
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
                && !deck.snapshot_grid().contains("reviewer-2")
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

/// Scenario: Set on_demand = false in the same fixture, open it from the TUI, and see every declared role start. Delegating to reviewer reaches its existing role pane without creating reviewer-1, and instance list refuses with an explanation.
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
