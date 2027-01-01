//! PRD #2662 M9f: a cluster deck's open tasks, unread reports and first
//! prompts, what its agents have not read of a worker or a unit that ended,
//! did not start or is blocked, each notice a full inbox refused, and what
//! its dispatched units came to, kept on its volume so a restart of the deck
//! does not lose them.
//!
//! The agents of a cluster deck go on working while the deck restarts, but
//! what joins them, the task ledger and the messages the inbox holds, is in
//! memory. This keeps them in one file, as they stand: a task before its
//! worker can have it, a report before its worker's `work-done` is answered,
//! an agent's first prompt before its start is, and what each comes to when
//! the inbox says it changed. The next daemon process binds the tasks again,
//! posts the messages again, and answers a finished unit as before.
//!
//! A message is posted at least once. What the inbox says is written after it
//! was said, so a deck that dies right after an agent confirmed one posts it
//! again, under the id it had.

// No Windows deck is a cluster deck, so none restores anything.
#![cfg_attr(not(unix), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::*;
use crate::report_recovery::{
    AcceptedReport, Destination, TaskBinding, TaskDelivery, TaskLookup, Tombstone, UnitEntry,
};

const FILE: &str = "team-work.json";

/// The subject of an agent's first prompt, by which it is kept.
pub(crate) const FIRST_PROMPT: &str = "first prompt";

/// The subject of what an orchestrator is told of a worker that never ran.
pub(crate) const NOT_STARTED: &str = "worker did not start";

/// The subject of what a dispatcher is told of a unit that never ran.
pub(crate) const UNIT_NOT_STARTED: &str = "dispatched unit did not start";

/// The subject of what an orchestrator is told of a worker that waits on its
/// provider.
pub(crate) const BLOCKED: &str = "worker blocked by a usage limit";

/// The subject of what an orchestrator is told of a worker, and a dispatcher
/// of a unit's agent, that was stopped at its memory limit.
pub(crate) const OUT_OF_MEMORY: &str = "agent stopped at its memory limit";

/// The deck's own messages that are kept, by subject: nothing says them again.
/// One of another subject is kept once it was saved as a notice the deck owes.
const KEPT: [&str; 7] = [
    FIRST_PROMPT,
    NOT_STARTED,
    UNIT_NOT_STARTED,
    BLOCKED,
    OUT_OF_MEMORY,
    super::WORKER_EXITED_SUBJECT,
    super::UNDELIVERED_SUBJECT,
];

/// The subject of what an orchestrator is told about a task its worker had
/// not confirmed when the deck restarted.
const UNCONFIRMED_SUBJECT: &str = "a task may not have arrived";

/// The subject of what every orchestrator is told when the file could not be
/// read.
const UNREADABLE_SUBJECT: &str = "open tasks may be lost";

/// A task a worker owes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct OpenTask {
    id: String,
    binding: TaskBinding,
    /// Whether the worker confirmed receiving it.
    confirmed: bool,
    /// Whether it was saved to be posted next, in place of the task its
    /// worker had until then.
    #[serde(default)]
    coming: bool,
    /// Whether its orchestrator was told that its worker is blocked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    block_told: bool,
}

impl OpenTask {
    pub(super) fn is(&self, id: &str) -> bool {
        self.id == id
    }
}

/// What an orchestrator is told once in a notice of the deck's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Told {
    /// The worker that has this task is blocked.
    Blocked(String),
    /// This agent did not start, or was stopped at its memory limit.
    Lost(String),
}

/// A report, or one of the deck's messages that are [`KEPT`], that its
/// recipient has not confirmed, as it is posted, or a notice it is owed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct UnreadMessage {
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
    /// `None` for a message of the deck's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report: Option<AcceptedReport>,
    /// The task's binding and the report's digest, for a worker that runs
    /// `work-done` again because the restart cut its answer off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    digest: Option<[u8; 32]>,
    /// For a notice that was not posted yet: what it tells, which counts as
    /// told once it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owed: Option<Vec<Told>>,
}

