//! PRD #1790 Stage 4: teams after a restart.
//!
//! The daemon's role maps, its task ledger and its record of dispatched units
//! live in memory only, so a restart loses them. The automatic restore
//! ([`crate::auto_restore`]) brings each agent of an orchestration or a
//! dispatched unit back on its own, the way it brings back a single agent
//! ([`crate::agent_restore`]): a role comes back in its seat (its launch
//! record keeps it, [`crate::launch_records::RoleSeat`]), and is registered in
//! the role maps again once it is confirmed. This module puts back what joins
//! the restored agents to each other, from the work journal:
//!
//! - **Outstanding task ids** ([`owed_tasks`]): a task delegated before the
//!   restart and not reported is bound again, under its old id, to the
//!   restored worker, with its report going to the restored orchestrator. Its
//!   message is not posted again (decision D9).
//! - **Outstanding unit ids**: a dispatched unit whose agent came back is
//!   recorded again under its old id and name, reporting to the restored
//!   successor of the agent that dispatched it; while that agent is not
//!   back, its report is kept, and it is joined to that agent once it is.
//! - **The `clear = true` rule** (decision 5 of 2026-12-01,
//!   [`idle_clear_worker`]): a worker that starts fresh for each task comes
//!   back with its conversation while it still owes a task, and fresh, started
//!   over, while it is between tasks.
//! - **Kept reports** (decision D8, [`kept_reports_for`]): reports a restored
//!   orchestrator or dispatcher had not read are not delivered again; its
//!   restart note gives their count, and they stay shown with the work.
//!
//! Nothing here sends anything to an agent, and no id is minted again: a task
//! id or unit id is bound to the restored agents' new ids, never reused for
//! new work. A reply to any other pre-restart message id is refused, as it
//! was before (decision D9).

use std::collections::{HashMap, HashSet};

use crate::launch_records::LaunchRecord;
use crate::retained_store::KeptReport;
use crate::work_journal::{AttemptId, CloseHow, Destination, Event, Launch, Line, WorkId};

/// A task the journal says is still owed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedTask {
    pub task_id: String,
    pub role: Option<String>,
    /// The delegation's work.
    pub work: WorkId,
    /// The orchestration's work it was delegated under.
    pub orchestration: Option<WorkId>,
    /// The worker generation that owes it: the last one the journal names
    /// under the delegation.
    pub worker: AttemptId,
}

/// Whether `how` settles a delegation's work. The closes a restore writes on
/// every work of an item it brought back ([`CloseHow::Restored`],
/// [`CloseHow::StartedOver`], [`CloseHow::Reopened`]) do not: the task is
/// still owed, by the restored worker.
fn settles(how: CloseHow) -> bool {
    !matches!(
        how,
        CloseHow::Restored | CloseHow::StartedOver | CloseHow::Reopened
    )
}

/// The earliest generation `attempt` was restored or started over from,
/// following `previous` (each restored generation's predecessor): the
/// identity a worker keeps across restarts, whatever pane it comes back in.
fn first_of<'a>(
    previous: &HashMap<&'a AttemptId, &'a AttemptId>,
    attempt: &'a AttemptId,
) -> &'a AttemptId {
    let mut at = attempt;
    for _ in 0..MAX_LINEAGE {
        match previous.get(at) {
            Some(from) => at = from,
            None => break,
        }
    }
    at
}

/// How many restores a lineage is followed through; a longer one is cut.
const MAX_LINEAGE: usize = 64;

