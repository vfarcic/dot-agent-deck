use super::*;
use crate::interrupted_work::{ComesBack, RestoreReason};
use crate::retained_store::{AdoptedState, KeptState, OwnState};
use crate::work_journal::Refs;

const DECK: &str = "abcdefgh";
const OLD: &str = "runold";
const LIVE: &str = "runlive";

fn work(n: u64) -> WorkId {
    WorkId::parse(&format!("w-{DECK}-{n:016x}")).unwrap()
}

fn attempt(run: &str, agent: u64) -> AttemptId {
    AttemptId::new(run, agent).unwrap()
}

#[derive(Default)]
struct Journal {
    lines: Vec<Line>,
}

impl Journal {
    fn push(&mut self, run: &str, event: Event) -> &mut Self {
        let seq = self.lines.len() as u64 + 1;
        self.lines.push(Line {
            v: 1,
            seq,
            ts_ms: 1_000 * seq,
            run: run.to_string(),
            event,
        });
        self
    }

    fn delegated(&mut self, w: &WorkId, orch: &WorkId, task: &str) -> &mut Self {
        self.push(
            OLD,
            Event::Opened {
                work: w.clone(),
                launch: Launch::Delegation,
                parent: Some(orch.clone()),
                refs: Box::new(Refs {
                    task_id: Some(task.to_string()),
                    role: Some("coder".to_string()),
                    ..Refs::default()
                }),
                workspace: None,
            },
        )
    }

    fn started(&mut self, w: &WorkId, a: &AttemptId, pane: &str) -> &mut Self {
        let run = a.run().to_string();
        self.push(
            &run,
            Event::AttemptStarted {
                work: w.clone(),
                attempt: a.clone(),
                pane: pane.into(),
                agent: 1,
                role: None,
            },
        )
    }

    fn reported(&mut self, w: &WorkId, report: &str, task: Option<&str>, to: &WorkId) -> &mut Self {
        self.push(
            OLD,
            Event::Reported {
                work: w.clone(),
                report_id: report.to_string(),
                task_id: task.map(str::to_string),
                unit_id: None,
                destination: Destination::Inbox,
                to: Some(to.clone()),
            },
        )
    }

    fn closed(&mut self, w: &WorkId, how: CloseHow) -> &mut Self {
        self.push(
            LIVE,
            Event::Closed {
                work: w.clone(),
                how,
            },
        )
    }
}

fn kept(report_id: &str, state: KeptState) -> KeptReport {
    KeptReport {
        report_id: report_id.to_string(),
        run: OLD.to_string(),
        name: format!("{report_id}.md"),
        state,
        kept_until_ms: None,
    }
}

#[test]
fn an_unreported_delegation_is_owed_by_its_last_worker() {
    let (orch, task) = (work(1), work(2));
    let mut j = Journal::default();
    j.delegated(&task, &orch, "t-1")
        .started(&task, &attempt(OLD, 2), "pane-2");
    let owed = owed_tasks(&j.lines);
    assert_eq!(
        owed,
        vec![OwedTask {
            task_id: "t-1".into(),
            role: Some("coder".into()),
            work: task,
            orchestration: Some(orch),
            worker: attempt(OLD, 2),
        }]
    );
    assert!(owes_task(&j.lines, &attempt(OLD, 2)));
    assert!(!owes_task(&j.lines, &attempt(OLD, 3)));
}

#[test]
fn a_reported_task_is_not_owed() {
    let (orch, task) = (work(1), work(2));
    let mut j = Journal::default();
    j.delegated(&task, &orch, "t-1")
        .started(&task, &attempt(OLD, 2), "pane-2")
        .reported(&task, "r-1", Some("t-1"), &orch);
    assert!(owed_tasks(&j.lines).is_empty());
}

#[test]
fn a_newer_task_to_the_same_pane_supersedes_the_older_one() {
    let (orch, first, second) = (work(1), work(2), work(3));
    let mut j = Journal::default();
    j.delegated(&first, &orch, "t-1")
        .started(&first, &attempt(OLD, 2), "pane-2")
        .delegated(&second, &orch, "t-2")
        .started(&second, &attempt(OLD, 2), "pane-2");
    let owed: Vec<String> = owed_tasks(&j.lines)
        .into_iter()
        .map(|task| task.task_id)
        .collect();
    assert_eq!(owed, vec!["t-2".to_string()]);
}

#[test]
fn a_task_carried_over_after_a_newer_delegation_does_not_supersede_it() {
    let (orch, first, second) = (work(1), work(2), work(3));
    let mut j = Journal::default();
    // T1 before the restart; T2 delegated to the restored worker while a
    // relink was between its read and its binding; then T1's carried row.
    j.delegated(&first, &orch, "t-1")
        .started(&first, &attempt(OLD, 2), "pane-2")
        .delegated(&second, &orch, "t-2")
        .started(&second, &attempt(LIVE, 7), "pane-9")
        .started(&first, &attempt(LIVE, 7), "pane-9");
    let owed: Vec<String> = owed_tasks(&j.lines)
        .into_iter()
        .map(|task| task.task_id)
        .collect();
    assert_eq!(owed, vec!["t-2".to_string()]);
}

