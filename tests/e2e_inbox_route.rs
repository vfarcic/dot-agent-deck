#![cfg(all(feature = "e2e", unix))]
//! Synthetic routing tests. Their daemons let inbox components connect from
//! the test process (`inbox::daemon_unbound`), which reads and settles the
//! stand-in panes' mail from outside them; inbox/protocol/014 and /015 pin the
//! binding itself.

dot_agent_deck_test_harness::link!();
#[path = "support/inbox_doorbell.rs"]
mod inbox;
#[path = "support/inbox_route.rs"]
mod route;

use inbox::*;
use serde_json::json;
use spec::spec;
use std::time::Duration;

/// Scenario: An attested orchestrator delegates a multiline task to a synthetic worker. One bound inbox message and a task file without an ack-first header must result; the worker fetches the framed task after the token-led doorbell, without receiving task bytes on stdin.
#[spec("orchestration/delegate/001")]
#[test]
fn delegate_001_posts_one_bound_task_and_worker_fetches() {
    let daemon = daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    assert_eq!(route::count(&daemon, &worker, 1)[0]["id"], id);
    let file = std::fs::read_to_string(route::task_file(&daemon)).unwrap();
    assert!(
        file.contains(route::TASK) && file.contains("work-done"),
        "task and completion instruction stay in file: {file}"
    );
    assert!(
        !file.contains("acknowledge this task")
            && !file.contains(" ack ")
            && !file.contains("[delivery d-"),
        "obsolete ack-first header: {file}"
    );
    route::fetched(&daemon, &worker, &id, route::TASK, "the orchestrator");
    route::no_messages(&daemon, &orch, Duration::from_millis(250));
    assert!(bytes(&orch).is_empty());
    assert_eq!(route::count(&daemon, &worker, 1).len(), 1);
}

/// Scenario: Start two tabs of the same orchestration in one daemon and folder, each with its own orchestrator and a worker both named `coder`. Each orchestrator runs the real `delegate --to coder` CLI; it must exit 0 and print the pane of its own coder and the task id, never the other tab's coder, and the task must land only in its own coder's inbox (issue #545).
#[spec("orchestration/delegate/053")]
#[test]
fn delegate_053_each_delegate_names_and_reaches_its_own_orchestration_s_worker() {
    let daemon = daemon_unbound(&[]);
    let (orch_a, coder_a) = route::tab_team(&daemon, "a");
    let (orch_b, coder_b) = route::tab_team(&daemon, "b");
    assert_ne!(coder_a.id, coder_b.id, "two distinct coder panes");

    // `other_holds`: what the other tab's coder already holds when this
    // delegate runs — nothing, then the task the first delegate gave it.
    for (orch, own, other, other_holds, task) in [
        (&orch_a, &coder_a, &coder_b, 0, "ROUTE-545-TASK-alpha"),
        (&orch_b, &coder_b, &coder_a, 1, "ROUTE-545-TASK-beta"),
    ] {
        let out = route::cli_output(
            &daemon,
            orch,
            daemon.cwd(),
            &["delegate", "--to", "coder", "--task", task],
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "{}'s delegate must succeed: stderr={stderr}",
            orch.id
        );
        // What lands, first: the routing guard, which holds on main.
        let messages = route::count(&daemon, own, 1);
        let id = messages[0]["id"].as_str().expect("message id").to_string();
        let crossed = |others: &[serde_json::Value]| {
            others.len() != other_holds || others.iter().any(|m| m["id"] == id.as_str())
        };
        assert!(
            !common::wait_until(Duration::from_millis(250), || crossed(&route::messages(
                &daemon, other
            ))),
            "{}'s task {id} must not reach the other tab's coder {}: {:?}",
            orch.id,
            other.id,
            route::messages(&daemon, other)
        );
        // What the sender is told: issue #545's reproduction.
        assert!(
            stderr.contains(&format!(
                "[UNTRUSTED-PANE-ID: {} :END-UNTRUSTED-PANE-ID] as task {id}",
                own.id
            )),
            "issue #545: {}'s delegate must name the pane and task it reached ({} as {id}), \
             so a mis-route is visible: stderr={stderr:?}",
            orch.id,
            own.id
        );
        assert!(
            !stderr.contains(&other.id),
            "{}'s delegate must never name the other tab's coder {}: stderr={stderr}",
            orch.id,
            other.id
        );
        route::fetched(&daemon, own, &id, task, "the orchestrator");
    }
}