/// The tasks the journal `lines` say are still owed: for each worker, the
/// latest delegation it was given, unless it was reported or its work
/// closed. A newer task supersedes an older one given to the same worker,
/// which the journal does not record as such: the same worker is the same
/// generation lineage (a generation and the ones restored from it, across
/// restarts), or the same pane in the same run (a worker started again in
/// its pane for its next task). Lines are in journal order.
///
/// Which of two tasks is newer is the order their delegations were opened
/// in, not the order their workers started: a task a restore carried over
/// to its worker writes its `attempt_started` when it is carried, which may
/// be after a delegation made in that run, and that newer delegation stays
/// the one owed.
pub fn owed_tasks(lines: &[Line]) -> Vec<OwedTask> {
    struct Delegated<'a> {
        task_id: &'a str,
        role: Option<&'a str>,
        parent: Option<&'a WorkId>,
        worker: Option<&'a AttemptId>,
    }
    #[derive(PartialEq, Eq, Hash)]
    enum Worker<'a> {
        Lineage(&'a AttemptId),
        Pane(&'a str, &'a str),
    }
    let mut previous: HashMap<&AttemptId, &AttemptId> = HashMap::new();
    for line in lines {
        if let Event::AttemptRestored { from, to, .. } = &line.event {
            previous.insert(to, from);
        }
    }
    let mut delegations: HashMap<&WorkId, Delegated<'_>> = HashMap::new();
    // Where each delegation was opened, in journal order.
    let mut opened_at: HashMap<&WorkId, usize> = HashMap::new();
    let mut latest_of: HashMap<Worker<'_>, &WorkId> = HashMap::new();
    let mut superseded: HashSet<&WorkId> = HashSet::new();
    let mut reported: HashSet<&str> = HashSet::new();
    let mut settled: HashSet<&WorkId> = HashSet::new();
    for (at, line) in lines.iter().enumerate() {
        match &line.event {
            Event::Opened {
                work,
                launch: Launch::Delegation,
                parent,
                refs,
                ..
            } => {
                if let Some(task_id) = refs.task_id.as_deref() {
                    opened_at.insert(work, at);
                    delegations.insert(
                        work,
                        Delegated {
                            task_id,
                            role: refs.role.as_deref(),
                            parent: parent.as_ref(),
                            worker: None,
                        },
                    );
                }
            }
            Event::AttemptStarted {
                work,
                attempt,
                pane,
                ..
            } => {
                if let Some(delegated) = delegations.get_mut(work) {
                    delegated.worker = Some(attempt);
                    for worker in [
                        Worker::Lineage(first_of(&previous, attempt)),
                        Worker::Pane(attempt.run(), pane.as_str()),
                    ] {
                        match latest_of.get(&worker).copied() {
                            Some(other) if other == work => {}
                            // Opened after this one: this one is the older.
                            Some(other) if opened_at.get(other) > opened_at.get(work) => {
                                superseded.insert(work);
                            }
                            other => {
                                if let Some(older) = other {
                                    superseded.insert(older);
                                }
                                latest_of.insert(worker, work);
                            }
                        }
                    }
                }
            }
            Event::Reported {
                task_id: Some(task_id),
                ..
            } => {
                reported.insert(task_id.as_str());
            }
            Event::Closed { work, how } if settles(*how) => {
                settled.insert(work);
            }
            _ => {}
        }
    }
    let mut owed: Vec<OwedTask> = delegations
        .iter()
        .filter(|(work, _)| !settled.contains(*work) && !superseded.contains(*work))
        .filter_map(|(work, delegated)| {
            if reported.contains(delegated.task_id) {
                return None;
            }
            Some(OwedTask {
                task_id: delegated.task_id.to_string(),
                role: delegated.role.map(str::to_string),
                work: (*work).clone(),
                orchestration: delegated.parent.cloned(),
                worker: delegated.worker?.clone(),
            })
        })
        .collect();
    owed.sort_by(|a, b| a.task_id.cmp(&b.task_id));
    owed
}

/// Whether the worker generation `attempt` still owes a task.
pub fn owes_task(lines: &[Line], attempt: &AttemptId) -> bool {
    owed_tasks(lines).iter().any(|task| task.worker == *attempt)
}

/// Decision 5 of 2026-12-01: `record`'s agent is a worker of a role that
/// starts fresh for each task (`clear = true` in its project config as it
/// reads now) and owes no task, so it comes back started over in its seat
/// rather than with its conversation; a clear worker that still owes a task
/// keeps its conversation. Blocking: reads the project config.
pub fn idle_clear_worker(lines: &[Line], record: &LaunchRecord) -> bool {
    let Some(crate::agent_pty::TabMembership::Orchestration {
        name,
        role_name,
        is_start_role: false,
        ..
    }) = record.tab_membership()
    else {
        return false;
    };
    let Some(cwd) = record.cwd.as_deref() else {
        return false;
    };
    crate::state::role_is_clear(cwd, &name, &role_name) && !owes_task(lines, &record.attempt)
}

/// The works the agent that served `work` served: `work`, and the works of
/// the generations it was restored from (each `attempt_restored` joins the
/// work its new generation started under to the work of the one it came
/// from), up to [`MAX_LINEAGE`] works.
fn served_works<'a>(lines: &'a [Line], work: &'a WorkId) -> HashSet<&'a WorkId> {
    let mut work_of: HashMap<&AttemptId, &WorkId> = HashMap::new();
    for line in lines {
        if let Event::AttemptStarted { work, attempt, .. } = &line.event {
            work_of.entry(attempt).or_insert(work);
        }
    }
    let mut earlier: HashMap<&WorkId, Vec<&WorkId>> = HashMap::new();
    for line in lines {
        if let Event::AttemptRestored { work, to, .. } = &line.event
            && let Some(now) = work_of.get(to)
            && *now != work
        {
            earlier.entry(now).or_default().push(work);
        }
    }
    let mut served: HashSet<&WorkId> = HashSet::from([work]);
    let mut queue: Vec<&WorkId> = vec![work];
    'walk: while let Some(at) = queue.pop() {
        for before in earlier.get(at).into_iter().flatten() {
            if served.contains(before) {
                continue;
            }
            if served.len() >= MAX_LINEAGE {
                break 'walk;
            }
            served.insert(before);
            queue.push(before);
        }
    }
    served
}