#[test]
fn a_restore_close_leaves_the_task_owed_but_a_pane_close_settles_it() {
    let (orch, task) = (work(1), work(2));
    let mut restored = Journal::default();
    restored
        .delegated(&task, &orch, "t-1")
        .started(&task, &attempt(OLD, 2), "pane-2")
        .closed(&task, CloseHow::Restored);
    assert_eq!(owed_tasks(&restored.lines).len(), 1);

    let mut closed = Journal::default();
    closed
        .delegated(&task, &orch, "t-1")
        .started(&task, &attempt(OLD, 2), "pane-2")
        .closed(&task, CloseHow::PaneClosed);
    assert!(owed_tasks(&closed.lines).is_empty());
}

#[test]
fn the_successor_started_under_a_delegation_owes_it() {
    let (orch, task) = (work(1), work(2));
    let mut j = Journal::default();
    j.delegated(&task, &orch, "t-1")
        .started(&task, &attempt(OLD, 2), "pane-2")
        .started(&task, &attempt(LIVE, 7), "pane-9");
    let owed = owed_tasks(&j.lines);
    assert_eq!(owed.len(), 1);
    assert_eq!(owed[0].worker, attempt(LIVE, 7));
}

#[test]
fn only_unread_reports_left_for_a_gone_caller_or_set_aside_count_as_kept() {
    let (orch, other, task) = (work(1), work(5), work(2));
    let mut j = Journal::default();
    j.reported(&task, "r-unread", Some("t-1"), &orch)
        .reported(&task, "r-acked", Some("t-2"), &orch)
        .reported(&task, "r-pinned-own", Some("t-3"), &orch)
        .reported(&task, "r-elsewhere", Some("t-4"), &other)
        .reported(&task, "r-recovered", Some("t-5"), &orch);
    let store = vec![
        kept("r-unread", KeptState::Adopted(AdoptedState::Pinned)),
        kept("r-acked", KeptState::Adopted(AdoptedState::Acknowledged)),
        kept("r-pinned-own", KeptState::Own(Some(OwnState::Pinned))),
        kept("r-elsewhere", KeptState::Adopted(AdoptedState::Pinned)),
        kept("r-recovered", KeptState::Own(Some(OwnState::Recovered(5)))),
    ];
    assert_eq!(kept_reports_for(&j.lines, &store, &orch), 2);
    assert_eq!(kept_reports_for(&j.lines, &store, &other), 1);
    assert_eq!(kept_reports_for(&j.lines, &[], &orch), 0);
}

/// The lineage walk counts at most `MAX_LINEAGE` works, the reader's own
/// included, even when one work was restored from more works than are left.
#[test]
fn kept_reports_follow_at_most_max_lineage_works() {
    let reader = work(1);
    let now = attempt(LIVE, 1);
    let mut j = Journal::default();
    j.started(&reader, &now, "p1");
    let mut store = Vec::new();
    for n in 0..(MAX_LINEAGE as u64 + 10) {
        let earlier = work(100 + n);
        j.push(
            LIVE,
            Event::AttemptRestored {
                work: earlier.clone(),
                from: attempt(OLD, 100 + n),
                to: now.clone(),
                how: crate::work_journal::RestoredHow::Resumed,
                session: None,
                auto: false,
            },
        );
        let report = format!("r-{n}");
        j.reported(&work(9), &report, None, &earlier);
        store.push(kept(&report, KeptState::Adopted(AdoptedState::Pinned)));
    }
    assert_eq!(kept_reports_for(&j.lines, &store, &reader), MAX_LINEAGE - 1);
}

#[test]
fn the_kept_reports_sentence_counts_them() {
    assert_eq!(kept_reports_sentence(0), "");
    assert!(kept_reports_sentence(1).starts_with(" 1 report sent to you"));
    assert!(kept_reports_sentence(3).starts_with(" 3 reports sent to you"));
    assert!(kept_reports_sentence(3).contains("dot-agent-deck interrupted show"));
}

#[test]
fn an_idle_clear_worker_starting_over_loses_nothing() {
    assert!(ComesBack::start_over(RestoreReason::ClearWorker).loses_nothing());
    assert!(!ComesBack::start_over(RestoreReason::NoSessionId).loses_nothing());
}

fn launch(work: &WorkId, attempt: &AttemptId, role: Option<&str>, start: bool) -> LaunchRecord {
    LaunchRecord {
        v: crate::launch_records::SCHEMA_VERSION,
        work: work.clone(),
        attempt: attempt.clone(),
        command: None,
        shell: None,
        agent_type: None,
        cwd: Some("/abs/folder".into()),
        cwd_moved_from: None,
        cwd_identity: None,
        name: Some(format!("name-{}", attempt.as_str().replace('/', "-"))),
        role: role.map(str::to_string),
        orchestration: role.map(|_| "team".to_string()),
        orchestration_id: role.map(|_| "team-1".to_string()),
        ts_ms: 1,
        pid: None,
        pid_start: None,
        launch_nonce: None,
        outside_launcher: false,
        seat: role.map(|_| crate::launch_records::RoleSeat {
            role_index: usize::from(!start),
            is_start_role: start,
            orchestration_cwd: None,
            display_title: None,
        }),
    }
}

