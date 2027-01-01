//! PRD #2662 M9f: what a cluster deck's restart does to a team's open tasks
//! and unread reports: two daemon processes in turn, each with a registry and
//! an inbox of its own, on one state directory, with `cat` stand-ins that
//! keep their ids as adopted agents do.
#![cfg(unix)]

use std::path::Path;

use spec::spec;

use super::dispatch_lifecycle_tests::{Deck, deck, dispatch_single, rows, spawn_cat};
use super::report_tests::{Team, reply, team_on};
use super::*;
use crate::event::{WorkDoneDisposition, WorkDoneMode};
use crate::inbox::StateName;

/// The next daemon process of the deck in `dir`, with the same team.
fn process(dir: &Path) -> Team {
    let team = team_on(deck(), "restarted");
    let registry = Arc::clone(team.registry());
    let orchestrators = [crate::inbox::Recipient::bound(&team.orch_pane, &team.orch)];
    team.registry().inbox().restore_team_work(
        dir,
        &orchestrators,
        &|pane, agent| registry.agent_is_live_on_pane(agent, pane),
        &|_, _| false,
        &HashMap::new(),
    );
    team
}

impl Team {
    /// [`Self::delegate`], with the task on the volume.
    fn delegate_saved(&self, text: &str) -> String {
        let task = self.delegate(text);
        self.registry().inbox().keep_team_work();
        task
    }

    /// A task of the worker's that is not posted yet.
    fn coming(&self) -> crate::report_recovery::TaskBinding {
        crate::report_recovery::TaskBinding {
            worker_pane: self.worker_pane.clone(),
            worker_agent: self.worker.clone(),
            instance: Some(self.instance.clone()),
            role: "coder".into(),
            orchestrator: Some(crate::inbox::Recipient::bound(&self.orch_pane, &self.orch)),
            arm_id: None,
            seq: None,
        }
    }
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
    let task = first.delegate_saved("write it");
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
    let kept = crate::inbox_hub::unread_messages(dir.path());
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
    first.delegate_saved("two");
    drop(first);

    let next = team_on(deck(), "restarted");
    let inbox = next.registry().inbox();
    inbox.restore_team_work(
        dir.path(),
        &[],
        &|_, _| false,
        &|_, _| false,
        &HashMap::new(),
    );
    assert!(inbox.open_tasks_of(&next.worker_pane).is_empty());
    assert_eq!(waiting(&next, &next.orch_pane), []);
    assert!(crate::inbox_hub::unread_messages(dir.path()).is_empty());
}

/// Scenario: The deck saves a task and dies before its worker is sent it. After the restart the worker owes it, and the orchestrator is told that it may not have arrived. Where the task cannot be saved, that is an error and nothing is kept of it, and the next save writes what there is.
#[spec("substrate/restart/074")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_074_a_task_is_saved_before_its_worker_can_have_it() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let inbox = first.registry().inbox();
    let task = inbox.mint_id().to_string();
    assert_eq!(inbox.save_coming_task(&task, first.coming()), Ok(()));
    drop(first);

    let second = process(dir.path());
    let inbox = second.registry().inbox();
    let open = inbox.open_tasks_of(&second.worker_pane);
    assert_eq!(open, std::slice::from_ref(&task));
    assert_eq!(waiting(&second, &second.worker_pane), []);
    let told = waiting(&second, &second.orch_pane);
    assert_eq!(told[0].1, "a task may not have arrived");

    // A folder where the file goes: it cannot be written.
    let file = dir.path().join("team-work.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("x")).unwrap();
    let lost = inbox.mint_id().to_string();
    assert!(inbox.save_coming_task(&lost, second.coming()).is_err());
    std::fs::remove_dir_all(&file).unwrap();
    inbox.keep_team_work();
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(kept.contains(&task) && !kept.contains(&lost), "{kept}");
}

/// Scenario: A worker is busy with a task it confirmed when the deck saves the next one for it and dies before the two are swapped. After the restart the worker owes the new task, and the orchestrator is told that it may not have arrived.
#[spec("substrate/restart/074")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_074_a_task_being_handed_out_wins_over_the_older_one() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let older = first.delegate_saved("write it");
    first.acknowledge();
    let inbox = first.registry().inbox();
    // Whichever sorts first must not matter: here it is the older one.
    let newer = std::iter::repeat_with(|| inbox.mint_id().to_string())
        .find(|id| *id > older)
        .unwrap();
    inbox.save_coming_task(&newer, first.coming()).unwrap();
    drop(first);

    let second = process(dir.path());
    let open = second.registry().inbox().open_tasks_of(&second.worker_pane);
    assert_eq!(open, std::slice::from_ref(&newer));
    let told = waiting(&second, &second.orch_pane);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].1, "a task may not have arrived");
}