/// Decision D8: how many reports addressed to the work `reader` served are
/// kept rather than delivered: a `reported` line sent to it whose report the
/// store holds unread and left for a caller that is gone, or set aside, as
/// the interrupted-work list counts them ([`crate::interrupted_work`]).
///
/// A restored agent serves a work of its own, so the works the generations
/// it was restored from served are `reader`'s too (each `attempt_restored`
/// joins the work its new generation started under to the work of the one it
/// came from), up to [`MAX_LINEAGE`] works, `reader`'s own included.
pub fn kept_reports_for(lines: &[Line], kept: &[KeptReport], reader: &WorkId) -> usize {
    let readers = served_works(lines, reader);
    let mut counted: HashSet<&str> = HashSet::new();
    for line in lines {
        let Event::Reported {
            report_id,
            destination,
            to: Some(to),
            ..
        } = &line.event
        else {
            continue;
        };
        if !readers.contains(to) {
            continue;
        }
        let is_kept = kept.iter().any(|report| {
            report.report_id == *report_id
                && !report.acknowledged()
                && (report.left_for_gone_caller() || *destination == Destination::Recovery)
        });
        if is_kept {
            counted.insert(report_id.as_str());
        }
    }
    counted.len()
}

/// Whether `record`'s agent reads its team's or its units' reports: any
/// agent that is not a role, and an orchestration's orchestrator. A worker
/// shares its orchestration's work with the orchestrator, so the reports
/// sent to that work are the orchestrator's.
pub fn reads_reports(record: &LaunchRecord) -> bool {
    !record.is_role() || record.seat.as_ref().is_some_and(|seat| seat.is_start_role)
}

/// The sentence a restored orchestrator or dispatcher's restart note ends
/// with when `kept` reports were kept for it (decision D8); empty for none.
pub fn kept_reports_sentence(kept: usize) -> String {
    match kept {
        0 => String::new(),
        1 => " 1 report sent to you before the restart was kept and is not delivered to you again; \
              it is listed with its work in Interrupted work, where `dot-agent-deck interrupted show` \
              shows it."
            .to_string(),
        n => format!(
            " {n} reports sent to you before the restart were kept and are not delivered to you \
             again; they are listed with their work in Interrupted work, where \
             `dot-agent-deck interrupted show` shows them."
        ),
    }
}

/// How many owed tasks a restart note names; the rest are counted.
const MAX_NOTED_TASKS: usize = 10;

/// PRD #1790: what a restored orchestration role or dispatched unit is told
/// after its restart note: the pane it runs in now, its role and
/// orchestration, who it reports to, and what it still owes. `None` for an
/// agent that is neither, which is told nothing more.
///
/// `record` is the launch record of the generation being restored, `pane`
/// the pane its successor runs in, and `record_of` reads another
/// generation's launch record (the orchestrator's, the dispatcher's). The
/// facts are what the journal `lines` say when the agent is restored; the
/// ledgers its tasks and unit are bound to again are joined after it
/// ([`relink`]), from the same journal. Sends nothing, and says nothing
/// about whether to go on: the restart note's own instruction stays in
/// charge.
pub fn restart_facts(
    lines: &[Line],
    record: &LaunchRecord,
    pane: &str,
    record_of: &dyn Fn(&AttemptId) -> Option<LaunchRecord>,
) -> Option<String> {
    let shown = crate::interrupted_work::display_value;
    let works = served_works(lines, &record.work);
    let mut said: Vec<String> = Vec::new();
    let is_start_role = record.seat.as_ref().is_some_and(|seat| seat.is_start_role);
    if let (Some(role), Some(orchestration)) = (&record.role, &record.orchestration) {
        let (role, orchestration) = (shown(role), shown(orchestration));
        let owed = owed_tasks(lines);
        if is_start_role {
            said.push(format!(
                "After the restart you run in pane `{pane}`, as the `{role}` role that starts \
                 orchestration `{orchestration}`."
            ));
            let awaited: Vec<String> = owed
                .iter()
                .filter(|task| {
                    task.orchestration
                        .as_ref()
                        .is_some_and(|o| works.contains(o))
                })
                .map(|task| match &task.role {
                    Some(worker) => {
                        format!("task `{}` from the `{}` role", task.task_id, shown(worker))
                    }
                    None => format!("task `{}`", task.task_id),
                })
                .collect();
            if awaited.is_empty() {
                said.push(
                    "No task you delegated before the restart is still waiting for a report."
                        .to_string(),
                );
            } else {
                said.push(format!(
                    "You are still waiting for the report on {}.",
                    listed(&awaited)
                ));
            }
        } else {
            said.push(format!(
                "After the restart you run in pane `{pane}`, as the `{role}` role of \
                 orchestration `{orchestration}`."
            ));
            match orchestrator_role(lines, &works, record, record_of) {
                Some(orchestrator) => said.push(format!(
                    "You report to its `{}` role, the one that starts it.",
                    shown(&orchestrator)
                )),
                None => said.push("You report to its orchestrator.".to_string()),
            }
            let mine: Vec<String> = owed
                .iter()
                .filter(|task| task.worker == record.attempt)
                .map(|task| format!("`{}`", task.task_id))
                .collect();
            match mine.len() {
                0 => said.push(
                    "You owe no task: nothing delegated to you before the restart is waiting \
                     for your report."
                        .to_string(),
                ),
                1 => said.push(format!(
                    "You still owe a `work-done` report for task {}, the task id it goes to \
                     your orchestrator under.",
                    mine[0]
                )),
                _ => said.push(format!(
                    "You still owe `work-done` reports for tasks {}, each under its own task id.",
                    listed(&mine)
                )),
            }
        }
    }
    if let Some(unit) = dispatched_unit(lines, &works, record.is_role(), is_start_role) {
        if said.is_empty() {
            said.push(format!("After the restart you run in pane `{pane}`."));
        }
        let name = unit
            .refs
            .unit_name
            .as_deref()
            .map(shown)
            .unwrap_or_else(|| unit.unit_id.to_string());
        said.push(format!(
            "Your work is dispatched unit `{name}`, unit id `{}`.",
            unit.unit_id
        ));
        let dispatcher = unit
            .refs
            .caller
            .as_ref()
            .and_then(record_of)
            .and_then(|caller| caller.name);
        match dispatcher {
            Some(dispatcher) => said.push(format!(
                "It was dispatched by `{}`, its dispatcher, which its report goes to.",
                shown(&dispatcher)
            )),
            None => said.push("Its report goes to its dispatcher.".to_string()),
        }
        if unit.settled {
            said.push(
                "That unit has reported or ended already; you owe no report for it.".to_string(),
            );
        } else {
            said.push(format!(
                "You still owe a `work-done` report for unit `{}`.",
                unit.unit_id
            ));
        }
    }
    (!said.is_empty()).then(|| said.join(" "))
}