fn dispatched(j: &mut Journal, w: &WorkId, parent: &WorkId, unit: &str, caller: &AttemptId) {
    j.push(
        OLD,
        Event::Opened {
            work: w.clone(),
            launch: Launch::Dispatch,
            parent: Some(parent.clone()),
            refs: Box::new(Refs {
                unit_id: Some(unit.to_string()),
                unit_name: Some("fix-login".to_string()),
                caller: Some(caller.clone()),
                ..Refs::default()
            }),
            workspace: None,
        },
    );
}

#[test]
fn a_restored_worker_is_told_its_pane_role_orchestrator_and_owed_task() {
    let (orch, task) = (work(1), work(2));
    let (boss, coder) = (attempt(OLD, 1), attempt(OLD, 2));
    let mut j = Journal::default();
    j.started(&orch, &boss, "pane-1")
        .started(&orch, &coder, "pane-2")
        .delegated(&task, &orch, "t-1")
        .started(&task, &coder, "pane-2");
    let records = [
        launch(&orch, &boss, Some("lead"), true),
        launch(&orch, &coder, Some("coder"), false),
    ];
    let record_of = |a: &AttemptId| records.iter().find(|r| r.attempt == *a).cloned();
    let said = restart_facts(&j.lines, &records[1], "new-pane-2", &record_of).unwrap();
    for fact in [
        "`new-pane-2`",
        "`coder`",
        "`team`",
        "`lead`",
        "`t-1`",
        "work-done",
    ] {
        assert!(said.contains(fact), "{fact}: {said}");
    }
    let said = restart_facts(&j.lines, &records[0], "new-pane-1", &record_of).unwrap();
    for fact in ["`new-pane-1`", "`lead`", "`team`", "`t-1`", "`coder` role"] {
        assert!(said.contains(fact), "{fact}: {said}");
    }
    assert!(!said.contains("You report to"), "no superior: {said}");
}

#[test]
fn a_worker_whose_task_was_reported_is_told_it_owes_none() {
    let (orch, task) = (work(1), work(2));
    let (boss, coder) = (attempt(OLD, 1), attempt(OLD, 2));
    let mut j = Journal::default();
    j.started(&orch, &boss, "pane-1")
        .started(&orch, &coder, "pane-2")
        .delegated(&task, &orch, "t-1")
        .started(&task, &coder, "pane-2")
        .reported(&task, "r-1", Some("t-1"), &orch);
    let records = [
        launch(&orch, &boss, Some("lead"), true),
        launch(&orch, &coder, Some("coder"), false),
    ];
    let record_of = |a: &AttemptId| records.iter().find(|r| r.attempt == *a).cloned();
    let said = restart_facts(&j.lines, &records[1], "new-pane-2", &record_of).unwrap();
    assert!(said.contains("You owe no task"), "{said}");
    assert!(!said.contains("t-1"), "{said}");
    let said = restart_facts(&j.lines, &records[0], "new-pane-1", &record_of).unwrap();
    assert!(said.contains("No task you delegated"), "{said}");
}

#[test]
fn a_restored_unit_is_told_its_unit_id_and_dispatcher_by_name() {
    let (caller_work, unit_work) = (work(1), work(2));
    let (dispatcher, unit) = (attempt(OLD, 1), attempt(OLD, 2));
    let mut j = Journal::default();
    j.started(&caller_work, &dispatcher, "pane-1");
    dispatched(&mut j, &unit_work, &caller_work, "u-1", &dispatcher);
    j.started(&unit_work, &unit, "pane-2");
    let records = [
        launch(&caller_work, &dispatcher, None, false),
        launch(&unit_work, &unit, None, false),
    ];
    let record_of = |a: &AttemptId| records.iter().find(|r| r.attempt == *a).cloned();
    let said = restart_facts(&j.lines, &records[1], "new-pane-2", &record_of).unwrap();
    for fact in [
        "`new-pane-2`",
        "`fix-login`",
        "`u-1`",
        "`name-runold-1`",
        "dispatcher",
        "work-done",
    ] {
        assert!(said.contains(fact), "{fact}: {said}");
    }
    // Its dispatcher is a plain agent, told nothing more.
    assert_eq!(
        restart_facts(&j.lines, &records[0], "new-pane-1", &record_of),
        None
    );
    // Without the dispatcher's record, it is still told where its report goes.
    let said = restart_facts(&j.lines, &records[1], "p", &|_| None).unwrap();
    assert!(
        said.contains("Its report goes to its dispatcher."),
        "{said}"
    );
}