/// Scenario: The deck saves two tasks at once. The one that waits for its turn is not in what the other writes, so a save that then fails leaves nothing of its task in the file.
#[spec("substrate/restart/074")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_074_a_task_waiting_to_be_saved_is_in_no_other_save() {
    let dir = crate::test_temp::tempdir().unwrap();
    let team = process(dir.path());
    let inbox = team.registry().inbox();
    let id = inbox.mint_id().to_string();
    std::thread::scope(|scope| {
        let saving = inbox.hold_team_work_for_test();
        let waits = scope.spawn(|| inbox.save_coming_task(&id, team.coming()));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!inbox.team_work_for_test().contains(&id));
        drop(saving);
        waits.join().unwrap().unwrap();
    });
    assert!(inbox.team_work_for_test().contains(&id));
}

/// Scenario: The file with a deck's open tasks cannot be read when the deck comes back. It is kept as it was under another name, the orchestrator gets one message to ask its workers what they have, and the deck saves its tasks again from then on.
#[spec("substrate/restart/075")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_075_an_unreadable_task_file_is_kept_and_the_orchestrator_told() {
    let dir = crate::test_temp::tempdir().unwrap();
    std::fs::write(dir.path().join("team-work.json"), "{\"tasks\": [{\"id\"").unwrap();
    let team = process(dir.path());
    let told = waiting(&team, &team.orch_pane);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].1, "open tasks may be lost");
    let kept = std::fs::read_dir(dir.path()).unwrap().find_map(|entry| {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        name.starts_with("team-work.unreadable-")
            .then(|| std::fs::read_to_string(entry.path()).unwrap())
    });
    assert_eq!(kept.as_deref(), Some("{\"tasks\": [{\"id\""));

    let task = team.delegate_saved("write it");
    team.acknowledge();
    team.registry().inbox().keep_team_work();
    drop(team);
    let next = process(dir.path());
    let open = next.registry().inbox().open_tasks_of(&next.worker_pane);
    assert_eq!(open, [task]);
    assert_eq!(waiting(&next, &next.orch_pane), told, "not read yet");
}

/// The dispatcher's pane in the tests of a dispatched unit.
const BOSS: &str = "boss";

/// The next daemon process of the deck in `dir`, whose dispatcher and unit,
/// dispatched by the first of them, kept their ids.
async fn units(dir: &Path, unit: Option<&str>) -> (Deck, String) {
    let deck = deck();
    let boss = spawn_cat(&deck.registry, BOSS);
    if let Some(pane) = unit {
        spawn_cat(&deck.registry, pane);
    }
    crate::team_restore::restore_work(&deck.registry, dir, &[]);
    let pane = match unit {
        Some(pane) => pane.to_string(),
        None => {
            let started = dispatch_single(&deck, "widget", BOSS, &boss).await;
            started.delivery_pane_id
        }
    };
    (deck, pane)
}

/// What waits for the agent in `pane`: ids, not only that there is something.
fn mail(deck: &Deck, pane: &str) -> Vec<(String, String)> {
    let messages = deck.registry.inbox().list(pane);
    let waiting = messages
        .into_iter()
        .filter(|m| m.state == StateName::Queued);
    waiting.map(|m| (m.id.to_string(), m.subject)).collect()
}

async fn report(deck: &Deck, pane: &str, text: &str) -> crate::event::WorkDoneTaskReply {
    let agent = deck.registry.pane_current_agent_id(pane).unwrap();
    let facts = deck.registry.attest_facts(&agent).unwrap_or_default();
    let done = crate::task_completion::complete_with_state(
        &crate::state::AppState::default(),
        &deck.registry,
        crate::task_completion::CompletionRequest {
            pane_id: pane.to_string(),
            mode: WorkDoneMode::Terminal,
            report: text.to_string(),
        },
        &crate::hook_provenance::Provenance::Attested {
            agent_id: agent,
            facts,
        },
    )
    .await;
    reply(done)
}

/// Scenario: An agent is dispatched with a task, and the deck restarts, twice, before the agent fetched it. Each time the task waits for the agent again, once and under the id it had. After the agent confirmed it, a restart brings nothing back.
#[spec("substrate/restart/076")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_076_a_first_task_waits_again_until_its_agent_confirmed_it() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (first, pane) = units(dir.path(), None).await;
    let task = mail(&first, &pane);
    assert_eq!(task.len(), 1, "{task:?}");
    drop(first);
    for _ in 0..2 {
        let (next, _) = units(dir.path(), Some(&pane)).await;
        assert_eq!(mail(&next, &pane), task);
    }

    let (read, _) = units(dir.path(), Some(&pane)).await;
    let agent = read.registry.pane_current_agent_id(&pane).unwrap();
    read.registry.inbox().test_take_acked(&pane, &agent);
    read.registry.inbox().keep_team_work();
    drop(read);
    let (last, _) = units(dir.path(), Some(&pane)).await;
    assert_eq!(mail(&last, &pane), []);
    assert_eq!(
        report(&last, &pane, "Done.").await.disposition,
        WorkDoneDisposition::Accepted
    );
}