impl UnreadMessage {
    /// `message`, while it waits for an agent.
    fn of(message: &crate::inbox::Message) -> Option<Self> {
        if message.state.is_terminal() {
            return None;
        }
        Some(Self {
            message_id: message.id.to_string(),
            to: message.recipient.clone()?,
            from: message.from.clone(),
            subject: message.subject.clone(),
            body: message.body.to_string(),
            body_trust: message.body_trust,
            spill_path: message.spill_path.clone(),
            preface: message.preface.clone(),
            report: None,
            digest: None,
            owed: None,
        })
    }
}

/// A dispatched unit that reported, or that ended without a report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FinishedUnit {
    id: String,
    /// The pane and agent it reports from.
    terminals: Vec<(String, String)>,
    outcome: UnitEntry,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct TeamWork {
    tasks: Vec<OpenTask>,
    /// The messages nobody confirmed.
    #[serde(rename = "reports")]
    unread: Vec<UnreadMessage>,
    #[serde(default)]
    units: Vec<FinishedUnit>,
    /// The agents that did not start or were stopped at their memory limit
    /// whose orchestrator or dispatcher was told, by agent id: written with
    /// the message that told it.
    #[serde(default)]
    told_failures: std::collections::BTreeSet<String>,
}

impl HubState {
    /// Owe `to` the notice `content`, which tells `tells` and is held in the
    /// ledger as `report` once it is posted. [`InboxHub::post_owed_notices`]
    /// posts it when there is room; until then every save has it, one at the
    /// next [`InboxHub::tick`] included.
    pub(super) fn owe(
        &mut self,
        to: Recipient,
        content: Content,
        report: Option<AcceptedReport>,
        tells: Vec<Told>,
    ) {
        let id = MessageId::generate(self.inbox.deck());
        if self.keeps_team_work && !tells.is_empty() {
            self.unsaved.insert(id.to_string());
        }
        self.unposted.push(UnreadMessage {
            message_id: id.to_string(),
            to,
            from: content.from,
            subject: content.subject,
            body: content.body,
            body_trust: content.body_trust,
            spill_path: content.spill_path,
            preface: content.preface,
            report,
            digest: None,
            owed: Some(tells),
        });
    }

    /// [`Self::owe`] each of [`Self::owed_notices`].
    pub(super) fn hold_owed_notices(&mut self) {
        for (to, subject, body) in std::mem::take(&mut self.owed_notices) {
            self.owe(
                to,
                Content::from_deck(NOTICE_REASON, subject, body),
                None,
                Vec::new(),
            );
        }
    }

    fn note_told(&mut self, told: &Told) {
        let _ = match told {
            Told::Lost(agent) => {
                self.told_failures.insert(agent.clone());
                Ok(())
            }
            Told::Blocked(id) => self.guarded_section(|_, reports| {
                if let Some(task) = reports.tasks.open_task_mut(id) {
                    task.block_told = true;
                }
            }),
        };
    }

    /// Whether `told` was, or no longer needs to be.
    fn was_told(&self, told: &Told) -> bool {
        match told {
            Told::Lost(agent) => self.told_failures.contains(agent),
            Told::Blocked(id) => {
                let told = self.guarded_read(|reports| match reports.tasks.lookup(id) {
                    TaskLookup::Open(task) => task.block_told,
                    _ => true,
                });
                told.unwrap_or(true)
            }
        }
    }
}

/// The file, and what it holds.
pub(super) struct TeamWorkFile {
    dir: PathBuf,
    /// `None` when it is not known, as after a write that failed.
    written: Option<TeamWork>,
    /// What is there cannot be read. It is moved aside before anything is
    /// written in its place.
    unreadable: bool,
}

impl TeamWorkFile {
    fn save(&mut self, work: TeamWork) -> std::io::Result<()> {
        let path = self.dir.join(FILE);
        if self.unreadable {
            let kept = format!(
                "team-work.unreadable-{}.json",
                chrono::Utc::now().timestamp()
            );
            std::fs::rename(&path, self.dir.join(&kept))?;
            tracing::error!(
                kept,
                "the file the deck's open tasks could not be read from was kept"
            );
            self.unreadable = false;
        }
        if self.written.as_ref() == Some(&work) {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&work)?;
        self.written = None;
        crate::substrate::cluster_state::write_owner_only(&self.dir, &path, &bytes)?;
        self.written = Some(work);
        Ok(())
    }
}

