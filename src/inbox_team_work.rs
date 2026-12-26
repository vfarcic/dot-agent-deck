//! PRD #2662 M9f: a cluster deck's open tasks and unread reports, kept on its
//! volume so a restart of the deck does not lose them.
//!
//! The agents of a cluster deck go on working while the deck restarts, but
//! what joins them, the task ledger and the reports the inbox holds, is in
//! memory. This keeps both in one file, as they stand: a task before it is
//! sent to its worker, a report before its worker's `work-done` is answered,
//! and what either comes to when the inbox says it changed. The next daemon
//! process binds the tasks again and posts the reports again, under their own
//! ids, so a report that arrived twice is one its orchestrator has read.

// No Windows deck is a cluster deck, so none restores anything.
#![cfg_attr(not(unix), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::*;
use crate::report_recovery::{
    AcceptedReport, Destination, TaskBinding, TaskDelivery, TaskLookup, Tombstone,
};

const FILE: &str = "team-work.json";

/// The subject of what an orchestrator is told about a task its worker had
/// not confirmed when the deck restarted.
const UNCONFIRMED_SUBJECT: &str = "a task may not have arrived";

/// A task a worker owes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OpenTask {
    id: String,
    binding: TaskBinding,
    /// Whether the worker confirmed receiving it.
    confirmed: bool,
}

/// A report its recipient has not confirmed, as it is posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UnreadReport {
    message_id: String,
    to: Recipient,
    from: crate::inbox::Sender,
    subject: String,
    body: String,
    body_trust: crate::inbox::BodyTrust,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spill_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preface: Option<String>,
    report: AcceptedReport,
    /// The task's binding and the report's digest, for a worker that runs
    /// `work-done` again because the restart cut its answer off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TeamWork {
    tasks: Vec<OpenTask>,
    reports: Vec<UnreadReport>,
}

/// The file, and what it holds.
pub(super) struct TeamWorkFile {
    dir: PathBuf,
    written: TeamWork,
}

/// The ids of the reports the deck in `dir` posts again once it is back.
pub(crate) fn unread_reports(dir: &Path) -> HashSet<String> {
    let reports = load(dir).reports.into_iter();
    reports.map(|report| report.message_id).collect()
}

fn load(dir: &Path) -> TeamWork {
    let path = dir.join(FILE);
    let read = crate::substrate::cluster_state::read_trusted(&path)
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(std::io::Error::other));
    match read {
        Ok(work) => work,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TeamWork::default(),
        // The agents and their work are safe without it: a report in it is a
        // file of the retained store too.
        Err(e) => {
            tracing::warn!(error = %e, "the deck's open tasks could not be read; they are not carried over");
            TeamWork::default()
        }
    }
}