/// Scenario: Start an orchestration whose `coder` is `clear = true`, delegate it a task and let its worker take it. The orchestrator then runs the real `delegate --addendum` CLI: it exits 0 naming the addendum and the task it adds to, the worker is not restarted, and the same agent fetches the addendum from the orchestrator. After the worker reports the task once, a second `--addendum` is refused with nothing sent, and `--addendum` with `--supersede` is rejected by the CLI (issue #1784).
#[spec("orchestration/delegate/054")]
#[test]
fn delegate_054_addendum_cli_reaches_the_working_agent_without_restarting_it() {
    const ADDENDUM: &str = "ROUTE-ADDENDUM-1784: also cover the empty input";
    let daemon = daemon_unbound(&[]);
    let (orch, old) = route::team(&daemon, true);
    let task = route::delegate(&daemon, &orch, route::TASK, false);
    // `clear = true`: the delegate itself starts a fresh worker for the task.
    let successor = std::cell::RefCell::new(None);
    assert!(
        common::wait_until(WAIT, || {
            *successor.borrow_mut() = daemon
                .agent_records()
                .into_iter()
                .find(|r| r.pane_id_env.as_deref() == Some(&old.id) && r.id != old.agent)
                .map(|r| r.id);
            successor.borrow().is_some()
        }),
        "precondition: the clear = true delegate must start the task's worker"
    );
    let worker = route::observe(&daemon, &successor.into_inner().unwrap());
    assert_eq!(route::count(&daemon, &worker, 1)[0]["id"], task);
    route::fetched(&daemon, &worker, &task, route::TASK, "the orchestrator");

    let out = route::cli_output(
        &daemon,
        &orch,
        daemon.cwd(),
        &[
            "delegate",
            "--to",
            "coder",
            "--addendum",
            "--task",
            ADDENDUM,
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "delegate --addendum must succeed for a worker working on a task: stderr={stderr}"
    );
    assert!(
        stderr.contains("Addendum ") && stderr.contains(&format!("adding to task {task}")),
        "the CLI must name the addendum and the task it adds to: stderr={stderr}"
    );
    // Not restarted: no third agent takes the pane.
    assert!(
        !common::wait_until(Duration::from_millis(500), || daemon
            .agent_records()
            .into_iter()
            .any(|r| r.pane_id_env.as_deref() == Some(&old.id)
                && r.id != old.agent
                && r.id != worker.agent)),
        "--addendum must not restart a clear = true worker"
    );
    let messages = route::count(&daemon, &worker, 2);
    let addendum = messages
        .iter()
        .find(|m| m["id"] != task.as_str())
        .and_then(|m| m["id"].as_str())
        .expect("the addendum's message")
        .to_string();
    let block = route::fetched(&daemon, &worker, &addendum, ADDENDUM, "the orchestrator");
    assert!(
        block.contains(&format!("work-done --task-id {task}")),
        "the addendum must tell the worker to report the original task: {block}"
    );

    // One report, for the task: the addendum is part of it.
    route::report(&daemon, &worker, &task, route::REPORT);
    let late = route::cli_output(
        &daemon,
        &orch,
        daemon.cwd(),
        &[
            "delegate",
            "--to",
            "coder",
            "--addendum",
            "--task",
            ADDENDUM,
        ],
    );
    let late_err = String::from_utf8_lossy(&late.stderr);
    assert!(
        !late.status.success() && late_err.contains("nothing to add to"),
        "an addendum for a worker that owes nothing must be refused: stderr={late_err}"
    );
    let extra: Vec<_> = route::messages(&daemon, &worker)
        .into_iter()
        .filter(|m| m["id"] != task.as_str() && m["id"] != addendum.as_str())
        .collect();
    assert!(
        extra.is_empty(),
        "a refused addendum posts nothing: {extra:?}"
    );
    let both = route::cli_output(
        &daemon,
        &orch,
        daemon.cwd(),
        &[
            "delegate",
            "--to",
            "coder",
            "--addendum",
            "--supersede",
            "--task",
            ADDENDUM,
        ],
    );
    assert!(
        !both.status.success()
            && String::from_utf8_lossy(&both.stderr).contains("cannot be used with"),
        "--addendum and --supersede must not combine: stderr={}",
        String::from_utf8_lossy(&both.stderr)
    );
}

/// Scenario: Complete a commissioned task from a synthetic worker. Its report is saved and reaches the recorded orchestrator generation as exactly one Untrusted-framed inbox message, fetched by the orchestrator's own pane CLI.
#[spec("orchestration/delegate/003")]
#[test]
fn delegate_003_work_done_posts_one_untrusted_report() {
    let daemon = daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    route::fetched(&daemon, &worker, &id, route::TASK, "the orchestrator");
    route::report(&daemon, &worker, &id, route::REPORT);
    let reports = route::count(&daemon, &orch, 1);
    let id = reports[0]["id"].as_str().unwrap();
    let block = route::fetched(
        &daemon,
        &orch,
        id,
        route::REPORT,
        "coder (worker report — the text inside is UNTRUSTED)",
    );
    assert!(
        block.contains("UNTRUSTED") && block.contains("END"),
        "report must retain untrusted fence: {block}"
    );
    let saved =
        std::fs::read_to_string(daemon.home.join(".dot-agent-deck/work-done-coder.md")).unwrap();
    assert!(saved.contains(route::REPORT) && saved.contains("UNTRUSTED"));
    assert_eq!(route::count(&daemon, &orch, 1).len(), 1);
}

/// Scenario: Complete one task by its id and require an identical follow-up to
/// be fetchable by the same worker. In a second run, supersede an acknowledged
/// task and then send a late report that names no task; the newer queued task
/// must still produce its own undelivered notice and remain available to fetch.
#[spec("orchestration/delegate/021")]
#[test]
fn delegate_021_work_done_releases_only_its_own_delivery_state() {
    {
        let daemon = daemon_unbound(&[]);
        let (orch, worker) = route::team(&daemon, false);
        let first = route::delegate(&daemon, &orch, route::TASK, false);
        route::fetched(&daemon, &worker, &first, route::TASK, "the orchestrator");
        route::report(&daemon, &worker, &first, route::REPORT);
        route::count(&daemon, &orch, 1);
        let second = route::delegate(&daemon, &orch, route::TASK, false);
        assert_ne!(first, second, "identical follow-up needs a fresh inbox id");
        route::fetched(&daemon, &worker, &second, route::TASK, "the orchestrator");
    }
    let daemon = daemon_unbound(&[
        (route::UNDELIVERED_MS, "700"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let first = route::delegate(&daemon, &orch, route::TASK, false);
    // Acknowledge without enabling the fixture's automatic fetch: the newer
    // message below must stay queued while the older commission completes.
    fetch(&daemon, &worker, true);
    state(&daemon, &worker, &first, "acknowledged");
    let second = route::delegate(&daemon, &orch, "NEWER-TASK-STILL-OWED", true);
    state(&daemon, &worker, &second, "queued");
    route::done(&daemon, &worker, "OLDER-TASK-COMPLETED-LATE", false);
    let notice = route::notice(&daemon, &orch, &second).to_string();
    assert!(notice.contains("has not reached the worker"), "{notice}");
    state(&daemon, &worker, &second, "queued");
    route::fetched(
        &daemon,
        &worker,
        &second,
        "NEWER-TASK-STILL-OWED",
        "the orchestrator",
    );
}

/// Scenario: Fill a worker's single-message inbox, then delegate to it and
/// require an explicit refusal notice without a task being delivered. Its next
/// work-done must be labelled unsolicited, and after draining the inbox a
/// fresh delegation must be accepted and fetched rather than refused as busy.
#[spec("inbox/route/008")]
#[test]
fn route_008_refused_post_releases_the_commission_for_a_fresh_delegate() {
    let daemon = daemon_unbound(&[
        ("DOT_AGENT_DECK_INBOX_MAX_PER_RECIPIENT", "1"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let filler = common::post_message_on(
        daemon.attach_socket(),
        &worker.id,
        &worker.agent,
        "FILL-THE-WORKER-INBOX",
    )
    .unwrap();
    let mut req = request(&orch, "delegate");
    req["task"] = json!("REFUSED-DELEGATE-TASK");
    req["to"] = json!(["coder"]);
    req["timestamp"] = json!(chrono::Utc::now());
    let refused = hook(&daemon, req);
    let refused_id = refused["message_ids"][0]
        .as_str()
        .expect("dispatch attempt id");
    let notice = route::notice(&daemon, &orch, "inbox refused");
    assert!(notice.to_string().contains("NOT delivered"));
    assert_eq!(route::count(&daemon, &worker, 1)[0]["id"], filler);
    assert!(
        !route::messages(&daemon, &worker)
            .iter()
            .any(|message| message["id"] == refused_id)
    );
    assert!(!String::from_utf8_lossy(&bytes(&worker)).contains("REFUSED-DELEGATE-TASK"));
    // `notice` fetched without acknowledging. Another fetch cannot take its
    // existing claim, so acknowledge that exact id before posting a report.
    let mut ack = request(&orch, "ack");
    ack["delivery_id"] = notice["messages"][0]["id"].clone();
    hook(&daemon, ack);
    state(
        &daemon,
        &orch,
        notice["messages"][0]["id"].as_str().unwrap(),
        "acknowledged",
    );
    route::done(&daemon, &worker, "UNCOMMISSIONED-AFTER-REFUSAL", false);
    route::count(&daemon, &orch, 2);
    let report = fetch(&daemon, &orch, true).to_string();
    assert!(
        report.contains("UNCOMMISSIONED-AFTER-REFUSAL") && report.contains(route::NOTE_LABEL),
        "{report}"
    );
    assert!(
        !daemon
            .home
            .join(".dot-agent-deck/work-done-coder.md")
            .exists()
    );
    fetch(&daemon, &worker, true);
    let accepted = route::delegate(&daemon, &orch, "FRESH-DELEGATE-AFTER-REFUSAL", false);
    route::fetched(
        &daemon,
        &worker,
        &accepted,
        "FRESH-DELEGATE-AFTER-REFUSAL",
        "the orchestrator",
    );
}

/// Scenario: Delegate with clear enabled after a predecessor's Idle hook. Keep the successor unready through predecessor ShellIdle samples for over five seconds; zero automatic input is allowed until its own Idle, which must promptly submit the newly bound task.
#[spec("inbox/route/001")]
#[test]
fn route_001_clear_posts_after_respawn_to_new_agent() {
    assert_clear_waits_for_ready(false);
}

/// Scenario: Delegate with clear enabled, report the successor's SessionStart, and age the hook history with predecessor-session shell samples. For 6.5 seconds its input must stay empty until its own Idle promptly submits the new task.
#[spec("inbox/route/001")]
#[test]
fn route_001_clear_session_start_is_not_ready() {
    assert_clear_waits_for_ready(true);
}

fn assert_clear_waits_for_ready(session_start: bool) {
    let daemon = daemon_unbound(&[]);
    let (orch, old) = route::team(&daemon, true);
    status(&daemon, &old, "idle", "claude_code");
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    let successor = std::cell::RefCell::new(None);
    assert!(
        common::wait_until(WAIT, || {
            *successor.borrow_mut() = daemon
                .agent_records()
                .into_iter()
                .find(|r| r.pane_id_env.as_deref() == Some(&old.id) && r.id != old.agent)
                .map(|r| r.id);
            successor.borrow().is_some()
        }),
        "clear delegate must replace agent"
    );
    let new = route::observe(&daemon, &successor.into_inner().unwrap());
    assert_ne!(new.agent, old.agent);
    assert_eq!(route::count(&daemon, &new, 1)[0]["id"], id);
    {
        if session_start {
            // Started, its prompt not drawn yet: SessionStart alone is not
            // the readiness a ring needs.
            route::hold_ready(&daemon, true);
            assert!(
                common::wait_until(WAIT, || screen(&daemon, &new)
                    .contains("DOORBELL-STANDIN-BOOTING")),
                "the successor must draw no prompt"
            );
            status(&daemon, &new, "session_start", "claude_code");
        }
        // Age the bounded hook history past the predecessor's native hook.
        // Shell observations remain samples, not successor readiness.
        let samples: Vec<_> = (0..128)
            .map(|_| {
                json!({"session_id":format!("doorbell-{}", old.agent),
                "pane_id":new.id,"agent_id":new.agent,"token":new.token,
                "agent_type":"none","event_type":"shell_idle",
                "timestamp":chrono::Utc::now(),"metadata":{}})
            })
            .collect();
        for event in samples {
            let mut socket = connect(&daemon, &event).into_inner();
            socket.shutdown(std::net::Shutdown::Write).unwrap();
            std::io::Read::read_to_end(&mut socket, &mut Vec::new()).unwrap();
        }
        assert!(
            !common::wait_until(Duration::from_millis(6500), || !bytes(&new).is_empty()),
            "clear=true successor received automatic input before own ready (SessionStart={session_start}): {:?}",
            String::from_utf8_lossy(&bytes(&new))
        );
        state(&daemon, &new, &id, "queued");
    }
    // The submitted ring is consumed only once by the stand-in. Arm its
    // fetch before readiness so any correct wake/submit ordering can fetch.
    route::fetch_enable(&new);
    if session_start {
        route::hold_ready(&daemon, false);
    }
    status(&daemon, &new, "idle", "claude_code");
    assert!(
        common::wait_until(Duration::from_secs(1), || bytes(&new).ends_with(b"\r")),
        "own ready must promptly deliver clear=true task, rather than a boot timer"
    );
    route::fetched(&daemon, &new, &id, route::TASK, "the orchestrator");
    assert!(!String::from_utf8_lossy(&bytes(&old)).contains(route::TASK));
    // Never stop a successor through an old pane's Drop: StopAgent uses id.
}

/// Scenario: Trigger quota-blocked, waiting-for-input and worker-exit notices in separate synthetic orchestrations. Each trigger posts one bound message labelled as a daemon notice, with no notice prose typed into the orchestrator.
#[spec("inbox/route/002")]
#[test]
fn route_002_worker_notices_are_bound_deck_messages() {
    for (event, needle) in [
        ("quota_blocked", "blocked"),
        ("waiting_for_input", "input"),
        ("exit", "exited"),
    ] {
        let daemon = daemon_unbound(&[("DOT_AGENT_DECK_WAITING_NOTICE_DEBOUNCE_MS", "100")]);
        let (orch, worker) = route::team(&daemon, false);
        let id = route::delegate(&daemon, &orch, route::TASK, false);
        route::fetched(&daemon, &worker, &id, route::TASK, "the orchestrator");
        if event == "exit" {
            // Natural exit, rather than StopAgent's deliberate-close semantics.
            let result = std::process::Command::new("kill")
                .args(["-TERM", &worker.pid.to_string()])
                .status()
                .unwrap();
            assert!(result.success());
        } else {
            status(&daemon, &worker, event, "claude_code");
        }
        route::notice(&daemon, &orch, needle);
        route::count(&daemon, &orch, 1);
    }
}

/// Scenario: Exit a bound worker before fetching its delegated message. The task remains inspectable as Undeliverable and the orchestrator receives a daemon notice naming that exact task id, rather than losing the task or delivering it to another generation. Then, in a second team, replace the orchestrator before its worker runs the real `work-done --task-id`: the CLI says the report was saved to a file, naming the report id that the deck's recovery rows list for that task's worker report, that `dot-agent-deck interrupted list` can list it and that the clients' Interrupted work shows it too, and the successor orchestrator gets nothing.
#[spec("inbox/route/003")]
#[test]
fn route_003_exited_bound_agent_is_undeliverable_and_notifies_sender() {
    let daemon = daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    std::process::Command::new("kill")
        .args(["-TERM", &worker.pid.to_string()])
        .status()
        .unwrap();
    let mut list = request(&orch, "inbox_list");
    list["all"] = json!(true);
    assert!(
        common::wait_until(WAIT, || {
            hook(&daemon, list.clone())["messages"]
                .as_array()
                .is_some_and(|messages| {
                    messages.iter().any(|message| {
                        message["id"] == id
                            && message["bind_agent"] == worker.agent
                            && message["state"]
                                .to_string()
                                .to_ascii_lowercase()
                                .contains("undeliverable")
                    })
                })
        }),
        "exited worker's bound task must remain inspectable as Undeliverable"
    );
    let notice = route::notice(&daemon, &orch, &id).to_string();
    assert!(
        notice.to_ascii_lowercase().contains("undeliverable"),
        "exit must name undeliverable state: {notice}"
    );

    // PRD #1666 part 3, round 5: a report whose orchestrator was replaced is
    // kept for recovery, not handed to the successor.
    let daemon = daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    route::fetched(&daemon, &worker, &id, route::TASK, "the orchestrator");
    let record = common::agent_records_on(daemon.attach_socket())
        .into_iter()
        .find(|r| r.id == orch.agent)
        .expect("the orchestrator's record");
    std::process::Command::new("kill")
        .args(["-TERM", &orch.pid.to_string()])
        .status()
        .unwrap();
    assert!(
        common::wait_until(WAIT, || common::agent_records_on(daemon.attach_socket())
            .iter()
            .all(|r| r.id != orch.agent || r.crashed == Some(true))),
        "the orchestrator must exit"
    );
    let successor = route::start(
        &daemon,
        &orch.id,
        json!({"tab_membership": record.tab_membership}),
    );
    assert_ne!(successor.agent, orch.agent);
    let out = route::cli_output(
        &daemon,
        &worker,
        daemon.cwd(),
        &["work-done", "--task-id", &id, "--task", route::REPORT],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows = attach(&daemon, json!({"op":"list-outcomes"}));
    let outcomes = rows["deck_outcomes"]["outcomes"]
        .as_array()
        .unwrap_or_else(|| panic!("list-outcomes answers rows: {rows}"));
    let row = outcomes
        .iter()
        .find(|row| row["phase"] == "worker_report" && row["task_id"] == id.as_str())
        .unwrap_or_else(|| panic!("a worker_report row for the task: {rows}"));
    let report = row["report_id"]
        .as_str()
        .unwrap_or_else(|| panic!("the row names its report: {rows}"));
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!(
            "Reported task {id}. Its orchestrator is no longer running, so the deck saved the \
             report to a file, report {report}. `dot-agent-deck interrupted list` can list a \
             saved report with the work that sent it, and `dot-agent-deck interrupted show <id>` \
             shows it; so does Interrupted work in the TUI and the desktop app. \
             `dot-agent-deck docs troubleshooting-orchestration`, section \"Saved results and \
             reports\", says where the file is.\n"
        )
    );
    route::no_messages(&daemon, &successor, Duration::from_millis(500));
    assert!(
        fetch(&daemon, &successor, false)["messages"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "the successor fetches nothing"
    );
}

/// Scenario: Start each supported agent type with a daemon seed while it has sent no SessionStart, The seed must already be queued once and bound to that generation; Pi's GetSeed alias, which predates the receipt stream, is refused and leaves the seed queued; Codex, which runs under the deck's wrapper and is not typed into, receives zero bytes and a receiver takes its seed; the other panes fetch after their token-led doorbell without receiving typed content.
#[spec("inbox/route/004")]
#[test]
fn route_004_start_agent_seed_is_first_message_for_every_agent_type() {
    let daemon = daemon_unbound(&[]);
    for agent_type in ["claude_code", "open_code", "pi", "codex", "devin"] {
        let extra = json!({"seed":route::TASK,"agent_type":agent_type});
        let pane = route::start(&daemon, agent_type, extra);
        let messages = route::count(&daemon, &pane, 1);
        assert!(
            messages[0]["state"]
                .to_string()
                .to_ascii_lowercase()
                .contains("queued")
        );
        route::only_doorbells(&pane, &messages);
        if agent_type == "pi" {
            // PRD #1666 G10: a Pi generation is on the receipt stream, so the
            // get-seed alias an extension from before it used is refused: no
            // seed, the message stays queued for the receiver.
            let first = hook(&daemon, request(&pane, "get_seed"));
            assert!(first["seed"].is_null(), "Pi GetSeed is refused: {first}");
            let id = messages[0]["id"].as_str().unwrap();
            state(&daemon, &pane, id, "queued");
            assert!(!String::from_utf8_lossy(&bytes(&pane)).contains(route::TASK));
            continue;
        }
        if agent_type == "codex" {
            // PRD #1666 part 3, round 5-wake: a Codex pane runs under the
            // deck's wrapper, so the stand-in's profile is not selected, and
            // the deck does not type into Codex (its first stage commits). The
            // seed waits queued with nothing typed, and a receiver takes it.
            inbox::status(&daemon, &pane, "idle", "codex");
            unchanged(&pane, Duration::from_millis(1000));
            assert!(bytes(&pane).is_empty(), "the deck typed into Codex");
            let id = messages[0]["id"].as_str().unwrap();
            state(&daemon, &pane, id, "queued");
            let fetched = fetch(&daemon, &pane, true).to_string();
            assert!(
                fetched.contains(id) && fetched.contains("ROUTE-TASK-a971"),
                "{fetched}"
            );
            continue;
        }
        eprintln!("route_004: fetching the seed for {agent_type}");
        route::fetched(
            &daemon,
            &pane,
            messages[0]["id"].as_str().unwrap(),
            route::TASK,
            "",
        );
        route::count(&daemon, &pane, 1);
    }
}

/// Scenario: Start a daemon authoring agent with the dispatcher kind and no client seed. Exactly one bound inbox message contains the generated dispatcher instructions, with no seed bytes typed into its pane before any hook arrives.
#[spec("inbox/route/005")]
#[test]
fn route_005_daemon_authoring_seed_is_queued_without_readiness() {
    let daemon = daemon_unbound(&[]);
    let pane = route::start(&daemon, "author", json!({"authoring_kind":"dispatcher"}));
    let messages = route::count(&daemon, &pane, 1);
    assert!(bytes(&pane).is_empty());
    route::fetched(
        &daemon,
        &pane,
        messages[0]["id"].as_str().unwrap(),
        "one extra effector",
        "",
    );
    route::count(&daemon, &pane, 1);
}

/// Scenario: After a worker starts successfully, change its clear-enabled role command to a nonexistent executable and delegate again. The spawn failure reaches the orchestrator as one bound daemon-notice message, with no task content typed into any pane.
#[spec("inbox/route/006")]
#[test]
fn route_006_respawn_failure_posts_daemon_notice() {
    let daemon = daemon_unbound(&[]);
    let (orch, worker) = route::team(&daemon, true);
    let config = daemon.home.join(".dot-agent-deck.toml");
    let mut contents = std::fs::read_to_string(&config).unwrap();
    let start = contents.rfind("command = ").unwrap();
    let end = start + contents[start..].find('\n').unwrap();
    contents.replace_range(
        start..end,
        "command = 'inbox-route-missing-executable-6a83'",
    );
    std::fs::write(config, contents).unwrap();
    // PRD #1885: the edit is setup (a command that cannot start), approved as
    // the user would, so the delegate reaches the respawn this test is about.
    daemon.approve_project_trust(&daemon.home);
    let mut req = request(&orch, "delegate");
    req["task"] = json!(route::TASK);
    req["to"] = json!(["coder"]);
    req["timestamp"] = json!(chrono::Utc::now());
    hook(&daemon, req);
    route::notice(&daemon, &orch, "respawn");
    route::count(&daemon, &orch, 1);
    assert!(!String::from_utf8_lossy(&bytes(&worker)).contains(route::TASK));
}

/// Scenario: Start an agent over the attach socket with no pane open in this TUI, request configuration generation from its card and accept the dialog. Its pane becomes visible in typing mode and receives typed approval; this request and the daemon's config-generation verb each queue the target cwd's prompt, fetched after Idle without typed prompt content.
#[spec("inbox/route/007")]
#[test]
fn route_007_tui_config_generation_posts_bound_message() {
    let deck = common::TuiDeck::builder()
        .with_pty_size(180, 50)
        .with_env("DOT_AGENT_DECK_DOORBELL_TICK_MS", "25")
        .with_env("DOT_AGENT_DECK_DOORBELL_SCHEDULE_MS", "30000")
        .launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    let pane = route::start(&deck, "config-generator", json!({}));
    status(&deck, &pane, "session_start", "codex");
    deck.wait_for_absence("No active agents");
    status(&deck, &pane, "thinking", "codex");
    assert!(
        !deck.snapshot_grid().contains("ROUTE-AGENT-READY"),
        "precondition: the socket-started agent's pane is not open here"
    );
    deck.send_keys(b"g");
    deck.wait_for_string("[Yes]");
    deck.send_keys(b"\r");
    deck.wait_until_grid(
        "sent config opens the agent's pane in typing mode",
        |grid| grid.contains("ROUTE-AGENT-READY") && grid.contains("[Command Mode"),
    );
    let messages = route::count(&deck, &pane, 1);
    let cwd = common::agent_records_on(deck.attach_socket_path())
        .into_iter()
        .find(|record| record.id == pane.agent)
        .and_then(|record| record.cwd)
        .expect("the daemon knows the target cwd");
    let expected = dot_agent_deck::config_gen::config_gen_prompt(&cwd);
    let assert_body = |message: &serde_json::Value| {
        let text = message["text"].as_str().expect("rendered inbox body");
        let head = text.splitn(3, '\n').take(2).collect::<Vec<_>>().join("\n");
        let separator = if expected.ends_with('\n') { "" } else { "\n" };
        assert_eq!(message["bind_agent"], pane.agent);
        assert_eq!(
            text,
            format!(
                "{head}\n{expected}{separator}[end of dot-agent-deck message {}]",
                message["id"].as_str().unwrap()
            ),
            "received body must match config_gen_prompt for the daemon's target cwd"
        );
    };
    let with_bodies = attach(
        &deck,
        json!({"op":"list-inbox", "pane_id":pane.id, "bodies":true}),
    );
    assert_body(&with_bodies["inbox_messages"][0]);
    let generated = attach(
        &deck,
        json!({"op":"generate-config", "pane_id":pane.id, "expected_agent_id":pane.agent}),
    );
    assert_eq!(
        generated["ok"], true,
        "daemon must compose the same request: {generated}"
    );
    route::count(&deck, &pane, 2);
    let with_bodies = attach(
        &deck,
        json!({"op":"list-inbox", "pane_id":pane.id, "bodies":true}),
    );
    assert_body(&with_bodies["inbox_messages"][1]);
    assert!(
        bytes(&pane).is_empty(),
        "config-gen prompt must not be typed"
    );
    let id = messages[0]["id"].as_str().unwrap();
    route::fetch_enable(&pane);
    status(&deck, &pane, "idle", "codex");
    state(&deck, &pane, id, "acknowledged");
    let fetched_path = pane.capture.with_extension("fetches");
    // The CLI acknowledges before the stand-in records its returned output.
    // Observe that record itself, rather than racing its creation after ack.
    common::wait_for_file_containing(&fetched_path, ".dot-agent-deck.toml", WAIT)
        .expect("the in-pane CLI must record the fetched configuration instructions");
    let fetched = std::fs::read_to_string(fetched_path).unwrap();
    assert!(
        fetched.contains(".dot-agent-deck.toml"),
        "configuration instructions: {fetched}"
    );
    assert!(!String::from_utf8_lossy(&bytes(&pane)).contains(".dot-agent-deck.toml"));
    let retained = route::count(&deck, &pane, 2);
    assert_eq!(retained.len(), 2, "one inbox message per confirmed request");
    deck.send_keys(b"CONFIG-GEN-APPROVAL-7f3a2c\r");
    deck.wait_until_grid("approval reaches the focused agent", |grid| {
        grid.contains("SUBMITTED:CONFIG-GEN-APPROVAL-7f3a2c")
    });
}

/// Scenario: In separate runs leave a delegate Queued or Fetched past the accelerated undelivered deadline. For the Queued one the orchestrator receives one daemon-labelled inbox notice naming the message, worker, state and doorbell path, without pane text being typed; the Fetched one, which may have reached the worker, raises none. Replace another task's orchestrator before that deadline and require its successor to receive no stale notice while the worker's original task stays fetchable.
#[spec("orchestration/delegate/013")]
#[test]
fn delegate_013_silent_worker_surfaces_notice_in_orchestrator_pane() {
    route::undelivered(false);
    route::undelivered(true);
    assert_undelivered_notice_does_not_reach_successor_orchestrator();
}

fn assert_undelivered_notice_does_not_reach_successor_orchestrator() {
    let daemon = daemon_unbound(&[
        (route::UNDELIVERED_MS, "1500"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let record = common::agent_records_on(daemon.attach_socket())
        .into_iter()
        .find(|record| record.id == orch.agent)
        .unwrap();
    let posted = std::time::Instant::now();
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    assert!(route::messages(&daemon, &orch).is_empty());
    let stopped = attach(&daemon, json!({"op":"stop-agent","id":orch.agent}));
    assert_eq!(
        stopped["ok"], true,
        "stop only the original orchestrator: {stopped}"
    );
    let successor = route::start(
        &daemon,
        &orch.id,
        json!({"tab_membership":record.tab_membership}),
    );
    assert_ne!(successor.agent, orch.agent);
    assert!(
        posted.elapsed() < Duration::from_millis(1500),
        "successor must be ready before the original notice deadline"
    );
    assert!(
        !common::wait_until(Duration::from_secs(2), || {
            route::messages(&daemon, &successor).iter().any(|message| {
                message["bind_agent"] == successor.agent && message.to_string().contains(&id)
            }) || String::from_utf8_lossy(&bytes(&successor)).contains("has not reached the worker")
        }),
        "a stale undelivered notice reached the successor: {:?}",
        route::messages(&daemon, &successor)
    );
    state(&daemon, &worker, &id, "queued");
    route::fetched(&daemon, &worker, &id, route::TASK, "the orchestrator");
}

/// Scenario: Supersede an unacknowledged delegate with clear enabled, replacing its worker generation again. Only the successor's message is bound to the current worker and only its id appears in the eventual undelivered notice.
#[spec("orchestration/delegate/025")]
#[test]
fn delegate_025_superseded_generation_is_silent_while_new_watch_stays_armed() {
    route::superseded_generation();
}

/// Scenario: Leave a task Queued and then Fetched across two idle windows. No idle notice appears until the worker acknowledges it, after which the idle clock begins and one daemon notice reaches the orchestrator inbox.
#[spec("scheduler/idle-worker/026")]
#[test]
fn idle_worker_026_response_clocks_start_after_deferred_pointer() {
    route::idle_clock(26);
}

/// Scenario: Supersede an unacknowledged task with a newer one. The newer task starts no idle clock until its own acknowledgement; inbox samples completed within 250 ms of the acknowledgement request remain silent, then one bound idle notice reaches the orchestrator inbox.
#[spec("scheduler/idle-worker/027")]
#[test]
fn idle_worker_027_queued_delegate_clocks_start_after_its_pointer() {
    route::idle_clock(27);
}

/// Scenario: Acknowledge a task and report work-done before its idle timeout. The orchestrator receives the completion in its inbox and never a stale idle-worker notice.
#[spec("scheduler/idle-worker/028")]
#[test]
fn idle_worker_028_waiting_idle_report_is_dropped_after_work_done() {
    route::idle_clock(28);
}

/// Scenario: Complete a task before fetching its delegate message. Work-done reaches the orchestrator inbox and retires the unacknowledged task so no later undelivered notice is posted.
#[spec("scheduler/idle-worker/029")]
#[test]
fn idle_worker_029_waiting_silence_report_is_dropped_after_work_done() {
    route::resolved_unacked(false);
}

/// Scenario: Supersede an unacknowledged task before its notice deadline. The orchestrator receives only the newer task id in its undelivered notice; the old task produces no stale notice.
#[spec("scheduler/idle-worker/031")]
#[test]
fn idle_worker_031_a_waiting_went_quiet_report_is_dropped_when_a_newer_pointer_lands() {
    route::resolved_unacked(true);
}

/// Scenario: Report a delegated worker waiting for input and let its notice enter the orchestrator inbox. Acknowledge the task while that notice is queued; the same notice remains fetchable exactly once, independent of task acknowledgement.
#[spec("scheduler/idle-worker/030")]
#[test]
fn idle_worker_030_a_waiting_notice_survives_its_own_pointer_landing_while_it_waits() {
    route::idle_clock(30);
}

/// The worker's `inbox fetch` takes its task and may have printed it (on
/// receipts: issued and granted), and nothing acknowledges it yet.
fn fetched_unacknowledged(daemon: &common::DaemonProc, worker: &Pane, id: &str) {
    let reply = fetch(daemon, worker, false);
    assert!(
        reply["messages"]
            .as_array()
            .is_some_and(|messages| messages.iter().any(|m| m["id"] == id)),
        "the worker fetches the task: {reply}"
    );
}

/// The worker acknowledges `id` through the explicit ack route.
fn acknowledge(daemon: &common::DaemonProc, worker: &Pane, id: &str) {
    let mut ack = request(worker, "ack");
    ack["delivery_id"] = json!(id);
    let answer = hook(daemon, ack);
    assert_eq!(answer["delivery"], "acknowledged", "{answer}");
}

fn message_state(daemon: &common::DaemonProc, worker: &Pane, id: &str) -> serde_json::Value {
    listing(daemon, worker)["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == id)
        .map(|m| m["state"].clone())
        .unwrap_or_default()
}

/// Scenario: A worker's OpenCode receipt stream holds a delegated task queued behind a long turn, naming it in a fresh snapshot every keepalive. For ten seconds — past ack-wait × max_deliver and past the undelivered-notice deadline — the task is never repeated nor undeliverable and the orchestrator gets no notice; when the stream commits it, it is delivered and the orchestrator still hears nothing.
#[spec("inbox/route/013")]
#[test]
fn route_013_a_task_possessed_through_a_long_turn_raises_no_false_notice() {
    let daemon = daemon_unbound(&[
        ("DOT_AGENT_DECK_INBOX_ACK_WAIT_MS", "1500"),
        ("DOT_AGENT_DECK_INBOX_MAX_DELIVER", "2"),
        (route::UNDELIVERED_MS, "4500"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
        ("DOT_AGENT_DECK_INBOX_KEEPALIVE_MS", "300"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let mut stream = receipt_stream(&daemon, &worker);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    let handed = receipt_handout(&mut stream, &id);
    let written = possess_for(&mut stream, &handed, Duration::from_secs(10));
    assert!(
        !written
            .iter()
            .any(|w| w["messages"].as_array().is_some_and(|m| !m.is_empty())),
        "a possessed task is never repeated: {written:?}"
    );
    assert_eq!(message_state(&daemon, &worker, &id), "fetched");
    route::no_messages(&daemon, &orch, Duration::from_millis(300));
    receipt_control(
        &mut stream,
        json!({"committed": [{"id": id, "a": handed["a"], "e": handed["e"]}]}),
    );
    state(&daemon, &worker, &id, "acknowledged");
    route::no_messages(&daemon, &orch, Duration::from_millis(1200));
}

/// Scenario: A worker's `inbox fetch` takes a delegated task and may have printed it, then exits with nothing confirming it. No receiver takes the deck's marked repeat in time, so the task's delivery is uncertain and the orchestrator is told so. The worker then acknowledges it: the task is recorded as delivered and the orchestrator gets a correction naming the task, saying it reached the worker after all.
#[spec("inbox/route/010")]
#[test]
fn route_010_a_late_ack_after_the_repeats_ran_out_corrects_the_orchestrator() {
    let daemon = daemon_unbound(&[
        ("DOT_AGENT_DECK_INBOX_ACK_WAIT_MS", "1500"),
        ("DOT_AGENT_DECK_INBOX_KEEPALIVE_MS", "300"),
        (route::UNDELIVERED_MS, "4500"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    fetched_unacknowledged(&daemon, &worker, &id);
    route::notice(&daemon, &orch, "may or may not have reached the worker");
    acknowledge(&daemon, &worker, &id);
    state(&daemon, &worker, &id, "acknowledged");
    let correction = route::notice(&daemon, &orch, "after all").to_string();
    assert!(
        correction.contains(&id) && correction.contains("coder"),
        "the correction names the task and the worker's role: {correction}"
    );
}

/// Scenario: A worker leaves a delegated task queued past the deadline, so the orchestrator is told the task has not reached the worker. The worker's `inbox fetch` then takes it and the worker acknowledges it: the task is recorded as delivered, and the orchestrator gets exactly one correction naming the task and the worker's role, saying it reached the worker after all.
#[spec("inbox/route/011")]
#[test]
fn route_011_an_ack_after_the_not_reached_notice_corrects_the_orchestrator_once() {
    let daemon = daemon_unbound(&[
        ("DOT_AGENT_DECK_INBOX_ACK_WAIT_MS", "1500"),
        ("DOT_AGENT_DECK_INBOX_MAX_DELIVER", "100"),
        (route::UNDELIVERED_MS, "3000"),
        ("DOT_AGENT_DECK_WORKER_RESPONSE_TIMEOUT_MS", "0"),
    ]);
    let (orch, worker) = route::team(&daemon, false);
    let id = route::delegate(&daemon, &orch, route::TASK, false);
    let notice = route::notice(&daemon, &orch, "has not reached the worker").to_string();
    assert!(notice.contains(&id), "the notice names the task: {notice}");
    fetched_unacknowledged(&daemon, &worker, &id);
    acknowledge(&daemon, &worker, &id);
    state(&daemon, &worker, &id, "acknowledged");
    let correction = route::notice(&daemon, &orch, "after all").to_string();
    assert!(
        correction.contains(&id) && correction.contains("coder"),
        "the correction names the task and the worker's role: {correction}"
    );
    let corrections = || {
        route::messages(&daemon, &orch)
            .iter()
            .filter(|m| m["subject"] == "task delivered after all")
            .count()
    };
    assert!(
        !common::wait_until(Duration::from_millis(1500), || corrections() > 1),
        "one correction per task: {:?}",
        route::messages(&daemon, &orch)
    );
    assert_eq!(corrections(), 1);
}

/// Scenario: Start an agent with a seed too long to hand over whole while neither the agent's directory nor the deck's state directory can take the file the deck saves it to. The start must answer an error saying the first prompt was refused, and no agent may be left running without its task.
#[spec("inbox/route/012")]
#[test]
fn route_012_a_start_whose_seed_cannot_be_posted_leaves_no_agent() {
    let daemon = daemon_unbound(&[]);
    let cwd = daemon.home.join("unsavable");
    std::fs::create_dir_all(&cwd).unwrap();
    // A file where each spill directory's `.dot-agent-deck/` would go, so the
    // seed passes admission (its size and the deck's room) and then cannot be
    // saved once the agent has started.
    std::fs::write(cwd.join(".dot-agent-deck"), b"not a directory").unwrap();
    let state_dir = daemon.schedules_path.parent().unwrap().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(state_dir.join(".dot-agent-deck"), b"not a directory").unwrap();
    let seed = format!("ROUTE-012-UNSAVABLE-SEED {}", "x".repeat(64 * 1024));
    let reply = attach(
        &daemon,
        json!({"op":"start-agent", "command":"exec /bin/cat", "cwd":cwd, "rows":24,
        "cols":100, "env":[["DOT_AGENT_DECK_PANE_ID","unsavable"]],
        "display_name":"unsavable", "seed":seed}),
    );
    assert_eq!(reply["ok"], false, "a start that lost its seed: {reply}");
    assert!(
        reply.to_string().contains("first prompt"),
        "the refusal names the first prompt: {reply}"
    );
    let agents = || attach(&daemon, json!({"op":"list-agents"}));
    assert!(
        common::wait_until(Duration::from_secs(10), || {
            !agents().to_string().contains("unsavable")
        }),
        "no agent may stay without its task: {}",
        agents()
    );
}
