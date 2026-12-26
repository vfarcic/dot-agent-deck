//! PRD #2662 M9f: what a cluster deck's restart does to a team's open tasks
//! and unread reports: two daemon processes in turn, each with a registry and
//! an inbox of its own, on one state directory, with `cat` stand-ins that
//! keep their ids as adopted agents do.
#![cfg(unix)]

use std::path::Path;

use spec::spec;

use super::dispatch_lifecycle_tests::deck;
use super::report_tests::{Team, reply, team_on};
use super::*;
use crate::event::WorkDoneDisposition;
use crate::inbox::StateName;

/// The next daemon process of the deck in `dir`, with the same team.
fn process(dir: &Path) -> Team {
    let team = team_on(deck(), "restarted");
    let registry = Arc::clone(team.registry());
    team.registry()
        .inbox()
        .restore_team_work(dir, &|pane, agent| {
            registry.agent_is_live_on_pane(agent, pane)
        });
    team
}

fn waiting(team: &Team, pane: &str) -> Vec<(String, String)> {
    let messages = team.registry().inbox().list(pane);
    let waiting = messages
        .into_iter()
        .filter(|m| m.state == StateName::Queued);
    waiting.map(|m| (m.id.to_string(), m.subject)).collect()
}

/// Scenario: An orchestrator gave its worker a task. The deck restarts before the worker confirmed it: the worker still owes it, nothing is sent to the worker again, and the orchestrator is told by the task's id that it may not have arrived. Delegated again, the new task replaces it. When the worker had confirmed the task, the restart tells nobody anything.
#[spec("substrate/restart/071")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_071_an_open_task_outlives_the_deck_and_an_unconfirmed_one_is_reported() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let task = first.delegate("write it");
    drop(first);

    let second = process(dir.path());
    let inbox = second.registry().inbox();
    assert_eq!(
        inbox.open_tasks_of(&second.worker_pane),
        std::slice::from_ref(&task)
    );
    assert_eq!(waiting(&second, &second.worker_pane), []);
    let told = waiting(&second, &second.orch_pane);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].1, "a task may not have arrived");
    let again = second.delegate("write it, again");
    let open = inbox.open_tasks_of(&second.worker_pane);
    assert_eq!(open, std::slice::from_ref(&again), "{task} is replaced");
    second.acknowledge();
    inbox.keep_team_work();
    drop(second);

    let third = process(dir.path());
    let open = third.registry().inbox().open_tasks_of(&third.worker_pane);
    assert_eq!(open, [again]);
    assert_eq!(waiting(&third, &third.orch_pane), []);
}

/// Scenario: A worker reports its task and is told the report was taken; the orchestrator has not read it when the deck restarts, twice. Each time the report is in the orchestrator's inbox again under the same message id, and the worker running `work-done` again is told it was taken already, so it arrives once. After the orchestrator read it, a restart posts nothing.
#[spec("substrate/restart/072")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_072_a_report_is_posted_again_until_its_orchestrator_read_it() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let task = first.delegate("write it");
    first.acknowledge();
    let taken = reply(first.report_task(&task, "It is written.").await);
    assert_eq!(taken.disposition, WorkDoneDisposition::Accepted);
    let posted = waiting(&first, &first.orch_pane);
    assert_eq!(posted.len(), 1);
    let kept = crate::inbox_hub::unread_reports(dir.path());
    assert!(kept.contains(&posted[0].0), "saved before the answer");
    drop(first);

    for _ in 0..2 {
        let next = process(dir.path());
        assert_eq!(waiting(&next, &next.orch_pane), posted);
        let open = next.registry().inbox().open_tasks_of(&next.worker_pane);
        assert!(open.is_empty(), "{open:?}");
        let again = reply(next.report_task(&task, "It is written.").await);
        assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
        assert_eq!(waiting(&next, &next.orch_pane), posted);
    }

    let read = process(dir.path());
    let inbox = read.registry().inbox();
    inbox.test_take_acked(&read.orch_pane, &read.orch);
    inbox.keep_team_work();
    drop(read);
    let last = process(dir.path());
    assert_eq!(waiting(&last, &last.orch_pane), []);
}

/// Scenario: The deck restarts with a task open and a report unread, and neither the worker nor the orchestrator is there any more. Nothing is bound or posted for them, and nothing is kept.
#[spec("substrate/restart/072")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_072_nothing_is_kept_for_an_agent_that_is_gone() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let reported = first.delegate("one");
    reply(first.report_task(&reported, "Done.").await);
    first.delegate("two");
    drop(first);

    let next = team_on(deck(), "restarted");
    let inbox = next.registry().inbox();
    inbox.restore_team_work(dir.path(), &|_, _| false);
    assert!(inbox.open_tasks_of(&next.worker_pane).is_empty());
    assert_eq!(waiting(&next, &next.orch_pane), []);
    assert!(crate::inbox_hub::unread_reports(dir.path()).is_empty());
}