/// Scenario: A worker with an open task and a dispatched agent that has not reported end while the deck is away, and the deck that comes back sees both ends before it takes back what they owed. The orchestrator gets one message, naming the task, and the dispatcher one, naming the unit; the next restart tells neither again.
#[spec("substrate/restart/085")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_085_an_end_seen_before_the_work_is_taken_back_is_told() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let task = first.delegate("write it");
    first.acknowledge();
    first.registry().inbox().keep_team_work();
    drop(first);
    let mut told = Vec::new();
    for _ in 0..2 {
        let next = team_on(deck(), "restarted");
        let registry = next.registry();
        registry.mark_exited_for_test(&next.worker);
        crate::team_restore::restore_work(registry, dir.path(), &[]);
        let bodies = registry.inbox().bodies_for_test(&next.orch_pane);
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!(bodies[0].1.contains(&task), "{bodies:?}");
        told.push(waiting(&next, &next.orch_pane));
    }
    assert_eq!(told[0], told[1], "the same message");

    let dir = crate::test_temp::tempdir().unwrap();
    let (first, pane) = units(dir.path(), None).await;
    drop(first);
    let mut told = Vec::new();
    for _ in 0..3 {
        let next = deck();
        spawn_cat(&next.registry, BOSS);
        let unit = spawn_cat(&next.registry, &pane);
        next.registry.mark_exited_for_test(&unit);
        crate::team_restore::restore_work(&next.registry, dir.path(), &[]);
        let bodies = next.registry.inbox().bodies_for_test(BOSS);
        assert_eq!(bodies.len(), 1, "{bodies:?}");
        assert!(bodies[0].1.contains("without reporting"), "{bodies:?}");
        told.push(mail(&next, BOSS));
    }
    assert_eq!(told[0], told[1], "the same message");
    assert_eq!(told[1], told[2], "the same message");
}

/// Scenario: A dispatched agent's report is being taken in when the deck dies: the unit was marked as finished, and the report was not saved yet. After the restart the agent runs `work-done` again, and its dispatcher gets the report, once.
#[spec("substrate/restart/077")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_077_a_report_cut_off_by_the_restart_can_be_sent_again() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (first, pane) = units(dir.path(), None).await;
    let marked = crate::task_completion::PAUSE_MARKED;
    let (reached, release) = first.registry.pause_at_for_test(marked);
    // What is on the volume while the report is taken in.
    let dies = async {
        reached.await.unwrap();
        let left = left_in(dir.path());
        release.send(()).unwrap();
        left
    };
    let (_, left) = tokio::join!(report(&first, &pane, "It is done."), dies);

    let (next, _) = units(left.path(), Some(&pane)).await;
    assert_eq!(
        report(&next, &pane, "It is done.").await.disposition,
        WorkDoneDisposition::Accepted
    );
    assert_eq!(mail(&next, BOSS).len(), 1);
}

/// Scenario: A dispatched agent reports, and the deck restarts before its dispatcher read the report. The agent running `work-done` again is told the report was taken already, and nothing is added. It then sends a corrected report, which its dispatcher gets as an update. After another restart both are answered as taken, and each still waits once under its own id.
#[spec("substrate/restart/078")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_078_a_finished_unit_is_answered_and_can_correct_its_report() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (first, pane) = units(dir.path(), None).await;
    let taken = report(&first, &pane, "It is done.").await;
    assert_eq!(taken.disposition, WorkDoneDisposition::Accepted);
    let posted = mail(&first, BOSS);
    assert_eq!(posted.len(), 1);
    drop(first);

    let (second, _) = units(dir.path(), Some(&pane)).await;
    assert!(
        second
            .registry
            .dispatched_units()
            .live()
            .all(|u| u.is_reported())
    );
    let again = report(&second, &pane, "It is done.").await;
    assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
    assert_eq!(again.report_id, taken.report_id);
    assert_eq!(mail(&second, BOSS), posted);
    let update = report(&second, &pane, "It is done, and tested.").await;
    assert_eq!(update.disposition, WorkDoneDisposition::Accepted);
    assert_eq!(update.update, Some(1));
    let both = mail(&second, BOSS);
    assert_eq!(both.len(), 2);
    drop(second);

    let (third, _) = units(dir.path(), Some(&pane)).await;
    for text in ["It is done.", "It is done, and tested."] {
        let again = report(&third, &pane, text).await;
        assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
    }
    let mut left = mail(&third, BOSS);
    left.sort();
    let mut both = both;
    both.sort();
    assert_eq!(left, both);
}

/// What is on the volume in `dir` now, for a deck that dies here.
fn left_in(dir: &Path) -> tempfile::TempDir {
    let left = crate::test_temp::tempdir().unwrap();
    for file in std::fs::read_dir(dir).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), left.path().join(file.file_name())).unwrap();
    }
    left
}

/// The ids of the finished units the file in `dir` holds.
fn finished(dir: &Path) -> Vec<String> {
    let mut ids: Vec<_> = crate::inbox_hub::finished_units(dir).into_iter().collect();
    ids.sort();
    ids
}