/// `items` as one phrase, at most [`MAX_NOTED_TASKS`] of them, the rest
/// counted.
fn listed(items: &[String]) -> String {
    let mut phrase = items
        .iter()
        .take(MAX_NOTED_TASKS)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX_NOTED_TASKS {
        phrase.push_str(&format!(" and {} more", items.len() - MAX_NOTED_TASKS));
    }
    phrase
}

/// The role that starts the orchestration of the worker `record`, from the
/// launch record of an agent started under the works it served.
fn orchestrator_role(
    lines: &[Line],
    works: &HashSet<&WorkId>,
    record: &LaunchRecord,
    record_of: &dyn Fn(&AttemptId) -> Option<LaunchRecord>,
) -> Option<String> {
    let mut asked: HashSet<&AttemptId> = HashSet::new();
    for line in lines {
        let Event::AttemptStarted { work, attempt, .. } = &line.event else {
            continue;
        };
        if !works.contains(work) || *attempt == record.attempt || !asked.insert(attempt) {
            continue;
        }
        if asked.len() > MAX_LINEAGE {
            return None;
        }
        let Some(other) = record_of(attempt) else {
            continue;
        };
        if other.orchestration_id == record.orchestration_id
            && other.seat.as_ref().is_some_and(|seat| seat.is_start_role)
            && let Some(role) = other.role
        {
            return Some(role);
        }
    }
    None
}

/// A dispatch a restored agent is the terminal agent of.
struct UnitFacts<'a> {
    unit_id: &'a str,
    refs: &'a crate::work_journal::Refs,
    /// It reported, or its work was closed for good.
    settled: bool,
}

/// The dispatch whose terminal agent served `works`: the unit's one agent
/// (not a role), or the orchestrator of the orchestration it opened. A
/// worker of a dispatched orchestration is not its terminal agent.
fn dispatched_unit<'a>(
    lines: &'a [Line],
    works: &HashSet<&WorkId>,
    is_role: bool,
    is_start_role: bool,
) -> Option<UnitFacts<'a>> {
    if is_role && !is_start_role {
        return None;
    }
    let dispatches: HashSet<&WorkId> = if is_role {
        lines
            .iter()
            .filter_map(|line| match &line.event {
                Event::Opened {
                    work,
                    launch: Launch::Orchestration,
                    parent: Some(parent),
                    ..
                } if works.contains(work) => Some(parent),
                _ => None,
            })
            .collect()
    } else {
        works.clone()
    };
    let (work, unit_id, refs) = lines.iter().find_map(|line| match &line.event {
        Event::Opened {
            work,
            launch: Launch::Dispatch,
            refs,
            ..
        } if dispatches.contains(work) => Some((work, refs.unit_id.as_deref()?, refs.as_ref())),
        _ => None,
    })?;
    let settled = lines.iter().any(|line| match &line.event {
        Event::Reported {
            unit_id: Some(reported),
            ..
        } => reported == unit_id,
        Event::Closed { work: closed, how } => closed == work && settles(*how),
        _ => false,
    });
    Some(UnitFacts {
        unit_id,
        refs,
        settled,
    })
}