/// The ids of the messages the deck in `dir` posts again once it is back.
pub(crate) fn unread_messages(dir: &Path) -> HashSet<String> {
    let unread = load(dir).unwrap_or_default().unread.into_iter();
    unread.map(|message| message.message_id).collect()
}

/// The ids of the units whose reports the deck in `dir` took.
pub(crate) fn finished_units(dir: &Path) -> HashSet<String> {
    let units = load(dir).unwrap_or_default().units.into_iter();
    units
        .filter(|unit| !matches!(unit.outcome, UnitEntry::Ended { .. }))
        .map(|unit| unit.id)
        .collect()
}

/// The agents, each after its pane, whose units ended without a report, by
/// the unit's id, as left in `dir`: their dispatchers were told, or are owed
/// the notice there.
pub(crate) fn ended_units(dir: &Path) -> HashMap<String, Vec<(String, String)>> {
    let units = load(dir).unwrap_or_default().units.into_iter();
    units
        .filter(|unit| matches!(unit.outcome, UnitEntry::Ended { .. }))
        .map(|unit| (unit.id, unit.terminals))
        .collect()
}

/// What was left in `dir`, or why it cannot be read, without its words.
fn load(dir: &Path) -> Result<TeamWork, String> {
    use crate::substrate::cluster_state::{parse_error, read_trusted};
    match read_trusted(&dir.join(FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| parse_error(&e)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TeamWork::default()),
        Err(e) => Err(e.to_string()),
    }
}

impl InboxHub {
    /// [`Self::save_team_work`], where nobody can be told that it failed: what
    /// was not written is written with the next change, and is missing only
    /// from a deck that restarts before that.
    pub(crate) fn keep_team_work(&self) {
        if let Err(why) = self.save_team_work(None) {
            tracing::warn!("the deck's open tasks and reports could not be saved: {why}");
        }
    }

    /// Write the open tasks and the unread reports as they stand, when they
    /// changed, with `coming` among them unless that fails. Nothing on a deck
    /// that does not keep them. Blocking, and not for a caller that holds the
    /// inbox's lock.
    fn save_team_work(&self, coming: Option<OpenTask>) -> Result<(), String> {
        // Held over the reading, so an older one is never written last, and
        // over taking `coming` out again, so no other save writes it.
        let mut file = self.team_work.lock().unwrap_or_else(|e| e.into_inner());
        let Some(file) = file.as_mut() else {
            return Ok(());
        };
        let id = coming.as_ref().map(|task| task.id.clone());
        let tried = {
            let mut st = self.lock();
            st.coming_tasks.extend(coming);
            st.unsaved.clone()
        };
        let saved = match self.team_work_now() {
            Some(work) => {
                let own = work.unread.iter().filter(|m| m.report.is_none());
                self.lock().saved_own = own.map(|m| m.message_id.clone()).collect();
                file.save(work).map_err(|e| e.to_string())
            }
            None => Err("the deck's record of its tasks is damaged, until it restarts".into()),
        };
        // Also when it failed: a repeat after a restart is better than silence.
        self.lock().unsaved.retain(|id| !tried.contains(id));
        if let (Err(_), Some(id)) = (&saved, id) {
            self.lock().coming_tasks.retain(|task| !task.is(&id));
        }
        saved
    }

    /// Whether a task could be saved now: the file is written once as it
    /// stands. Blocking, as [`Self::save_team_work`].
    pub(crate) fn check_team_work(&self) -> Result<(), String> {
        let mut file = self.team_work.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(file) = file.as_mut() {
            file.written = None;
        }
        drop(file);
        self.save_team_work(None)
    }