/// Scenario: The deck's own task that takes in a report stops halfway: once before the report is posted and once after. The deck settles it and tells the agent it was accepted. A deck that dies right after that answer posts the report to the dispatcher again and answers the agent's `work-done` as taken.
#[spec("substrate/restart/079")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_079_a_report_the_deck_recovered_is_saved_before_its_answer() {
    use crate::task_completion::{FAULT_COMMIT_RETURNED, FAULT_MARKED};
    for seam in [FAULT_MARKED, FAULT_COMMIT_RETURNED] {
        let dir = crate::test_temp::tempdir().unwrap();
        let (first, pane) = units(dir.path(), None).await;
        first
            .registry
            .inject_fault_for_test(seam, TestFault::Panic("injected-079"));
        let taken = report(&first, &pane, "It is done.").await;
        let left = left_in(dir.path());
        assert_eq!(taken.disposition, WorkDoneDisposition::Accepted, "{seam}");
        let posted = mail(&first, BOSS);

        let (next, _) = units(left.path(), Some(&pane)).await;
        assert_eq!(mail(&next, BOSS), posted, "{seam}");
        let again = report(&next, &pane, "It is done.").await;
        assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
    }
}

/// Scenario: A dispatched agent reported, and its pane is restarted. The deck dies while the new agent takes the pane over. After the deck's restart the new agent's `work-done` with the same report is answered as taken, and a corrected one reaches the dispatcher as an update.
#[spec("substrate/restart/080")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_080_a_finished_unit_is_answered_on_the_agent_that_took_its_pane_over() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (first, pane) = units(dir.path(), None).await;
    report(&first, &pane, "It is done.").await;
    let (reached, release) = first
        .registry
        .pause_at_sync_for_test(PAUSE_RESPAWN_BEFORE_PUBLISH);
    let restarting = {
        let (registry, pane) = (Arc::clone(&first.registry), pane.clone());
        tokio::spawn(async move { registry.respawn_agent_for_pane(&pane, "cat").await })
    };
    tokio::task::spawn_blocking(move || reached.recv_timeout(std::time::Duration::from_secs(10)))
        .await
        .unwrap()
        .unwrap();
    // A save in the middle of the restart keeps the outcome, too.
    first.registry.inbox().keep_team_work();
    let left = left_in(dir.path());
    release.send(()).unwrap();
    let successor = restarting.await.unwrap().unwrap();
    // The unit moved to the new agent; the file with its outcome did not.
    std::fs::copy(
        dir.path().join("dispatched-units.json"),
        left.path().join("dispatched-units.json"),
    )
    .unwrap();

    let next = deck();
    spawn_cat(&next.registry, BOSS);
    // Ids count up, so the pane's second agent here has the saved id.
    let predecessor = spawn_cat(&next.registry, &pane);
    next.registry.close_agent(&predecessor).unwrap();
    assert_eq!(spawn_cat(&next.registry, &pane), successor);
    crate::team_restore::restore_work(&next.registry, left.path(), &[]);
    let again = report(&next, &pane, "It is done.").await;
    assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
    let update = report(&next, &pane, "It is done, and tested.").await;
    assert_eq!(update.disposition, WorkDoneDisposition::Accepted);
    assert_eq!(update.update, Some(1));
}

/// Scenario: Two dispatched agents reported, and one is closed. The file on the deck's volume then holds the outcome of the open one only. A save after the deck let go of its agents to stop still has it.
#[spec("substrate/restart/081")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_081_a_closed_units_outcome_leaves_the_file() {
    let dir = crate::test_temp::tempdir().unwrap();
    let (deck, open) = units(dir.path(), None).await;
    let boss = deck.registry.pane_current_agent_id(BOSS).unwrap();
    let closed = dispatch_single(&deck, "gadget", BOSS, &boss).await;
    let closed = closed.delivery_pane_id;
    report(&deck, &open, "It is done.").await;
    report(&deck, &closed, "It is done, too.").await;
    assert_eq!(finished(dir.path()).len(), 2);

    let agent = deck.registry.pane_current_agent_id(&closed).unwrap();
    let records = deck.registry.agent_records();
    let record = records.iter().find(|record| record.id == agent);
    let state = Arc::new(tokio::sync::RwLock::new(crate::state::AppState::default()));
    crate::daemon_protocol::stop_agent_steps(
        &agent,
        record,
        Some(&closed),
        &deck.registry,
        &state,
        &tokio::sync::broadcast::channel(16).0,
        crate::dispatched_units::EndReason::Stopped,
    )
    .await
    .unwrap();
    let left: Vec<_> = {
        let units = deck.registry.dispatched_units();
        units.live().map(|unit| unit.id.clone()).collect()
    };
    assert_eq!(left.len(), 1);
    assert_eq!(finished(dir.path()), left);

    deck.registry.shutdown_all();
    deck.registry.inbox().check_team_work().unwrap();
    assert!(finished(dir.path()).contains(&left[0]));
}