/// The attempts whose launch records a relink of the journal `lines` looks
/// up: each owed task's worker, every attempt started under an owed task's
/// orchestration (its orchestrator among them), and every attempt started
/// under a dispatched unit that has neither reported nor closed, or under the
/// orchestration it opened (its terminal agent among them).
#[cfg(unix)]
fn relink_needs(lines: &[Line]) -> HashSet<AttemptId> {
    let owed = owed_tasks(lines);
    let mut needs: HashSet<AttemptId> = owed.iter().map(|task| task.worker.clone()).collect();
    let mut works: HashSet<&WorkId> = HashSet::new();
    for task in &owed {
        if let Some(orchestration) = &task.orchestration {
            works.insert(orchestration);
        }
    }
    let mut reported: HashSet<&str> = HashSet::new();
    let mut ended: HashSet<&WorkId> = HashSet::new();
    for line in lines {
        match &line.event {
            Event::Reported {
                unit_id: Some(unit),
                ..
            } => {
                reported.insert(unit.as_str());
            }
            Event::Closed { work, how } if settles(*how) => {
                ended.insert(work);
            }
            _ => {}
        }
    }
    let mut units: HashSet<&WorkId> = HashSet::new();
    for line in lines {
        if let Event::Opened {
            work,
            launch: Launch::Dispatch,
            refs,
            ..
        } = &line.event
            && let Some(unit_id) = refs.unit_id.as_deref()
            && !reported.contains(unit_id)
            && !ended.contains(work)
        {
            units.insert(work);
        }
    }
    for line in lines {
        if let Event::Opened {
            work,
            launch: Launch::Orchestration,
            parent: Some(parent),
            ..
        } = &line.event
            && units.contains(parent)
        {
            works.insert(work);
        }
    }
    works.extend(units);
    for line in lines {
        if let Event::AttemptStarted { work, attempt, .. } = &line.event
            && works.contains(work)
        {
            needs.insert(attempt.clone());
        }
    }
    needs
}

/// The agent number of `attempt`.
fn agent_of(attempt: &AttemptId) -> Option<&str> {
    attempt.as_str().rsplit_once('/').map(|(_, agent)| agent)
}

#[cfg(unix)]
pub(crate) use relinking::relink;

#[cfg(unix)]
mod relinking {
    use super::*;
    use crate::agent_restore::Daemon;
    use crate::work_journal::WorkJournal;
    use std::time::Duration;

    /// Where a restored agent runs now.
    #[derive(Debug, Clone)]
    struct Live {
        agent: String,
        pane: String,
    }

    /// One relink at a time: each reads the journal and the ledgers, then
    /// binds what is not bound yet, and two at once could each find the
    /// other's task unbound.
    static RELINKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// How long a relink waits before each further read of the journal and
    /// the launch records, after a read that failed.
    const RELINK_READ_RETRIES: [Duration; 4] = [
        Duration::from_millis(100),
        Duration::from_millis(400),
        Duration::from_secs(1),
        Duration::from_secs(2),
    ];

    /// What one read of the work journal and the launch records gave.
    struct RelinkRead {
        read: crate::work_journal::JournalRead,
        launches: Vec<LaunchRecord>,
        /// Records the relink needs ([`relink_needs`]) that the read could
        /// not read: a read worth trying again.
        unread: usize,
    }

    /// The work journal and the launch records, read off the async runtime;
    /// `None` when either read fails. A listing that skipped a record, or
    /// stopped short, is not taken as complete: each record the relink needs
    /// and the listing did not give is read on its own, and one that cannot
    /// be read is counted in [`RelinkRead::unread`].
    async fn read_journal_and_launches(journal: &WorkJournal) -> Option<RelinkRead> {
        let journal = journal.clone();
        tokio::task::spawn_blocking(move || {
            journal.flush();
            // e2e only: one read that fails, as a transient I/O error does.
            #[cfg(feature = "e2e")]
            if crate::task_completion::e2e_seams::fault("restore-relink-read") {
                return None;
            }
            let read = journal.read().ok()?;
            let dir = journal.state_dir()?;
            #[allow(unused_mut)]
            let mut launches = crate::launch_records::read_all_with_stats(dir).ok()?;
            // e2e only: one record of the listing whose read fails, as a
            // transient I/O error on that file does.
            #[cfg(feature = "e2e")]
            if let Some(attempt) =
                crate::task_completion::e2e_seams::fault_payload("restore-relink-record-read")
            {
                let before = launches.records.len();
                launches.records.retain(|r| r.attempt.as_str() != attempt);
                launches.skipped += before - launches.records.len();
            }
            let mut records = launches.records;
            let mut unread = 0;
            // PR #2660 audit: a record skipped by the listing may be one the
            // relink needs, the worker's own among them.
            if launches.skipped > 0 || launches.truncated {
                let have: HashSet<AttemptId> = records.iter().map(|r| r.attempt.clone()).collect();
                for attempt in relink_needs(&read.lines) {
                    if have.contains(&attempt) {
                        continue;
                    }
                    match crate::launch_records::read_attempt(dir, &attempt) {
                        Ok(Some(record)) => records.push(record),
                        Ok(None) => {}
                        Err(error) => {
                            unread += 1;
                            tracing::warn!(%attempt, %error, "team restore: a launch record the relink needs could not be read");
                        }
                    }
                }
            }
            Some(RelinkRead {
                read,
                launches: records,
                unread,
            })
        })
        .await
        .ok()
        .flatten()
    }