    /// The deck is about to let go of its agents, which go on without it.
    pub(crate) fn note_stopping(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether this deck keeps its open tasks and unread reports.
    pub(crate) fn keeps_team_work(&self) -> bool {
        self.lock().keeps_team_work
    }

    /// Save task `id`, bound as `binding`, before it is posted: the post is
    /// what lets its worker have it. After an error it must not be posted. One
    /// whose post is refused leaves the file with the next save.
    /// Blocking, as [`Self::save_team_work`].
    pub(crate) fn save_coming_task(&self, id: &str, binding: TaskBinding) -> Result<(), String> {
        self.save_team_work(Some(OpenTask {
            id: id.to_string(),
            binding,
            confirmed: false,
            coming: true,
            block_told: false,
        }))
    }

    #[cfg(test)]
    pub(crate) fn hold_team_work_for_test(&self) -> impl Drop + '_ {
        self.team_work.lock().unwrap()
    }

    /// What a save would write now.
    #[cfg(test)]
    pub(crate) fn team_work_for_test(&self) -> String {
        serde_json::to_string(&self.team_work_now().unwrap()).unwrap()
    }

    /// `None` when the report state is torn: what was written stays.
    fn team_work_now(&self) -> Option<TeamWork> {
        let mut st = self.lock();
        st.hold_owed_notices();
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
                coming: false,
                block_told: task.block_told,
            });
            let unread = reports.accepted.iter().filter_map(|(id, report)| {
                let message = st.inbox.get(id, &report.original.pane_id)?;
                let unread = UnreadMessage::of(message)?;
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
                Some(UnreadMessage {
                    report: Some(report.clone()),
                    digest,
                    ..unread
                })
            });
            let own = st.inbox.messages().filter(|message| {
                matches!(message.from, crate::inbox::Sender::Deck { .. })
                    && (KEPT.contains(&message.subject.as_str())
                        || st.saved_own.contains(message.id.as_str()))
            });
            // A unit that ended without a report is kept as ended, or the
            // next start would tell its dispatcher again. A closed unit's
            // outcome is not kept. One whose pane is being restarted is, and
            // so is each while the deck itself stops, which lets go of every
            // agent (read after the agents, as it is set before they go); the
            // next start leaves out what was closed.
            let units = reports.units.reported_or_ended().filter_map(|(id, entry)| {
                let mut terminals = reports.units.generations_of(id);
                let live = st.live_agent.as_ref();
                let kept = matches!(entry, UnitEntry::Ended { .. })
                    || terminals
                        .iter()
                        .any(|(pane, agent)| live.is_none_or(|live| live(pane, agent)))
                    || reports.publications.values().any(|p| p.names_unit(id))
                    || self.stopping.load(std::sync::atomic::Ordering::SeqCst);
                terminals.sort();
                kept.then(|| FinishedUnit {
                    id: id.clone(),
                    terminals,
                    outcome: entry.clone(),
                })
            });
            let coming = st.coming_tasks.iter().cloned();
            // The next process says this one itself.
            let unposted = st.unposted.iter();
            let unposted = unposted.filter(|m| m.subject != UNCONFIRMED_SUBJECT);
            let unread = unread.chain(own.filter_map(UnreadMessage::of));
            let mut work = TeamWork {
                tasks: tasks.chain(coming).collect(),
                unread: unread.chain(unposted.cloned()).collect(),
                units: units.collect(),
                told_failures: st.told_failures.clone(),
            };
            work.tasks.sort_by(|a, b| a.id.cmp(&b.id));
            work.unread.sort_by(|a, b| a.message_id.cmp(&b.message_id));
            work.units.sort_by(|a, b| a.id.cmp(&b.id));
            work
        });
        work.ok()
    }

    /// Keep the open tasks and unread reports in `dir` from now on, starting
    /// with what the daemon process before this one left there: each task is
    /// owed by its worker again, each unread message is posted again, each
    /// unit that reported and owes nothing is answered as one that did, and an
    /// orchestrator is told of a task its worker had not
    /// confirmed. When what was left cannot be read, it is kept under another
    /// name and each of `orchestrators` is told. Only for agents that `live`
    /// says are still here: pane, then agent. What a worker or a unit owes is
    /// also taken back for one that `ended` says has ended since; the caller
    /// settles its end after this. `units` is where each dispatched unit
    /// reports from now, by its id. Blocking.
    pub(crate) fn restore_team_work(
        &self,
        dir: &Path,
        orchestrators: &[Recipient],
        live: &dyn Fn(&str, &str) -> bool,
        ended: &dyn Fn(&str, &str) -> bool,
        units: &HashMap<String, (String, String)>,
    ) {
        let owes = |pane: &str, agent: &str| live(pane, agent) || ended(pane, agent);
        let read = load(dir);
        let unreadable = read.is_err();
        let mut left = read.unwrap_or_else(|why| {
            tracing::error!(
                "the deck's open tasks could not be read, so they are not carried over: {why}"
            );
            let told = orchestrators.iter().cloned();
            self.lock()
                .owed_notices
                .extend(told.map(|to| (to, UNREADABLE_SUBJECT, UNREADABLE_NOTICE.to_string())));
            TeamWork::default()
        });
        let lives = |to: &Recipient| {
            let agent = to.agent_id.as_deref();
            agent.is_some_and(|agent| live(&to.pane_id, agent))
        };
        // A worker owes one task: the one it was about to get, whether it did
        // or not, before the one that would have ended.
        left.tasks.sort_by_key(|task| !task.coming);
        for task in &left.tasks {
            let mut binding = task.binding.clone();
            binding.orchestrator = binding.orchestrator.filter(|to| lives(to));
            let (pane, agent) = (binding.worker_pane.clone(), binding.worker_agent.clone());
            let (role, orchestrator) = (binding.role.clone(), binding.orchestrator.clone());
            if !self.carry_over_task(&task.id, binding, &|| owes(&pane, &agent)) {
                continue;
            }
            if task.block_told {
                self.lock().note_told(&Told::Blocked(task.id.clone()));
            }
            // The end of one that ended is all its orchestrator is told.
            if task.confirmed || ended(&pane, &agent) {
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
        let unread = left.unread.iter().filter(|message| lives(&message.to));
        let mut st = self.lock();
        st.unposted.extend(unread.cloned());
        let ids = st.unposted.iter().map(|m| m.message_id.clone());
        st.saved_own = ids.collect();
        st.told_failures = left.told_failures.clone();
        st.keeps_team_work = true;
        drop(st);
        self.post_unposted();
        let _ = self.lock().guarded_section(|_, reports| {
            for unit in &left.units {
                // Its pane may have been restarted since this was saved.
                for (pane, agent) in unit.terminals.iter().chain(units.get(&unit.id)) {
                    // One registered to report again keeps that.
                    if owes(pane, agent) && reports.units.unit_of(pane, agent).is_none() {
                        reports.units.index(pane, agent, &unit.id);
                        reports.units.set(&unit.id, unit.outcome.clone());
                    }
                }
            }
        });
        *self.team_work.lock().unwrap_or_else(|e| e.into_inner()) = Some(TeamWorkFile {
            dir: dir.to_path_buf(),
            written: Some(left),
            unreadable,
        });
        self.keep_team_work();
        self.post_owed_notices();
    }

    /// The open tasks of worker `(pane, agent)` whose orchestrators do not
    /// know yet that it is blocked, each with its orchestrator.
    pub(crate) fn tasks_untold_of_a_block(
        &self,
        pane: &str,
        agent: &str,
    ) -> Vec<(String, Recipient)> {
        let untold = self.lock().guarded_read(|reports| {
            let ids = reports.tasks.awaiting_report_of_generation(pane, agent);
            let of = |id: String| match reports.tasks.lookup(&id) {
                TaskLookup::Open(task) if !task.block_told => {
                    Some((id, task.binding.orchestrator.clone()?))
                }
                _ => None,
            };
            ids.into_iter().filter_map(of).collect()
        });
        untold.unwrap_or_default()
    }

    /// Owe `to` a notice that tells `told`, and post it now when there is
    /// room. It counts as told once it is posted, and is saved so together
    /// with the message. With `once`, nothing when each of that was told or is
    /// owed already; a caller without it has its own claim on the notice.
    /// Whether it is posted or owed. Blocking, as [`Self::save_team_work`].
    pub(crate) fn owe_telling(
        &self,
        to: Recipient,
        subject: &'static str,
        body: String,
        told: Vec<Told>,
        once: bool,
    ) -> bool {
        let settled = |st: &HubState| {
            let owed = st.unposted.iter().filter(|notice| notice.to == to);
            let owed: Vec<&Told> = owed.flat_map(|n| n.owed.iter().flatten()).collect();
            told.iter().all(|t| owed.contains(&t) || st.was_told(t))
        };
        let mut st = self.lock();
        if once && settled(&st) {
            return true;
        }
        let content = Content::from_deck(NOTICE_REASON, subject, body);
        st.owe(to.clone(), content, None, told.clone());
        drop(st);
        // Before an agent can read it: a deck killed between the two would
        // say it again as another message.
        self.keep_team_work();
        self.post_owed_notices();
        settled(&self.lock())
    }

    /// Forget what was told of agents other than `agents`.
    pub(crate) fn keep_told_failures(&self, agents: &HashSet<String>) {
        self.lock().told_failures.retain(|id| agents.contains(id));
    }

    /// Post each owed notice, and each message from before the restart, that
    /// there is room for now.
    pub(super) fn post_unposted(&self) {
        let ids: Vec<String> = {
            let st = self.lock();
            let ids = st.unposted.iter().map(|unread| unread.message_id.clone());
            ids.filter(|id| !st.unsaved.contains(id)).collect()
        };
        for id in ids {
            self.post_again(&id);
        }
    }

    /// Post the unposted message `id`, which stays one while there is no room
    /// for it: taken out and put back under one lock, so every save has it.
    fn post_again(&self, id: &str) {
        let mut st = self.lock();
        let Some(at) = st.unposted.iter().position(|m| m.message_id == id) else {
            return;
        };
        let unread = st.unposted.remove(at);
        let again = unread.clone();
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
            provenance: report.as_ref().map(|report| report.provenance.clone()),
        };
        let first = unread.owed.is_some();
        let gone = to.agent_id.as_deref().is_some_and(|agent| {
            let live = st.live_agent.as_ref();
            live.is_some_and(|live| !live(&to.pane_id, agent))
        });
        let post = |st: &mut HubState| {
            if gone {
                return Err(PostError::RecipientGone {
                    pane_id: to.pane_id.clone(),
                });
            }
            let now = Instant::now();
            // Its inbox had room for one that was posted before the restart.
            if first {
                return st.inbox.post_direct(now, to.clone(), content);
            }
            st.inbox.reserve_reply()?;
            let posted = st.inbox.post_reserved_reply(now, to.clone(), content);
            if posted.is_err() {
                st.inbox.release_reply();
            }
            posted
        };
        let posted = match report {
            // Also while the report state is torn.
            None => Ok(post(&mut st)),
            Some(report) => st.guarded_section(|st, reports| {
                if let (false, Some(task), Some(digest)) = (gone, &report.task_id, unread.digest) {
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
                let id = post(st)?;
                reports.accepted.insert(id.to_string(), report);
                Ok(id)
            }),
        };
        if matches!(&posted, Ok(Err(why)) if why.is_for_room()) {
            st.unposted.insert(at, again);
            return;
        }
        if matches!(posted, Ok(Ok(_))) {
            for told in unread.owed.iter().flatten() {
                st.note_told(told);
            }
            drain_events(&mut st);
        }
        drop(st);
        match posted {
            Ok(Ok(_)) => match &to.agent_id {
                Some(agent) => self.dispatch_agent(&to.pane_id, agent),
                None => self.dispatch_pane(&to.pane_id),
            },
            Ok(Err(e)) => {
                tracing::warn!(message_id = %unread.message_id, error = %e, "inbox: could not post an owed notice, or a message from before the restart");
            }
            Err(_) => self.lock().log_torn_once("restore_team_work"),
        }
    }
}

const UNREADABLE_NOTICE: &str = "DOT Deck restarted and could not read which tasks were open and \
    which reports were unread, so it may have lost some. Ask each of your workers what it is \
    working on and what it has finished. A report for a task the deck lost may not reach you: \
    delegate that task again.";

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