/// Fill the inbox of `(pane, agent)` with messages that are not kept.
fn fill(registry: &AgentPtyRegistry, pane: &str, agent: &str) {
    let to = crate::inbox::Recipient::bound(pane, agent);
    let inbox = registry.inbox();
    while inbox.post_notice(to.clone(), "filler", "x").is_ok() {}
}

/// [`fill`], and every other inbox until the deck holds what it may.
fn fill_deck(registry: &AgentPtyRegistry, pane: &str, agent: &str) {
    use crate::inbox::{PostError, Recipient};
    fill(registry, pane, agent);
    for other in 0.. {
        let to = Recipient {
            pane_id: format!("other-{other}"),
            agent_id: None,
        };
        let posted =
            std::iter::repeat_with(|| registry.inbox().post_notice(to.clone(), "filler", "x"));
        let refused = posted.into_iter().find_map(Result::err);
        if matches!(refused, Some(PostError::DeckFull { .. })) {
            return;
        }
    }
}

/// How many messages called `subject` wait in `pane`.
fn count(registry: &AgentPtyRegistry, pane: &str, subject: &str) -> usize {
    let messages = registry.inbox().list(pane).into_iter();
    messages
        .filter(|m| m.state == StateName::Queued && m.subject == subject)
        .count()
}

const BLOCKED: &str = "worker blocked by a usage limit";
const NOT_STARTED: &str = "worker did not start";

/// Scenario: An orchestrator's inbox is full when its worker is stopped by a provider limit, once with a task of this deck process and once with one from before a restart. The notice waits for room: when the orchestrator has read its messages it gets the notice, once, however often the worker is reported blocked. A deck that stops before there was room tells it after the restart.
#[spec("substrate/restart/083")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_083_a_block_a_full_inbox_refused_is_told_once_there_is_room() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    first.delegate_saved("write it");
    first.acknowledge();
    let registry = first.registry();
    registry.inbox().keep_team_work();
    let before = left_in(dir.path());
    let armed = registry
        .arm_outstanding_delegation(
            &first.worker_pane,
            "coder",
            &first.orch_pane,
            &first.orch,
            None,
        )
        .unwrap();
    registry.bind_delegation_worker_agent_id(&first.worker_pane, armed.seq, &first.worker);
    fill(registry, &first.orch_pane, &first.orch);
    let epoch = registry
        .note_quota_block(&first.worker_pane, &first.worker)
        .unwrap();
    registry
        .spawn_worker_blocked_notice(&first.worker_pane, &first.worker, epoch, Some(armed.seq))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(count(registry, &first.orch_pane, BLOCKED), 0, "no room");
    let left = left_in(dir.path());
    registry
        .inbox()
        .test_take_acked(&first.orch_pane, &first.orch);
    registry.inbox().post_owed_notices();
    assert_eq!(count(registry, &first.orch_pane, BLOCKED), 1);

    let next = process(left.path());
    let registry = next.registry();
    assert_eq!(count(registry, &next.orch_pane, BLOCKED), 1);
    let (pane, agent) = (&next.worker_pane, &next.worker);
    registry.note_quota_block(pane, agent).unwrap();
    registry.tell_of_a_block_on_carried_over_tasks(pane, agent);
    assert_eq!(count(registry, &next.orch_pane, BLOCKED), 1);

    let second = process(before.path());
    let registry = second.registry();
    let (pane, agent) = (&second.worker_pane, &second.worker);
    registry.note_quota_block(pane, agent).unwrap();
    fill(registry, &second.orch_pane, &second.orch);
    registry.tell_of_a_block_on_carried_over_tasks(pane, agent);
    registry.tell_of_a_block_on_carried_over_tasks(pane, agent);
    assert_eq!(count(registry, &second.orch_pane, BLOCKED), 0, "no room");
    registry
        .inbox()
        .test_take_acked(&second.orch_pane, &second.orch);
    registry.inbox().post_owed_notices();
    registry.tell_of_a_block_on_carried_over_tasks(pane, agent);
    assert_eq!(count(registry, &second.orch_pane, BLOCKED), 1);
}

/// Scenario: A deck restarts with a report and a message of its own that the orchestrator had not read, and the new deck has no room for them. They stay on the volume: the orchestrator gets both under their own ids once there is room, and so it does when the deck restarts again before that.
#[spec("substrate/restart/084")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_084_an_unread_message_without_room_is_kept_and_posted_later() {
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let task = first.delegate("write it");
    first.acknowledge();
    reply(first.report_task(&task, "It is written.").await);
    let to = crate::inbox::Recipient::bound(&first.orch_pane, &first.orch);
    let inbox = first.registry().inbox();
    inbox.post_notice(to, NOT_STARTED, "x").unwrap();
    inbox.keep_team_work();
    let mut posted = waiting(&first, &first.orch_pane);
    posted.sort();
    assert_eq!(posted.len(), 2);
    drop(first);

    let full = || {
        let team = team_on(deck(), "restarted");
        fill_deck(team.registry(), &team.orch_pane, &team.orch);
        let inbox = team.registry().inbox();
        inbox.restore_team_work(
            dir.path(),
            &[],
            &|_, _| true,
            &|_, _| false,
            &HashMap::new(),
        );
        inbox.keep_team_work();
        let kept = crate::inbox_hub::unread_messages(dir.path());
        assert_eq!(kept.len(), 2, "{kept:?}");
        let ours = |team: &Team| {
            let mut ours = waiting(team, &team.orch_pane);
            ours.retain(|(_, subject)| subject != "filler");
            ours.sort();
            ours
        };
        assert_eq!(ours(&team), [], "no room");
        (team, ours)
    };
    drop(full());
    let (team, ours) = full();
    let inbox = team.registry().inbox();
    inbox.test_take_acked(&team.orch_pane, &team.orch);
    inbox.post_owed_notices();
    assert_eq!(ours(&team), posted);
    inbox.post_owed_notices();
    assert_eq!(ours(&team), posted);
    let again = reply(team.report_task(&task, "It is written.").await);
    assert_eq!(again.disposition, WorkDoneDisposition::AlreadyAccepted);
}