    /// PRD #1790 Stage 4: join the agents this run brought back to each
    /// other again, from the work journal: bind every task still owed by a
    /// restored worker to it, reporting to its restored orchestrator, and
    /// record every unit whose agent was brought back under its old id,
    /// reporting to its restored dispatcher. What is already bound in this
    /// run is left alone, except that a task or unit bound before the agent
    /// it reports to was back is given that agent once it is, so this runs
    /// after each restore. Sends nothing.
    pub(crate) async fn relink(daemon: &Daemon<'_>, journal: &WorkJournal) {
        let _one_at_a_time = RELINKING.lock().await;
        // PR #2660 review (Greptile): the relink after the last member's
        // restore is the last one, so a read that fails is tried again
        // rather than leaving the team's tasks and units unbound. So is one
        // that left out a launch record the relink needs; when that record
        // still cannot be read after the retries, what was read is joined.
        let mut best: Option<RelinkRead> = None;
        for (attempt, wait) in std::iter::once(Duration::ZERO)
            .chain(RELINK_READ_RETRIES.iter().copied())
            .enumerate()
        {
            if !wait.is_zero() {
                tracing::warn!(
                    attempt,
                    "team restore: the journal or launch records could not be read; trying again"
                );
                tokio::time::sleep(wait).await;
            }
            if let Some(read) = read_journal_and_launches(journal).await {
                let complete = read.unread == 0;
                best = Some(read);
                if complete {
                    break;
                }
            }
        }
        let Some(RelinkRead {
            read,
            launches,
            unread,
        }) = best
        else {
            tracing::warn!(
                "team restore: the journal or launch records could not be read; the restored \
                 agents' tasks and units are joined again at the next restore or restart"
            );
            return;
        };
        if unread > 0 {
            tracing::warn!(
                unread,
                "team restore: launch records the relink needs could not be read; what they \
                 join is joined again at the next restore or restart"
            );
        }
        let own_run = journal.run().to_string();
        let registry = daemon.registry;
        // Each restored attempt's successor link, followed to the one that
        // runs in this run.
        let mut next: HashMap<&AttemptId, &AttemptId> = HashMap::new();
        let mut successors: HashSet<&AttemptId> = HashSet::new();
        for line in &read.lines {
            if let Event::AttemptRestored { from, to, .. } = &line.event {
                next.insert(from, to);
                successors.insert(to);
            }
        }
        // A restored agent of this run, or one restored from: a task carried
        // over by an earlier relink names the restored agent itself.
        let live = |attempt: &AttemptId| -> Option<Live> {
            let mut at = attempt;
            let mut hops = 0;
            while let Some(to) = next.get(at) {
                at = to;
                hops += 1;
                if hops > MAX_LINEAGE {
                    return None;
                }
            }
            if (hops == 0 && !successors.contains(at)) || at.run() != own_run {
                return None;
            }
            let agent = agent_of(at)?.to_string();
            if !registry.agent_is_live(&agent) {
                return None;
            }
            let pane = registry.agent_record_any(&agent)?.pane_id_env?;
            Some(Live { agent, pane })
        };
        let record_of = |attempt: &AttemptId| launches.iter().find(|r| r.attempt == *attempt);

        for task in owed_tasks(&read.lines) {
            let Some(worker) = live(&task.worker) else {
                continue;
            };
            let Some(worker_record) = record_of(&task.worker) else {
                continue;
            };
            let Some(instance) = worker_record.orchestration_id.clone() else {
                continue;
            };
            #[cfg(feature = "e2e")]
            registry.pause_point("restore-task-snapshot").await;
            // The orchestrator: the start role of the same orchestration
            // work, brought back too.
            let orchestrator = launches
                .iter()
                .filter(|r| {
                    Some(&r.work) == task.orchestration.as_ref()
                        && r.orchestration_id.as_deref() == Some(instance.as_str())
                        && r.seat.as_ref().is_some_and(|seat| seat.is_start_role)
                })
                .find_map(|r| live(&r.attempt));
            let inbox = registry.inbox();
            if inbox.knows_task(&task.task_id) {
                // Bound by an earlier relink while its orchestrator was not
                // back: its report goes to the orchestrator now that it is.
                if let Some(orchestrator) = orchestrator
                    && inbox.adopt_task_orchestrator(
                        &task.task_id,
                        &worker.pane,
                        &worker.agent,
                        crate::inbox::Recipient::bound(orchestrator.pane, orchestrator.agent),
                    )
                {
                    registry.work().task_orchestrator_back(&task.task_id);
                    tracing::info!(task = %task.task_id, "team restore: a carried-over task reports to its orchestrator, back now");
                }
                continue;
            }
            let role = task
                .role
                .clone()
                .or_else(|| worker_record.role.clone())
                .unwrap_or_default();
            // The journal's bookkeeping goes in before the binding can take a
            // report, so a report taken as soon as it is bound is journalled
            // and stays reported after a later restart.
            registry.work().task_carried_over(
                &task.task_id,
                &task.work,
                Some(&instance),
                &role,
                &worker.pane,
                &worker.agent,
            );
            let bound = inbox.carry_over_task(
                &task.task_id,
                crate::report_recovery::TaskBinding {
                    worker_pane: worker.pane.clone(),
                    worker_agent: worker.agent.clone(),
                    instance: Some(instance.clone()),
                    role: role.clone(),
                    orchestrator: orchestrator
                        .map(|o| crate::inbox::Recipient::bound(o.pane, o.agent)),
                    arm_id: None,
                    seq: None,
                },
                // Asked under the inbox's lock, the one a delegation retires
                // the pane's tasks under: a clear may have replaced the
                // generation resolved above since.
                &|| registry.agent_is_live_on_pane(&worker.agent, &worker.pane),
            );
            if bound {
                #[cfg(test)]
                registry.pause_point("restore-task-bound").await;
                tracing::info!(task = %task.task_id, worker = %worker.agent, "team restore: a task delegated before the restart is owed by its restored worker");
            } else {
                registry
                    .work()
                    .task_carry_over_withdrawn(&task.task_id, &worker.agent);
                // PR #2660 review (Qodo): refused because the worker's older
                // tasks were retired in this run, which only this run's
                // memory says; the journal says so too, so a later restart
                // does not bind the task to the worker again.
                if inbox.pane_tasks_retired(&worker.pane) {
                    registry.work().task_superseded(&task.work);
                    tracing::info!(task = %task.task_id, "team restore: a task delegated before the restart was retired by a newer delegation or a restart of its worker");
                }
            }
        }

        #[cfg(feature = "e2e")]
        crate::task_completion::e2e_seams::record_restore_tasks(registry);
        relink_units(daemon, &read.lines, &launches, &live).await;
    }