impl InboxHub {
    /// Write the open tasks and the unread reports as they stand, when they
    /// changed. Nothing on a deck that does not keep them. Blocking.
    pub(crate) fn keep_team_work(&self) {
        // Held over the reading, so an older one is never written last.
        let mut file = self.team_work.lock().unwrap_or_else(|e| e.into_inner());
        let Some(file) = file.as_mut() else {
            return;
        };
        let Some(work) = self.team_work_now() else {
            return;
        };
        if work == file.written {
            return;
        }
        let written = serde_json::to_vec_pretty(&work)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let path = file.dir.join(FILE);
                crate::substrate::cluster_state::write_owner_only(&file.dir, &path, &bytes)
            });
        match written {
            Ok(()) => file.written = work,
            Err(e) => {
                tracing::warn!(error = %e, "the deck's open tasks and reports could not be saved");
            }
        }
    }

    /// `None` when the report state is torn: what was written stays.
    fn team_work_now(&self) -> Option<TeamWork> {
        let st = self.lock();
        let work = st.guarded_read(|reports| {
            let tasks = reports.tasks.open().map(|(id, task)| OpenTask {
                id: id.to_string(),
                binding: TaskBinding {
                    // Of this process's own timers.
                    arm_id: None,
                    seq: None,
                    ..task.binding.clone()
                },
                confirmed: task.delivery == TaskDelivery::Acknowledged,
            });
            let unread = reports.accepted.iter().filter_map(|(id, report)| {
                let message = st.inbox.get(id, &report.original.pane_id)?;
                if message.state.is_terminal() {
                    return None;
                }
                let settled = report
                    .task_id
                    .as_deref()
                    .map(|task| reports.tasks.lookup(task));
                let digest = match settled {
                    Some(TaskLookup::Settled(task)) => match &task.tombstone {
                        Tombstone::Reported { digest, .. } => *digest,
                        _ => None,
                    },
                    _ => None,
                };
                Some(UnreadReport {
                    message_id: id.clone(),
                    to: message.recipient.clone()?,
                    from: message.from.clone(),
                    subject: message.subject.clone(),
                    body: message.body.to_string(),
                    body_trust: message.body_trust,
                    spill_path: message.spill_path.clone(),
                    preface: message.preface.clone(),
                    report: report.clone(),
                    digest,
                })
            });
            let mut work = TeamWork {
                tasks: tasks.collect(),
                reports: unread.collect(),
            };
            work.tasks.sort_by(|a, b| a.id.cmp(&b.id));
            work.reports.sort_by(|a, b| a.message_id.cmp(&b.message_id));
            work
        });
        work.ok()
    }

    /// Keep the open tasks and unread reports in `dir` from now on, starting
    /// with what the daemon process before this one left there: each task is
    /// owed by its worker again, each report is posted to its orchestrator
    /// again, and an orchestrator is told of a task its worker had not
    /// confirmed. Only for agents that `live` says are still here: pane, then
    /// agent. Blocking.
    pub(crate) fn restore_team_work(&self, dir: &Path, live: &dyn Fn(&str, &str) -> bool) {
        let left = load(dir);
        let lives = |to: &Recipient| {
            let agent = to.agent_id.as_deref();
            agent.is_some_and(|agent| live(&to.pane_id, agent))
        };
        for task in &left.tasks {
            let mut binding = task.binding.clone();
            binding.orchestrator = binding.orchestrator.filter(|to| lives(to));
            let (pane, agent) = (binding.worker_pane.clone(), binding.worker_agent.clone());
            let (role, orchestrator) = (binding.role.clone(), binding.orchestrator.clone());
            if !self.carry_over_task(&task.id, binding, &|| live(&pane, &agent)) || task.confirmed {
                continue;
            }
            let mut st = self.lock();
            let _ = st.guarded_section(|_, reports| {
                // Not confirmed until its report says so: another restart
                // tells the orchestrator again.
                if let Some(open) = reports.tasks.open_task_mut(&task.id) {
                    open.delivery = TaskDelivery::Ended;
                }
            });
            if let Some(orchestrator) = orchestrator {
                let told = compose_unconfirmed_notice(&task.id, &role);
                st.owed_notices
                    .push((orchestrator, UNCONFIRMED_SUBJECT, told));
            }
        }
        for report in &left.reports {
            if lives(&report.to) {
                self.post_report_again(report.clone());
            }
        }
        *self.team_work.lock().unwrap_or_else(|e| e.into_inner()) = Some(TeamWorkFile {
            dir: dir.to_path_buf(),
            written: left,
        });
        self.keep_team_work();
        self.post_owed_notices();
    }

    fn post_report_again(&self, unread: UnreadReport) {
        let to = unread.to.clone();
        let report = unread.report;
        let content = Content {
            from: unread.from,
            subject: unread.subject,
            body: unread.body,
            body_trust: unread.body_trust,
            spill_path: unread.spill_path,
            id: MessageId::parse(&unread.message_id),
            preface: unread.preface,
            provenance: Some(report.provenance.clone()),
        };
        let mut st = self.lock();
        let posted = st.guarded_section(|st, reports| {
            if let (Some(task), Some(digest)) = (&report.task_id, unread.digest) {
                let binding = TaskBinding {
                    worker_pane: report.producer.pane_id.clone(),
                    worker_agent: report.producer.agent_id.clone(),
                    instance: None,
                    role: report.producer.role.clone().unwrap_or_default(),
                    orchestrator: Some(to.clone()),
                    arm_id: None,
                    seq: None,
                };
                if reports.tasks.bind(task, binding).is_ok() {
                    let _ = reports.tasks.settle(
                        task,
                        Tombstone::Reported {
                            report_id: report.report_id.clone(),
                            digest: Some(digest),
                            destination: Destination::Inbox,
                        },
                    );
                }
            }
            st.inbox.reserve_reply()?;
            let posted = st
                .inbox
                .post_reserved_reply(Instant::now(), to.clone(), content);
            match posted {
                Ok(id) => {
                    reports.accepted.insert(id.to_string(), report);
                    Ok(())
                }
                Err(e) => {
                    st.inbox.release_reply();
                    Err(e)
                }
            }
        });
        drop(st);
        match posted {
            Ok(Ok(())) => match &to.agent_id {
                Some(agent) => self.dispatch_agent(&to.pane_id, agent),
                None => self.dispatch_pane(&to.pane_id),
            },
            Ok(Err(e)) => {
                tracing::warn!(message_id = %unread.message_id, error = %e, "a report could not be posted again after the restart; it stays among the deck's kept reports");
            }
            Err(_) => self.lock().log_torn_once("restore_team_work"),
        }
    }
}

/// What the orchestrator is told about task `id`, sent to its worker in role
/// `role` and not confirmed when the deck restarted.
fn compose_unconfirmed_notice(id: &str, role: &str) -> String {
    format!(
        "DOT Deck restarted before the worker in role {} confirmed task {id}, so the task may not \
         have arrived, and it is not sent again. If the worker shows no sign of working on it, \
         delegate it again: that replaces this one. If it did arrive, its report comes as usual.",
        crate::state::quote_untrusted_role(role),
    )
}