/// Scenario: An orchestrator's inbox is full when its worker ends with an open task, and a dispatcher's is full when a unit ends without a report and when another did not start and is closed. The deck saves what they were not told on its own. It restarts twice before there is room, and each is told once when there is, and not again after they read it.
#[spec("substrate/restart/086")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_086_a_notice_a_full_inbox_refused_outlives_the_deck() {
    // What `pane` is told of the subjects of this test, besides the fillers.
    let told = |registry: &AgentPtyRegistry, pane: &str| {
        let mut told = registry.inbox().bodies_for_test(pane);
        told.retain(|(subject, _)| subject != "filler");
        told
    };
    // The next processes find it full twice, then with room, then read.
    let over_restarts = |dir: &Path, pane: &str, said: &[&str]| {
        for step in 0..4 {
            let next = deck();
            let registry = &next.registry;
            let agent = spawn_cat(registry, pane);
            if step < 2 {
                fill_deck(registry, pane, &agent);
            }
            crate::team_restore::restore_work(registry, dir, &[]);
            registry.inbox().keep_team_work();
            let got = told(registry, pane);
            if step == 2 {
                assert_eq!(got.len(), said.len(), "{got:?}");
                for part in said {
                    assert!(got.iter().any(|(_, body)| body.contains(part)), "{got:?}");
                }
                registry.inbox().test_take_acked(pane, &agent);
                registry.inbox().keep_team_work();
            } else {
                assert!(got.is_empty(), "step {step}: {got:?}");
            }
            assert!(rows(&next).is_empty(), "told, not listed as undelivered");
        }
    };
    // Only the inbox's own clock saves from here on.
    let keep = |registry: &Arc<AgentPtyRegistry>| registry.inbox().spawn_ticker();
    let saved = |dir: &Path, part: &str| {
        let file = dir.join("team-work.json");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !std::fs::read_to_string(&file).unwrap().contains(part) {
            assert!(std::time::Instant::now() < deadline, "{part} is not saved");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };

    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let task = first.delegate_saved("write it");
    first.acknowledge();
    let registry = first.registry();
    fill(registry, &first.orch_pane, &first.orch);
    let clock = keep(registry);
    registry
        .inbox()
        .agent_exited(&first.worker_pane, &first.worker);
    registry.inbox().post_owed_notices();
    saved(dir.path(), "exited without");
    let pane = first.orch_pane.clone();
    clock.abort();
    drop(first);
    over_restarts(dir.path(), &pane, &[&task]);

    let dir = crate::test_temp::tempdir().unwrap();
    let (first, unit) = units(dir.path(), None).await;
    let registry = &first.registry;
    let boss = registry.pane_current_agent_id(BOSS).unwrap();
    registry.inbox().test_take_acked(BOSS, &boss);
    fill(registry, BOSS, &boss);
    let to = crate::inbox::Recipient::bound(BOSS, &boss);
    // It never ran, and is closed before its dispatcher heard of it.
    registry.inbox().owe_telling(
        to,
        "dispatched unit did not start",
        "The agent of the unit gadget did not start".into(),
        vec![crate::inbox_hub::Told::Lost("77".into())],
        true,
    );
    let clock = keep(registry);
    let agent = registry.pane_current_agent_id(&unit).unwrap();
    registry.mark_exited_for_test(&agent);
    registry.tell_of_an_end_before_the_restore(&unit, &agent);
    saved(dir.path(), "without reporting");
    saved(dir.path(), "gadget did not start");
    clock.abort();
    drop(first);
    over_restarts(
        dir.path(),
        BOSS,
        &["without reporting", "gadget did not start"],
    );
}

/// The seat of `role` in the team `o-1`, which the first one leads.
fn seat(at: usize, role: &str) -> TabMembership {
    TabMembership::Orchestration {
        name: "feature".into(),
        role_index: at,
        role_name: role.into(),
        is_start_role: at == 0,
        orchestration_cwd: None,
        display_title: None,
        orchestration_id: Some("o-1".into()),
    }
}