    /// Record every dispatched unit that has not reported, whose terminal
    /// agent runs again in this run, under its old id and its old name. Its
    /// dispatcher is the successor of the generation that dispatched it
    /// (`refs.caller`), never another agent of the same work; while that
    /// successor is not back, the unit has none, so its report is kept, and
    /// it is given its dispatcher by a later relink once that is back.
    async fn relink_units(
        daemon: &Daemon<'_>,
        lines: &[Line],
        launches: &[LaunchRecord],
        live: &(dyn Fn(&AttemptId) -> Option<Live> + Sync),
    ) {
        let registry = daemon.registry;
        let mut reported: HashSet<&str> = HashSet::new();
        let mut ended: HashSet<&WorkId> = HashSet::new();
        let mut attempts_of: HashMap<&WorkId, Vec<&AttemptId>> = HashMap::new();
        // A dispatched orchestration's own work, under its dispatch's.
        let mut children: HashMap<&WorkId, Vec<&WorkId>> = HashMap::new();
        for line in lines {
            match &line.event {
                Event::Reported {
                    unit_id: Some(unit),
                    ..
                } => {
                    reported.insert(unit.as_str());
                }
                Event::Closed { work, how } if settles(*how) => {
                    ended.insert(work);
                }
                Event::AttemptStarted { work, attempt, .. } => {
                    let list = attempts_of.entry(work).or_default();
                    if !list.contains(&attempt) {
                        list.push(attempt);
                    }
                }
                Event::Opened {
                    work,
                    launch: Launch::Orchestration,
                    parent: Some(parent),
                    ..
                } => children.entry(parent).or_default().push(work),
                _ => {}
            }
        }
        for line in lines {
            let Event::Opened {
                work,
                launch: Launch::Dispatch,
                parent: Some(caller_work),
                refs,
                ..
            } = &line.event
            else {
                continue;
            };
            let Some(unit_id) = refs.unit_id.as_deref() else {
                continue;
            };
            // A dispatch an older build wrote names no caller, so nothing
            // says which agent dispatched it: it stays orphaned, its report
            // kept, and only a person closes it.
            let dispatcher = refs.caller.as_ref().and_then(live);
            // A unit carried over by an earlier relink while its dispatcher
            // was not back is given it once it is, even after it reported:
            // its kept report is not sent again, and only that dispatcher
            // closes it.
            if registry.dispatched_units().get(unit_id).is_some() {
                if let Some(dispatcher) = dispatcher {
                    adopt_dispatcher(daemon, unit_id, work, &dispatcher);
                }
                continue;
            }
            if reported.contains(unit_id) || ended.contains(work) {
                continue;
            }
            // The unit's terminal agent: its one agent, or its orchestrator,
            // whose attempts are under the orchestration's own work.
            let unit_attempts: Vec<&AttemptId> = std::iter::once(work)
                .chain(children.get(work).into_iter().flatten().copied())
                .flat_map(|w| attempts_of.get(w).into_iter().flatten().copied())
                .collect();
            let records: Vec<&LaunchRecord> = unit_attempts
                .iter()
                .filter_map(|attempt| launches.iter().find(|r| r.attempt == **attempt))
                .collect();
            let terminal = records.iter().find_map(|record| {
                let membership = record.tab_membership();
                let is_terminal = match &membership {
                    Some(crate::agent_pty::TabMembership::Orchestration {
                        is_start_role, ..
                    }) => *is_start_role,
                    _ => !record.is_role(),
                };
                if !is_terminal {
                    return None;
                }
                Some((live(&record.attempt)?, *record, membership))
            });
            let Some((unit_agent, record, membership)) = terminal else {
                continue;
            };
            let Some(worktree) = record.cwd.clone() else {
                continue;
            };
            let from_branch = || {
                refs.branch
                    .as_deref()
                    .and_then(|b| b.strip_prefix("agent/dispatch-"))
                    .map(str::to_string)
            };
            let name = refs
                .unit_name
                .clone()
                .or_else(from_branch)
                .unwrap_or_else(|| unit_id.to_string());
            let kind = match membership {
                Some(crate::agent_pty::TabMembership::Orchestration {
                    name: orchestration,
                    orchestration_id: Some(orchestration_id),
                    ..
                }) => crate::dispatched_units::UnitKind::Orchestration {
                    orchestration_id,
                    name: orchestration,
                    terminal_pane_id: unit_agent.pane.clone(),
                    terminal_agent_id: unit_agent.agent.clone(),
                },
                Some(_) => continue,
                None => crate::dispatched_units::UnitKind::Single {
                    pane_id: unit_agent.pane.clone(),
                    agent_id: unit_agent.agent.clone(),
                },
            };
            let folder = std::path::PathBuf::from(&worktree);
            let (clone_dir, existing_dir) = {
                let at = folder.clone();
                tokio::task::spawn_blocking(move || {
                    match crate::worktree_owner::main_worktree_if_linked(&at) {
                        Some(main) => (main, false),
                        None => (
                            crate::worktree_owner::main_worktree_of(&at).unwrap_or(at),
                            true,
                        ),
                    }
                })
                .await
                .unwrap_or_else(|_| (folder.clone(), true))
            };
            // No dispatcher back: none, an empty pane and agent nothing
            // holds, so its report is kept and only a person closes it.
            let (dispatcher_pane, dispatcher_agent) = dispatcher
                .as_ref()
                .map(|d| (d.pane.clone(), d.agent.clone()))
                .unwrap_or_default();
            let carried = registry.dispatched_units().carry_over(
                unit_id,
                crate::dispatched_units::NewUnit {
                    name: name.clone(),
                    worktree: folder,
                    branch: refs.branch.clone().unwrap_or_default(),
                    clone_dir,
                    existing_dir,
                    dispatcher: crate::dispatched_units::Dispatcher {
                        pane_id: dispatcher_pane.clone(),
                        agent_id: dispatcher_agent.clone(),
                    },
                    kind,
                    dispatched_at_ms: i64::try_from(line.ts_ms).unwrap_or(i64::MAX),
                },
            );
            if !carried {
                continue;
            }
            registry.work().unit_carried_over(
                unit_id,
                work,
                dispatcher.as_ref().map(|d| d.agent.as_str()),
                Some(caller_work),
            );
            registry.register_dispatch_return(
                &unit_agent.pane,
                &unit_agent.agent,
                unit_id,
                crate::dispatch_return::DispatchCaller {
                    pane_id: dispatcher_pane.clone(),
                    agent_id: dispatcher_agent.clone(),
                    unit_name: name,
                },
                None,
            );
            match dispatcher {
                Some(dispatcher) => {
                    tracing::info!(unit = %unit_id, dispatcher = %dispatcher.agent, "team restore: a unit dispatched before the restart reports to its restored dispatcher");
                }
                None => {
                    registry.orphan_caller_routes("", "");
                    tracing::info!(unit = %unit_id, "team restore: a unit dispatched before the restart is back before its dispatcher; its report is kept until that is back");
                }
            }
        }
    }