/// The agent `id` in that seat, in the pane its role names, which did not
/// start.
fn failed(id: &str, at: usize, role: &str) -> crate::substrate::cluster_state::SavedAgent {
    let agent = serde_json::json!({
        "agent_id": id, "capability": "cap", "rows": 24, "cols": 80,
        "env": [[DOT_AGENT_DECK_PANE_ID, role]], "command": "cat",
        "tab_membership": seat(at, role), "generation": 1, "started": false,
        "host": {"kind": "actor", "name": format!("d1-p{id}-c")},
        "session_key": id[..1].repeat(64),
        "failed": {"why": "no room", "host_gone": true},
    });
    serde_json::from_value(agent).unwrap()
}

/// Scenario: The orchestrator of a unit an agent dispatched did not start. When its coder did not start either, the dispatcher is told to close the unit and dispatch it again. When its coder runs, the dispatcher is told instead that the workers may hold work, which closing deletes, and to tell the user first.
#[spec("substrate/dispatch/008")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dispatch_008_a_unit_whose_worker_ran_is_not_closed_unasked() {
    use crate::dispatched_units::{Dispatcher, UnitKind, UnitOrigin};
    use crate::substrate::cluster_state::ClusterState;
    for coder_runs in [false, true] {
        let dir = crate::test_temp::tempdir().unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        let state = ClusterState::open(&dir.path().join("state")).unwrap();
        state.save(failed("66", 0, "lead")).unwrap();
        if !coder_runs {
            state.save(failed("77", 1, "coder")).unwrap();
        }
        registry.set_cluster_state(state);
        let inbox = registry.inbox();
        inbox.restore_team_work(
            dir.path(),
            &[],
            &|_, _| true,
            &|_, _| false,
            &HashMap::new(),
        );
        let boss = spawn_cat(&registry, "boss");
        if coder_runs {
            registry
                .spawn_agent(SpawnOptions {
                    command: Some("cat"),
                    env: vec![(DOT_AGENT_DECK_PANE_ID.into(), "coder".into())],
                    tab_membership: Some(seat(1, "coder")),
                    ..SpawnOptions::default()
                })
                .unwrap();
        }
        registry.adopt_saved_agents();
        let gone = if coder_runs { 1 } else { 2 };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while registry.lost_agents().len() < gone {
            assert!(std::time::Instant::now() < deadline, "they are listed");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let origin = UnitOrigin {
            name: "gadget".into(),
            worktree: Default::default(),
            branch: String::new(),
            clone_dir: Default::default(),
            existing_dir: false,
            dispatcher: Dispatcher {
                pane_id: "boss".into(),
                agent_id: boss,
            },
        };
        let kind = UnitKind::Orchestration {
            orchestration_id: "o-1".into(),
            name: "feature".into(),
            terminal_pane_id: "lead".into(),
            terminal_agent_id: "66".into(),
        };
        registry
            .dispatched_units()
            .register(origin.into_unit(kind, 0));
        registry.tell_of_lost_units(None);
        let told = inbox.bodies_for_test("boss");
        assert_eq!(told.len(), 1, "{told:?}");
        let said = &told[0].1;
        assert!(said.contains("did not start"), "{said}");
        assert_eq!(said.contains("close --force"), !coder_runs, "{said}");
        let warned = said.contains("tell the user before you close it");
        assert_eq!(warned, coder_runs, "{said}");
        registry.shutdown_all();
    }
}

/// The next daemon process of the deck in `dir`, with a team's orchestrator,
/// whose id it answers, and its coder, which did not start.
fn with_a_failed_coder(dir: &Path, lead_has_room: bool) -> (Arc<AgentPtyRegistry>, String) {
    use crate::substrate::cluster_state::ClusterState;
    let registry = Arc::new(AgentPtyRegistry::new());
    let state = ClusterState::open(&dir.join("state")).unwrap();
    if state.agents().is_empty() {
        state.save(failed("77", 1, "coder")).unwrap();
    }
    registry.set_cluster_state(state);
    let live = |pane: &str, agent: &str| registry.agent_is_live_on_pane(agent, pane);
    let inbox = registry.inbox();
    inbox.restore_team_work(dir, &[], &live, &|_, _| false, &HashMap::new());
    let lead = registry
        .spawn_agent(SpawnOptions {
            command: Some("cat"),
            env: vec![(DOT_AGENT_DECK_PANE_ID.into(), "lead".into())],
            tab_membership: Some(seat(0, "lead")),
            ..SpawnOptions::default()
        })
        .unwrap();
    if !lead_has_room {
        fill(&registry, "lead", &lead);
    }
    registry.adopt_saved_agents();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while registry.ended_roles().is_empty() {
        assert!(std::time::Instant::now() < deadline, "the coder is listed");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    (registry, lead)
}

/// Scenario: A team's coder did not start, and its orchestrator's inbox is full. The orchestrator is told, once, when it has room; a deck that stops before that tells the orchestrator after the restart. A deck that cannot save the message does not count it as told: the next one tells it again, and one after a message that was saved does not.
#[spec("substrate/start/032")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_032_a_failed_worker_counts_as_told_only_with_its_message_saved() {
    let dir = crate::test_temp::tempdir().unwrap();
    let tell = |registry: &AgentPtyRegistry| {
        registry.tell_of_lost_workers("o-1", None);
        count(registry, "lead", NOT_STARTED)
    };
    let (first, _) = with_a_failed_coder(dir.path(), false);
    assert_eq!(tell(&first), 0, "no room");
    first.shutdown_all();
    drop(first);

    let (second, lead) = with_a_failed_coder(dir.path(), false);
    assert_eq!(tell(&second), 0, "no room");
    // A folder where the file goes: it cannot be written.
    let file = dir.path().join("team-work.json");
    let _ = std::fs::remove_file(&file);
    std::fs::create_dir_all(file.join("x")).unwrap();
    second.inbox().test_take_acked("lead", &lead);
    second.inbox().post_owed_notices();
    second.inbox().keep_team_work();
    assert_eq!(count(&second, "lead", NOT_STARTED), 1);
    assert_eq!(tell(&second), 1, "once");
    second.shutdown_all();
    drop(second);
    std::fs::remove_dir_all(&file).unwrap();

    let (third, _) = with_a_failed_coder(dir.path(), true);
    assert_eq!(tell(&third), 1, "it was not saved");
    third.shutdown_all();
    drop(third);
    let (fourth, _) = with_a_failed_coder(dir.path(), true);
    assert_eq!(tell(&fourth), 0, "it was");
}

/// Scenario: A dispatched unit did not start, and the deck's volume is slow as its dispatcher is about to be told. The dispatcher's inbox does not have the message until the deck has written it, also when agents use the inbox meanwhile; once the volume answers, the message is there. When the volume refuses the next such message, the dispatcher gets it all the same.
#[spec("substrate/start/035")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_035_a_failed_start_is_told_only_once_the_message_is_written() {
    let dir = crate::test_temp::tempdir().unwrap();
    let team = process(dir.path());
    let to = crate::inbox::Recipient::bound(&team.orch_pane, &team.orch);
    let told = || {
        count(
            team.registry(),
            &team.orch_pane,
            crate::inbox_hub::UNIT_NOT_STARTED,
        )
    };
    let inbox = team.registry().inbox();
    let writing = inbox.hold_team_work_for_test();
    let telling = std::thread::spawn({
        let registry = Arc::clone(team.registry());
        move || {
            let tells = vec![crate::inbox_hub::Told::Lost("77".into())];
            let body = "It did not start.".to_string();
            let inbox = registry.inbox();
            inbox.owe_telling(to, crate::inbox_hub::UNIT_NOT_STARTED, body, tells, true)
        }
    });
    let moment = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < moment {
        // As when an agent reads another message meanwhile.
        inbox.post_owed_notices();
        assert_eq!(told(), 0, "not written yet");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    drop(writing);
    assert!(telling.join().unwrap());
    assert_eq!(told(), 1);

    // A folder where the file goes: it cannot be written.
    let file = dir.path().join("team-work.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("x")).unwrap();
    let to = crate::inbox::Recipient::bound(&team.orch_pane, &team.orch);
    let tells = vec![crate::inbox_hub::Told::Lost("78".into())];
    let body = "It did not start.".to_string();
    assert!(inbox.owe_telling(to, crate::inbox_hub::UNIT_NOT_STARTED, body, tells, true));
    assert_eq!(told(), 2, "a repeat is better than silence");
}

/// Scenario: A deck owes an orchestrator a message, of a kind it does not keep by its subject, when the inbox is full, and restarts. The next deck posts the message once there is room, and restarts again before the orchestrator read it, with other work written in between. The message is there after that restart too, and gone from the one after the orchestrator confirmed it.
#[spec("substrate/restart/087")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restart_087_an_owed_message_once_saved_is_kept_until_it_is_read() {
    const SUBJECT: &str = "worker cannot take its messages";
    let dir = crate::test_temp::tempdir().unwrap();
    let first = process(dir.path());
    let to = crate::inbox::Recipient::bound(&first.orch_pane, &first.orch);
    fill(first.registry(), &first.orch_pane, &first.orch);
    let inbox = first.registry().inbox();
    inbox.owe_telling(to, SUBJECT, "x".into(), Vec::new(), false);
    assert_eq!(count(first.registry(), &first.orch_pane, SUBJECT), 0);
    drop(first);
    for _ in 0..2 {
        let next = process(dir.path());
        assert_eq!(count(next.registry(), &next.orch_pane, SUBJECT), 1);
        next.delegate_saved("write it");
        next.delegate_saved("write it again");
    }
    let last = process(dir.path());
    let inbox = last.registry().inbox();
    inbox.test_take_acked(&last.orch_pane, &last.orch);
    inbox.keep_team_work();
    drop(last);
    let next = process(dir.path());
    assert_eq!(count(next.registry(), &next.orch_pane, SUBJECT), 0);
}