    /// Unit `unit_id` (dispatched as `work`), carried over by an earlier
    /// relink while its dispatcher was not back, reports to `dispatcher`,
    /// that dispatcher's successor, back now.
    fn adopt_dispatcher(daemon: &Daemon<'_>, unit_id: &str, work: &WorkId, dispatcher: &Live) {
        let registry = daemon.registry;
        let adopted = registry.dispatched_units().adopt_dispatcher(
            unit_id,
            crate::dispatched_units::Dispatcher {
                pane_id: dispatcher.pane.clone(),
                agent_id: dispatcher.agent.clone(),
            },
        );
        if !adopted {
            return;
        }
        let name = registry
            .dispatched_units()
            .get(unit_id)
            .map(|unit| unit.name.clone())
            .unwrap_or_else(|| unit_id.to_string());
        registry.adopt_orphaned_dispatch_caller(
            unit_id,
            crate::dispatch_return::DispatchCaller {
                pane_id: dispatcher.pane.clone(),
                agent_id: dispatcher.agent.clone(),
                unit_name: name,
            },
        );
        registry
            .work()
            .unit_carried_over(unit_id, work, Some(&dispatcher.agent), None);
        tracing::info!(unit = %unit_id, dispatcher = %dispatcher.agent, "team restore: a unit restored before its dispatcher reports to it, back now");
    }
}

#[cfg(test)]
#[path = "team_restore_tests.rs"]
mod tests;
