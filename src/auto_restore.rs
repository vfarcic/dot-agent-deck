//! PRD #1790: the daemon brings back, on its own, the agents a restart
//! interrupted — the 2026-12-01 decision "without any user interaction".
//!
//! **What comes back.** After its start, once the work journal is open, the
//! daemon reads what the restart interrupted
//! ([`crate::interrupted_work_daemon::snapshot`]) and, for the runs it is
//! responsible for (below), brings back each single agent whose verdict is
//! [`RestoreVerdict::Resume`] with its conversation, Restore only: it is
//! posted [`crate::interrupted_work::RESTART_NOTE_ONLY`] and waits. An agent
//! of a type the deck cannot resume at all (no
//! [`crate::agent_registry::ResumeSpec`]) is started over in its folder with
//! nothing sent, a dispatched unit's saved task included: a person sends it
//! with Send saved task ([`crate::agent_restore::send_saved_task`]). Nothing
//! else comes back on its own (decision D3): a failed resume, an agent with
//! no conversation id, a shell, an agent of an unknown type, a team role.
//! Capability is read from [`crate::agent_registry`], never from a list of
//! agents written here. Each agent goes through Stage 3's checks
//! ([`crate::agent_restore::restore_automatically`],
//! [`crate::agent_restore::start_over_automatically`]), one item after
//! another, oldest interruption first, retrying while another restore holds
//! the state directory's restore lock.
//!
//! **Which runs.** One file per daemon run under `<state_dir>/auto-restore/`
//! ([`RunFile`]) says which dead runs that start took responsibility for
//! (`decided_runs`). A start decides every dead run no file names yet; the
//! first start with an empty store brings back only the dead run with the
//! newest journal line, so a long history does not come back at once, and
//! records that it took responsibility for everything up to that run
//! (`adopted_through_ms`, review R8), so no older run becomes a candidate
//! later. A run from before this boot of the computer is not brought back
//! (decision D1): its run file's boot id says so, or, for a run with no file
//! (an older build's), its newest journal line predates this boot's time; when
//! neither can be told, it is not brought back either (review R9).
//!
//! **The crash-loop guard** (decision D12). A run that brought agents back
//! writes `stable` five minutes after it settled ([`STABLE_AFTER`]), and a
//! graceful stop writes `stopped` before it stops any agent
//! ([`AutoRestore::record_stopped`], from
//! [`crate::agent_pty::AgentPtyRegistry::shutdown_all_graceful`]); one that
//! cannot be written leaves the run not cleanly stopped. A start
//! that finds a dead run which brought agents back, is neither stable nor
//! stopped, and was planning, running or settled, holds: it brings nothing
//! back, and the runs it decided stay for a person for good.
//!
//! **Not spawning twice** (review R7, [`AutoRestore::admit`]). From
//! planning until settled, a client's start of the same command in the same
//! folder as a planned agent is refused ([`AUTO_RESTORE_PENDING`]); one that
//! arrives while planning has not resolved is refused when it matches any
//! launch record. Once settled, a saved workspace's start (`from_snapshot`)
//! of an agent the restore brought back and that still runs is refused
//! ([`AUTO_RESTORE_ALREADY_BACK`]); a start that does not say where it came
//! from is refused only until the run is stable. Review N2
//! ([`snapshot_refusal`]): in every phase, a saved workspace's start of an
//! agent that is listed as interrupted and was not brought back is refused
//! ([`crate::interrupted_work::AUTO_RESTORE_LISTED`]).
//!
//! **Not dismissed from under it** (issue #2780,
//! [`AutoRestore::still_bringing_back`]). While planning (unless its switch
//! was not on when it started, so its plan starts nothing), and while running
//! for the agents it claimed and has no outcome for yet, a person's dismissal
//! or reclaim of their item, or a reclaim of a worktree holding one of their
//! folders, is refused `being-restored`: the restore reads
//! the list again before it starts each item, and an item dismissed
//! meanwhile would leave its agents out. An agent left out that way all the
//! same reads `no-longer-listed`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::agent_pty::AgentPtyRegistry;
use crate::event::{AgentType, BroadcastMsg};
use crate::interrupted_work::{
    AUTO_RESTORE_HELD_CONFIG, AUTO_RESTORE_HELD_CRASH, AUTO_RESTORE_HELD_STORE,
    AUTO_RESTORE_REASON_COMPUTER_RESTARTED, AutoRestoreHeld, AutoRestoreOutcome,
    AutoRestoreOutcomeKind, AutoRestorePhase, AutoRestoreStatus, ComesBack, ItemKind,
    RestoreReason, RestoreRefusal, RestoreRefused, RestoreVerdict,
};
use crate::launch_records::{LaunchRead, LaunchRecord};
use crate::platform::trusted_dir::{TrustedDir, valid_component};
use crate::work_journal::{AttemptId, Event, JournalRead, WorkId};

pub use crate::interrupted_work::{
    AUTO_RESTORE_ALREADY_BACK, AUTO_RESTORE_ALREADY_BACK_WAIT, AUTO_RESTORE_PENDING,
};

/// The environment switch; `off` (or `0`, `false`, `no`) turns automatic
/// restore off and wins over `[daemon] restore_after_restart`.
pub const AUTO_RESTORE_ENV: &str = "DOT_AGENT_DECK_AUTO_RESTORE";
/// e2e only: [`STABLE_AFTER`] in seconds, so lane-1 tests do not wait five
/// minutes.
pub const STABLE_SECS_ENV: &str = "DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS";
/// e2e only: the boot id this process reports, so a test can model a
/// computer restart.
pub const BOOT_ID_ENV: &str = "DOT_AGENT_DECK_TEST_BOOT_ID";
/// e2e only: milliseconds the planning step waits before it reads anything,
/// with the phase still planning, so a test can send a client's start while
/// the plan is unresolved (review R7).
pub const PLAN_DELAY_MS_ENV: &str = "DOT_AGENT_DECK_TEST_AUTO_RESTORE_PLAN_DELAY_MS";
/// e2e only: the time this computer booted, in milliseconds since the Unix
/// epoch, or `unknown`, so a test can model work from before a reboot
/// (review R9).
pub const BOOT_TIME_MS_ENV: &str = "DOT_AGENT_DECK_TEST_BOOT_TIME_MS";

/// How long after settling a run that brought agents back must live before a
/// crash of it no longer holds the next start's restore (decision D12).
pub const STABLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// At most this many agents come back on their own per start.
pub const MAX_AUTO_RESTORE: usize = 64;
/// At most this many runs are named in one file's `decided_runs`.
const MAX_DECIDED_RUNS: usize = 256;
/// At most this many idle instances are named in one file; one past it comes
/// back like any other agent.
const MAX_IDLE: usize = 1024;
/// How long a client's start waits for the plan.
const PLAN_WAIT: Duration = Duration::from_secs(10);
/// How long the restore of an agent waits for a client's start of the same
/// agent that was let through before the plan was published.
const ADMISSION_WAIT: Duration = Duration::from_secs(30);
/// How long planning waits for the journal's first recovery attempt.
const RECOVERY_WAIT: Duration = Duration::from_secs(10);
/// How often an item refused `restore-busy` is tried again, and for how long.
const BUSY_RETRY: Duration = Duration::from_millis(500);
const BUSY_BOUND: Duration = Duration::from_secs(120);
/// The store's directory under the state directory.
pub const STORE_DIR: &str = "auto-restore";
/// The largest run file read.
const MAX_FILE_BYTES: u64 = 256 * 1024;
/// At most this many entries of the store are looked at, and at most this
/// many bytes of run files read, before the read counts as incomplete
/// (audit A7). A daemon writes one file per start, and dead runs' files are
/// pruned after [`RETENTION_MS`], so a store holds far fewer.
const MAX_STORE_ENTRIES: usize = 4096;
const MAX_STORE_BYTES: u64 = 64 * 1024 * 1024;
/// Files of dead runs older than this are removed, keeping the newest
/// [`KEEP_FILES`].
const RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const KEEP_FILES: usize = 64;

/// One daemon run's facts, `<state_dir>/auto-restore/run-<run>.json`. Written
/// by that run only, atomically.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunFile {
    pub v: u64,
    pub run: String,
    #[serde(default)]
    pub boot: Option<String>,
    pub phase: AutoRestorePhase,
    /// The dead runs this start took responsibility for.
    #[serde(default)]
    pub decided_runs: Vec<String>,
    /// The attempts it chose to bring back.
    #[serde(default)]
    pub claimed: Vec<String>,
    /// How many agents it started (restored or started over).
    #[serde(default)]
    pub started: u64,
    pub started_ms: u64,
    #[serde(default)]
    pub settled_ms: Option<u64>,
    /// It lived [`STABLE_AFTER`] past settling.
    #[serde(default)]
    pub stable: bool,
    #[serde(default)]
    pub held: Option<AutoRestoreHeld>,
    /// A graceful stop, written before it stopped any agent.
    pub stopped: Option<Stopped>,
    /// Review R8: no dead run whose newest journal line is at or before this
    /// time (ms since the epoch) is ever a candidate: set by the first start
    /// with an empty store (it adopted everything before it) and by a start
    /// that had more undecided runs than it could name, and carried forward
    /// by every later start, so it outlives the files that first set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_through_ms: Option<u64>,
    /// PR #2660 review (Qodo): the attempts this start claimed and had not
    /// started, nor begun to start, when a graceful stop was recorded. The
    /// start that decides this run brings them back in its place
    /// ([`Self::carried_from`]). An older build ignores the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unstarted: Vec<String>,
    /// PR #2660 review (Qodo): the stopped runs whose `unstarted` attempts
    /// this start took over, so no later start takes them again. An older
    /// build ignores the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carried_from: Vec<String>,
    /// Issue #2951: the attempts of the on-demand instances idle in this run,
    /// kept current while it runs ([`AutoRestore::record_idle`]). The start
    /// that decides the run leaves them stopped ([`idle_attempts`]). An older
    /// build ignores the field and brings them back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub idle: Vec<String>,
}

/// A graceful stop of a run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Stopped {
    pub how: String,
    pub ms: u64,
}

impl RunFile {
    /// Whether this run, now dead, died during or soon after an automatic
    /// restore that started agents (decision D12: planning included).
    fn tripped(&self) -> bool {
        matches!(
            self.phase,
            AutoRestorePhase::Planning | AutoRestorePhase::Running | AutoRestorePhase::Settled
        ) && !self.stable
            && self.stopped.is_none()
            && (self.started > 0
                || (self.phase != AutoRestorePhase::Settled && !self.claimed.is_empty()))
    }
}

/// Issue #929: what [`AutoRestore::restoring_roles_of`] can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoringRoles {
    /// The restore is still planning: it may bring back any name.
    Unknown,
    /// The role names it is bringing back (empty when it brings back none of
    /// that orchestration, and once it is no longer running, but for a role
    /// whose agent waits for the person's answer, issue #3029).
    Known(HashSet<String>),
}

/// A started-over unit's saved task, held for Send saved task.
#[derive(Debug, Clone)]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) struct HeldTask {
    pub(crate) work: WorkId,
    /// The unit's item, which sending the task closes.
    pub(crate) item: WorkId,
    pub(crate) cwd: String,
    /// The identity `cwd` named when the unit's agent first started there
    /// (PR #2660 fix20), checked again before the task is read from it.
    pub(crate) cwd_identity: Option<crate::launch_records::FolderIdentity>,
    pub(crate) pane_id: String,
    /// Issue #3025: the launch record of the lead of a dispatched team, which
    /// is sent its role and team with the task.
    pub(crate) lead: Option<LaunchRecord>,
}

/// A planned agent a client's start must not duplicate, or such a start.
#[derive(Debug, Clone)]
struct Guarded {
    cwd: String,
    canonical: Option<PathBuf>,
    command: Option<String>,
    /// PR #2646 audit A3: a start whose folder is not known before it
    /// spawns, held as in every folder.
    anywhere: bool,
}

impl Guarded {
    /// Blocking: the folder's canonical path is read from disk.
    fn of(command: Option<String>, cwd: String) -> Self {
        Guarded {
            canonical: std::fs::canonicalize(&cwd).ok(),
            cwd,
            command,
            anywhere: false,
        }
    }

    /// Audit A3: a client's start as it will run: `command` (the configured
    /// one, for a start that runs its role's) in the folder the spawn will
    /// start it in ([`crate::agent_pty::effective_start_dir`]: `cwd`, or
    /// without one the child's `HOME`); in every folder when that cannot be
    /// told before the spawn. Blocking.
    fn of_start(command: Option<String>, cwd: Option<&str>, env: &[(String, String)]) -> Self {
        match crate::agent_pty::effective_start_dir(cwd, env) {
            Some(folder) => Guarded::of(command, folder),
            None => Guarded {
                cwd: String::new(),
                canonical: None,
                command,
                anywhere: true,
            },
        }
    }

    /// The same command in the same folder.
    fn same_start(&self, other: &Guarded) -> bool {
        self.command == other.command
            && (self.anywhere
                || other.anywhere
                || self.cwd == other.cwd
                || (self.canonical.is_some() && self.canonical == other.canonical))
    }
}

/// PR #2646 review: a client's start [`AutoRestore::admit`] let through.
#[derive(Clone)]
struct Admitting {
    start: Guarded,
    /// Audit A4: the agent it published, while the automatic restore has
    /// not settled: a restore of the same agent finds it here, whether or
    /// not its launch record reached the disk.
    agent: Option<String>,
}

#[derive(Default)]
struct Inner {
    status: Option<AutoRestoreStatus>,
    /// The store's directory, held open (audit A8).
    store: Option<Arc<TrustedDir>>,
    file: Option<RunFile>,
    stopped: bool,
    /// Issue #2951: [`RunFile::idle`] changed and is not known to be on disk.
    idle_unwritten: bool,
    guarded: Vec<Guarded>,
    /// Issue #2780: the directories each claimed attempt's folder is reached
    /// through ([`reached_through`]), for a reclaim that would remove one
    /// ([`AutoRestore::still_bringing_back`]).
    claimed_folders: Vec<(String, Hold)>,
    /// Issue #2780 follow-up: this start's automatic restore cannot bring
    /// anything back, because the switch was not on when it started
    /// ([`Switch`]): switched off, or a config it could not read, which
    /// holds the work for a person. Its plan then starts nothing, so while
    /// it plans it holds no item or folder either
    /// ([`AutoRestore::still_bringing_back`]).
    brings_nothing_back: bool,
    /// Review R7: the agents this start brought back, by successor agent id,
    /// and what a client's start of the same agent would look like.
    successors: Vec<(String, Guarded)>,
    /// Review R7: the run lived [`STABLE_AFTER`] past settling.
    stable: bool,
    /// The state directory, for a start that arrives while planning has not
    /// resolved (review R7).
    state_dir: Option<PathBuf>,
    held_tasks: HashMap<String, HeldTask>,
    /// Review N4: the panes the automatic restore is about to start an agent
    /// in.
    expected: HashSet<String>,
    /// PR #2646 review: the clients' starts being decided or spawned now
    /// ([`Admission`]), by admission.
    admitting: HashMap<u64, Admitting>,
    next_admission: u64,
    /// PR #2660 review (Qodo): the claimed attempts whose start is under way
    /// ([`AutoRestore::begin_starts`]), each from when its own start began:
    /// a team's agents are begun one at a time.
    in_flight: HashSet<String>,
    /// Issue #929: the role seats the plan brings back, as (orchestration
    /// instance, role name), so an on-demand orchestration does not hand an
    /// instance name a restored agent is about to take again
    /// ([`AutoRestore::restoring_roles_of`]).
    restoring_roles: Vec<(String, String)>,
    /// Issue #3029: the role seats of the agents that wait at a question of
    /// their own ([`AutoRestoreOutcomeKind::Waiting`]), by attempt, as
    /// (attempt, orchestration instance, role name): still coming back, also
    /// once every other agent is and the restore settled.
    waiting_roles: Vec<(AttemptId, String, String)>,
    /// Issue #2862: the person closed this start's notice
    /// ([`AutoRestoreStatus::dismissed`]). Beside the status because the plan
    /// replaces that, and in memory only: the next daemon process is another
    /// restart, with a notice of its own.
    notice_dismissed: bool,
}

/// PR #2646 review: a client's start [`AutoRestore::admit`] let through. Held
/// until the start's agent is published (or its spawn failed): the automatic
/// restore brings back no agent of the same command and folder meanwhile
/// ([`AutoRestore::admissions_done`]).
pub struct Admission {
    inner: Arc<Mutex<Inner>>,
    id: u64,
}

impl Admission {
    /// Audit A4: the start published agent `agent_id`. Until the automatic
    /// restore settles, it stays admitted as that agent, so the restore
    /// brings back no agent of the same command and folder beside it while
    /// it runs ([`AutoRestore::admissions_done`]): what the restore's folder
    /// check reads is the launch record, which a failed write leaves out.
    pub fn published(self, agent_id: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if restoring(&inner)
            && let Some(admitting) = inner.admitting.get_mut(&self.id)
        {
            admitting.agent = Some(agent_id.to_string());
            drop(inner);
            std::mem::forget(self);
        }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .admitting
            .remove(&self.id);
    }
}

/// Whether the automatic restore may still bring an agent back.
fn restoring(inner: &Inner) -> bool {
    matches!(
        inner.status.as_ref().map(|status| status.phase),
        None | Some(AutoRestorePhase::Planning | AutoRestorePhase::Running)
    )
}

/// PR #2660 review (Qodo): the attempts the plan in `inner` claimed that have
/// no outcome yet and whose own start has not begun: what a stop now leaves
/// for the next start, the agents of a team not begun yet included. Empty
/// once the plan settled, and when it planned nothing.
fn unstarted_claims(inner: &Inner) -> Vec<String> {
    let Some(file) = inner.file.as_ref() else {
        return Vec::new();
    };
    if file.phase != AutoRestorePhase::Running {
        return Vec::new();
    }
    let handled: HashSet<&str> = inner
        .status
        .as_ref()
        .map(|status| {
            status
                .outcomes
                .iter()
                .map(|outcome| outcome.attempt.as_str())
                .collect()
        })
        .unwrap_or_default();
    file.claimed
        .iter()
        .filter(|attempt| {
            !handled.contains(attempt.as_str()) && !inner.in_flight.contains(attempt.as_str())
        })
        .cloned()
        .collect()
}

/// The daemon's automatic restore: its status, the run file it keeps, the
/// targets it guards and the saved tasks it holds. Held by the registry
/// ([`AgentPtyRegistry::auto_restore`]).
#[derive(Default)]
pub struct AutoRestore {
    inner: Arc<Mutex<Inner>>,
    /// Held across a run file's write, so the disk I/O never holds `inner`,
    /// which status reads and a client's start take (audit A8), and two
    /// writes cannot land out of order: each writes the file as it is when
    /// its turn comes.
    writing: Mutex<()>,
    /// Issue #2951: the on-demand instances idle at the moment it is called,
    /// or `None` when it cannot tell ([`Self::set_idle_check`]).
    idle_check: std::sync::OnceLock<IdleCheck>,
}

/// [`AutoRestore::set_idle_check`]'s function.
type IdleCheck = Box<dyn Fn() -> Option<Vec<String>> + Send + Sync>;

impl AutoRestore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The status a client reads on the interrupted work list; `None` before
    /// the daemon started its automatic restore, and in a daemon with no
    /// work journal.
    pub fn status(&self) -> Option<AutoRestoreStatus> {
        let inner = self.lock();
        let mut status = inner.status.clone()?;
        status.dismissed = inner.notice_dismissed;
        Some(status)
    }

    /// Issue #2862: the person closed this start's notice. Nothing when there
    /// is none to close, so a request that comes while the restore is still
    /// planning does not silence what it then does.
    pub fn dismiss_notice(&self) {
        let mut inner = self.lock();
        let notice = inner
            .status
            .as_ref()
            .and_then(crate::interrupted_work::auto_restore_notice);
        if notice.is_some() {
            inner.notice_dismissed = true;
        }
    }

    /// This run stopped on purpose: written into its run file before any
    /// agent is stopped, by the teardown a graceful stop runs. Blocking.
    ///
    /// `false` when the file could not be written: the stop goes on, and the
    /// run counts as not stopped cleanly, so a run that brought agents back
    /// and was not stable yet holds the next start's automatic restore. The
    /// write can fail after it replaced the file (its directory sync), so the
    /// file is then written again without the marker, once (review F5); when
    /// that fails as well, a marker the first write left on disk still counts
    /// the stop as clean. A run that keeps no file has nothing to record.
    pub fn record_stopped(&self) -> bool {
        let stopped = Stopped {
            how: "stop".into(),
            ms: crate::launch_records::now_ms(),
        };
        // Issue #2951: what is idle now, not at the last look: an instance
        // given work since then comes back. Asked before `inner` is taken.
        let idle = self.idle_check.get().and_then(|check| check());
        {
            let mut inner = self.lock();
            inner.stopped = true;
            if let (Some(idle), Some(file)) = (idle, inner.file.as_mut()) {
                file.idle = idle_list(idle);
            }
            // PR #2660 review (Qodo): a stop before the plan's starts are
            // all handled leaves the ones not begun to the next start.
            let unstarted = unstarted_claims(&inner);
            match inner.file.as_mut() {
                Some(file) => {
                    file.stopped = Some(stopped);
                    file.unstarted = unstarted;
                }
                None => return true,
            }
        }
        let recorded = self.persist();
        if !recorded {
            // Not left for a later write of the file to claim.
            if let Some(file) = self.lock().file.as_mut() {
                file.stopped = None;
            }
            if self.persist() {
                tracing::warn!(
                    "automatic restore: this stop could not be recorded, so the next start \
                     treats it as a crash"
                );
            } else {
                tracing::warn!(
                    "automatic restore: this stop could not be recorded, nor its record taken \
                     back; if the record reached the disk, the next start treats the stop as \
                     clean"
                );
            }
        }
        recorded
    }

    /// Issue #2951: whether `attempts`, the instances idle now, are not what
    /// the run file says and could be written into it: there is no file before
    /// the plan is on disk, and once the stop is recorded the file keeps what
    /// was idle then, since the stop itself ends the agents.
    pub(crate) fn idle_changed(&self, attempts: &[String]) -> bool {
        let inner = self.lock();
        !inner.stopped
            && inner.file.as_ref().is_some_and(|file| {
                inner.idle_unwritten || file.idle != idle_list(attempts.to_vec())
            })
    }

    /// Issue #2951: write `attempts` as the instances idle now. Answers
    /// `false` when they could not be written; they are then still owed
    /// ([`Self::idle_changed`]), and any other write of the file carries
    /// them. Blocking.
    pub(crate) fn record_idle(&self, attempts: Vec<String>) -> bool {
        {
            let mut inner = self.lock();
            if inner.stopped {
                return true;
            }
            let Some(file) = inner.file.as_mut() else {
                return true;
            };
            file.idle = idle_list(attempts);
            inner.idle_unwritten = true;
        }
        let written = self.persist();
        if written {
            self.lock().idle_unwritten = false;
        }
        written
    }

    /// Issue #2951: how a stop learns which on-demand instances are idle at
    /// that moment ([`Self::record_stopped`]). The first one set is kept.
    pub(crate) fn set_idle_check(&self, check: IdleCheck) {
        let _ = self.idle_check.set(check);
    }

    /// Update the run file and write it. Blocking: the write happens off the
    /// status lock.
    fn update_file(&self, change: impl FnOnce(&mut RunFile)) -> bool {
        {
            let mut inner = self.lock();
            let Some(file) = inner.file.as_mut() else {
                return false;
            };
            change(file);
        }
        self.persist()
    }

    /// Install the plan's run file and write it. Answers whether it was
    /// written. Blocking.
    ///
    /// PR #2646 review (Qodo, write recovery): a plan that did not reach the
    /// disk commits no decision. On a failed write the run file is put back
    /// as it was before the plan, its decided runs and adoption watermark
    /// with it, before the write lock is let go, so no later write of the
    /// file (the stop's record, a settle) persists the plan's decisions: the
    /// next start decides those runs again and brings their agents back.
    /// A write that failed after its rename (the directory sync) is taken
    /// off the disk as well, as far as the store lets it.
    fn commit_plan(&self, mut file: RunFile) -> bool {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let (store, before) = {
            let mut inner = self.lock();
            if inner.stopped {
                file.stopped = Some(Stopped {
                    how: "stop".into(),
                    ms: crate::launch_records::now_ms(),
                });
                // Nothing of this plan will start: the stop came first.
                file.unstarted = file.claimed.clone();
            }
            let before = inner.file.replace(file.clone());
            (inner.store.clone(), before)
        };
        let error = match store.as_deref() {
            Some(store) => match write_run_file(store, &file) {
                Ok(()) => return true,
                Err(error) => {
                    // Nothing was on disk for this run before the plan.
                    if before.is_none() {
                        let _ = store.remove_file(file_name(&file.run));
                    }
                    error.to_string()
                }
            },
            None => "its store is not open".to_string(),
        };
        tracing::warn!(
            %error,
            run = %file.run,
            "automatic restore: could not write its plan, so it decides nothing and the next \
             start decides these runs again"
        );
        self.lock().file = before;
        false
    }

    /// Write the run file as it is now, atomically. Answers whether it was
    /// written, its directory synced included. Blocking; `inner` is held
    /// only to copy the file.
    fn persist(&self) -> bool {
        let _writing = self.writing.lock().unwrap_or_else(|e| e.into_inner());
        let (store, file) = {
            let inner = self.lock();
            (inner.store.clone(), inner.file.clone())
        };
        let (Some(store), Some(file)) = (store, file) else {
            return false;
        };
        match write_run_file(&store, &file) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, run = %file.run, "automatic restore: could not write its run file");
                false
            }
        }
    }

    fn update_status(&self, change: impl FnOnce(&mut AutoRestoreStatus)) {
        if let Some(status) = self.lock().status.as_mut() {
            change(status);
        }
    }

    fn phase(&self) -> Option<AutoRestorePhase> {
        self.lock().status.as_ref().map(|status| status.phase)
    }

    /// Issue #929: the role names of orchestration instance `orchestration_id`
    /// this daemon's automatic restore is bringing back, while it runs: a
    /// name in it is not free for a new on-demand instance, even before its
    /// agent registers again. [`RestoringRoles::Unknown`] while the restore
    /// is still planning, when which names it brings back is not known yet.
    pub fn restoring_roles_of(&self, orchestration_id: &str) -> RestoringRoles {
        let inner = self.lock();
        match inner.status.as_ref().map(|status| status.phase) {
            Some(AutoRestorePhase::Planning) => RestoringRoles::Unknown,
            Some(AutoRestorePhase::Running) => RestoringRoles::Known(
                inner
                    .restoring_roles
                    .iter()
                    .filter(|(instance, _)| instance == orchestration_id)
                    .map(|(_, role)| role.clone())
                    .collect(),
            ),
            _ => RestoringRoles::Known(
                inner
                    .waiting_roles
                    .iter()
                    .filter(|(_, instance, _)| instance == orchestration_id)
                    .map(|(_, _, role)| role.clone())
                    .collect(),
            ),
        }
    }

    /// Issue #3029: the role names of orchestration instance
    /// `orchestration_id` whose agent waits for the person's answer.
    pub fn roles_waiting_for_answer(&self, orchestration_id: &str) -> HashSet<String> {
        self.lock()
            .waiting_roles
            .iter()
            .filter(|(_, instance, _)| instance == orchestration_id)
            .map(|(_, _, role)| role.clone())
            .collect()
    }

    /// Issue #929 (audit A2): the orchestration instances this daemon's
    /// automatic restore is bringing back, while it runs, and after that the
    /// ones with a role whose agent waits for the person's answer (issue
    /// #3029). `None` while it is still planning, when which those are
    /// is not known yet.
    pub fn restoring_orchestrations(&self) -> Option<HashSet<String>> {
        let inner = self.lock();
        match inner.status.as_ref().map(|status| status.phase) {
            Some(AutoRestorePhase::Planning) => None,
            Some(AutoRestorePhase::Running) => Some(
                inner
                    .restoring_roles
                    .iter()
                    .map(|(instance, _)| instance.clone())
                    .collect(),
            ),
            _ => Some(
                inner
                    .waiting_roles
                    .iter()
                    .map(|(_, instance, _)| instance.clone())
                    .collect(),
            ),
        }
    }

    /// Whether this daemon's automatic restore is still planning or bringing
    /// agents back: an agent it brings back holds its role again only once
    /// its own start has finished, and the phase leaves
    /// [`AutoRestorePhase::Running`] after the last one. Issue #3029: but for
    /// one that waits for the person's answer, which counts until it ended.
    pub fn bringing_back(&self) -> bool {
        if !self.lock().waiting_roles.is_empty() {
            return true;
        }
        matches!(
            self.phase(),
            Some(AutoRestorePhase::Planning | AutoRestorePhase::Running)
        )
    }

    /// A test's own status and claimed folders, as a start in that phase
    /// would publish them.
    #[cfg(test)]
    pub(crate) fn set_status_for_test(
        &self,
        status: AutoRestoreStatus,
        claimed_folders: Vec<(String, PathBuf)>,
    ) {
        let held = claimed_folders
            .into_iter()
            .flat_map(|(attempt, folder)| {
                holds_of(vec![folder])
                    .into_iter()
                    .map(move |hold| (attempt.clone(), hold))
            })
            .collect();
        let mut inner = self.lock();
        inner.status = Some(status);
        inner.claimed_folders = held;
    }

    #[cfg(test)]
    pub(crate) fn set_switch_for_test(&self, switch: Switch) {
        self.lock().brings_nothing_back = switch != Switch::On;
    }

    /// Issue #2780: what this start's automatic restore may still bring
    /// back, so a person's dismissal or reclaim does not take an item, or a
    /// folder, from under it. It does not wait for the plan (PR #2785
    /// review): while planning it may bring back anything, unless its switch
    /// was not on when it started, and the person's
    /// request is refused at once rather than held past its client's bound.
    pub fn still_bringing_back(&self) -> BringingBack {
        let inner = self.lock();
        if inner.brings_nothing_back {
            return BringingBack::These {
                attempts: HashSet::new(),
                folders: Vec::new(),
            };
        }
        let mut bringing = bringing_back(inner.status.as_ref());
        if let BringingBack::These { attempts, folders } = &mut bringing {
            *folders = inner
                .claimed_folders
                .iter()
                .filter(|(attempt, _)| attempts.contains(attempt))
                .map(|(_, hold)| hold.clone())
                .collect();
        }
        bringing
    }
}

/// PR #2785 review: every directory reopening `cwd` looks a name up in,
/// as a component-by-component resolution visits them, symlink targets
/// expanded where they are met (an alias outside a worktree leading to a
/// symlink inside it included), plus the folder it resolves to. Each is
/// canonicalized as it is recorded: reached through no symlink, it can
/// still be spelled in another case than its canonical form on a
/// case-insensitive volume, which a reclaim's canonical worktree would not
/// match (PR #2785 review). A reclaim of a worktree
/// holding any of them would leave the agent no way back to its folder.
/// Resolution stops at the first entry it cannot read or that is not a
/// directory, keeping what it visited. Blocking.
pub(crate) fn reached_through(cwd: &Path) -> Vec<PathBuf> {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::path::Component;
    /// As many symlinks as Linux follows in one lookup.
    const MAX_HOPS: usize = 40;
    fn push_front(pending: &mut VecDeque<OsString>, path: &Path) {
        for component in path.components().rev() {
            match component {
                Component::Normal(name) => pending.push_front(name.to_os_string()),
                Component::ParentDir => pending.push_front(OsString::from("..")),
                Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
            }
        }
    }
    let mut visited: Vec<PathBuf> = Vec::new();
    let mut visit = |dir: &Path| {
        let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        if !visited.contains(&dir) {
            visited.push(dir);
        }
    };
    let Some(root) = cwd.ancestors().last().filter(|_| cwd.has_root()) else {
        return visited;
    };
    let mut chain = vec![root.to_path_buf()];
    let mut pending = VecDeque::new();
    push_front(&mut pending, cwd);
    let mut hops = 0;
    while let Some(name) = pending.pop_front() {
        if name == ".." {
            // Every directory in `chain` was reached through no symlink, so
            // its parent in the chain is its real one.
            if chain.len() > 1 {
                chain.pop();
            }
            continue;
        }
        let current = chain.last().expect("the root is never popped").clone();
        visit(&current);
        let at = current.join(&name);
        let Ok(meta) = std::fs::symlink_metadata(&at) else {
            return visited;
        };
        if meta.file_type().is_symlink() {
            hops += 1;
            let Ok(target) = std::fs::read_link(&at) else {
                return visited;
            };
            if hops > MAX_HOPS {
                return visited;
            }
            if target.has_root() {
                chain.truncate(1);
            }
            push_front(&mut pending, &target);
            continue;
        }
        if !meta.is_dir() {
            return visited;
        }
        chain.push(at);
    }
    visit(chain.last().expect("the root is never popped"));
    visited
}

/// PR #2785 review: what a reclaim compares a worktree with, for one
/// directory a pending folder is reached through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    /// The directory, canonical: a worktree it is inside holds it.
    Path(PathBuf),
    /// The device and inode of the directory or of one of its ancestors: a
    /// worktree with that identity holds it, however either path is spelled
    /// (a case-insensitive filesystem whose canonical path keeps the case it
    /// was given).
    Identity(u64, u64),
}

/// Each of `dirs` as a [`Hold::Path`], and the identity of it and of each
/// of its ancestors as a [`Hold::Identity`]. Blocking.
fn holds_of(dirs: Vec<PathBuf>) -> Vec<Hold> {
    let mut holds: Vec<Hold> = Vec::new();
    for dir in dirs {
        for ancestor in dir.ancestors() {
            if let Some(folder) = crate::launch_records::FolderIdentity::of_path(ancestor) {
                let hold = Hold::Identity(folder.dev, folder.ino);
                if !holds.contains(&hold) {
                    holds.push(hold);
                }
            }
        }
        let hold = Hold::Path(dir);
        if !holds.contains(&hold) {
            holds.push(hold);
        }
    }
    holds
}

/// Issue #2780: the attempts an automatic restore may still bring back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BringingBack {
    /// Its plan is not known yet: it may bring back any item.
    Unknown,
    /// The attempts its plan claimed that have no outcome yet, and the
    /// canonical directories each of their folders is reached through
    /// ([`reached_through`]); none once it settled, held or was switched off.
    These {
        attempts: HashSet<String>,
        folders: Vec<Hold>,
    },
}

impl BringingBack {
    /// Whether the restore may still bring back an agent of `item`.
    pub fn holds(&self, item: &crate::interrupted_work::InterruptedItem) -> bool {
        match self {
            BringingBack::Unknown => true,
            BringingBack::These { attempts, .. } => item
                .agents
                .iter()
                .any(|agent| attempts.contains(agent.attempt.as_str())),
        }
    }

    /// PR #2785 review: whether the restore may still start an agent in
    /// `dir` (canonical, with its device and inode where known) or a folder
    /// inside it, or one reached through a directory inside it, whichever
    /// item that agent is of: a reclaim removes the whole directory.
    pub fn holds_folder(&self, dir: &Path, identity: Option<(u64, u64)>) -> bool {
        match self {
            BringingBack::Unknown => true,
            BringingBack::These { folders, .. } => folders.iter().any(|hold| match hold {
                Hold::Path(folder) => folder.starts_with(dir),
                Hold::Identity(dev, ino) => identity == Some((*dev, *ino)),
            }),
        }
    }
}

/// [`AutoRestore::still_bringing_back`] from its status, folders aside. A daemon that has
/// not started its automatic restore (`None`: no work journal, or a request
/// in the moment before it starts) holds nothing.
fn bringing_back(status: Option<&AutoRestoreStatus>) -> BringingBack {
    let none = || BringingBack::These {
        attempts: HashSet::new(),
        folders: Vec::new(),
    };
    let Some(status) = status else {
        return none();
    };
    match status.phase {
        AutoRestorePhase::Planning => BringingBack::Unknown,
        AutoRestorePhase::Running => {
            let handled: HashSet<&str> = status
                .outcomes
                .iter()
                .map(|outcome| outcome.attempt.as_str())
                .collect();
            BringingBack::These {
                attempts: status
                    .claimed
                    .iter()
                    .filter(|attempt| !handled.contains(attempt.as_str()))
                    .cloned()
                    .collect(),
                folders: Vec::new(),
            }
        }
        _ => none(),
    }
}

impl AutoRestore {
    /// PRD #1790 §1.5: admit a client's start of `command` in `cwd`, or answer
    /// the sentence it is refused with ([`Self::refusal`]).
    ///
    /// PR #2646 review: the start is registered before it is checked, and
    /// stays so until the returned [`Admission`] is dropped. The restore
    /// publishes what it brings back before it looks for such a start
    /// ([`Self::admissions_done`]), so either the check finds the planned
    /// agent, or the restore finds the start and waits for its agent.
    ///
    /// Audit A3: `command` is the one the start runs (its role's configured
    /// command, for a start that runs it), and the folder is the one it will
    /// run in: `cwd`, or without one (or one that is no directory) the
    /// child's `HOME` from `env` or the daemon's; where that cannot be told
    /// before the spawn, the start is held as in every folder.
    pub async fn admit(
        &self,
        command: Option<&str>,
        cwd: Option<&str>,
        env: &[(String, String)],
        from_snapshot: bool,
        live: impl Fn(&str) -> bool,
    ) -> Result<Admission, &'static str> {
        let (command, cwd, env) = (
            command.map(str::to_string),
            cwd.map(str::to_string),
            env.to_vec(),
        );
        let start = blocking(move || Guarded::of_start(command, cwd.as_deref(), &env)).await;
        let admission = self.register(start.clone());
        match self.refusal(start, from_snapshot, live).await {
            Some(sentence) => Err(sentence),
            None => Ok(admission),
        }
    }

    fn register(&self, start: Guarded) -> Admission {
        let mut inner = self.lock();
        // Audit A4: a published start is kept only while the restore may
        // still bring an agent back.
        if !restoring(&inner) {
            inner
                .admitting
                .retain(|_, admitting| admitting.agent.is_none());
        }
        let id = inner.next_admission;
        inner.next_admission += 1;
        inner.admitting.insert(id, Admitting { start, agent: None });
        Admission {
            inner: Arc::clone(&self.inner),
            id,
        }
    }

    /// PR #2646 review: wait, at most `bound`, until no client's start of
    /// `agent`'s command in its folder is being decided or spawned. `false`
    /// when one still is, and `agent` is not brought back; `false` at once
    /// when such a start published an agent that is still running (`live`),
    /// whether or not its launch record was written (audit A4).
    async fn admissions_done(
        &self,
        agent: &Guarded,
        bound: Duration,
        live: &(dyn Fn(&str) -> bool + Sync),
    ) -> bool {
        let deadline = tokio::time::Instant::now() + bound;
        loop {
            let matching: Vec<Admitting> = self
                .lock()
                .admitting
                .values()
                .filter(|admitting| admitting.start.same_start(agent))
                .cloned()
                .collect();
            // Read off this lock: `live` takes the registry's.
            if matching
                .iter()
                .any(|admitting| admitting.agent.as_deref().is_some_and(live))
            {
                return false;
            }
            if !matching.iter().any(|admitting| admitting.agent.is_none()) {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Why the client's start `start` must be refused because of the
    /// automatic restore, as the sentence the refusal carries, or `None`.
    /// Waits for the plan, at most [`PLAN_WAIT`].
    ///
    /// - While planning or running, a start matching an agent the plan
    ///   brings back: [`AUTO_RESTORE_PENDING`]. A plan still unresolved when
    ///   the wait ends never admits a start because the wait ended (review
    ///   R7): one matching any launch record the deck holds, or any start
    ///   when those records cannot be read, is refused the same way until it
    ///   resolves.
    /// - Once settled, a start matching an agent the restore brought back
    ///   that is still running (`live`): refused [`AUTO_RESTORE_ALREADY_BACK`]
    ///   for that agent's life when it replays a saved workspace
    ///   (`from_snapshot`), and, for a client that does not say so (an older
    ///   TUI), until the run is stable ([`STABLE_AFTER`]), which
    ///   [`AUTO_RESTORE_ALREADY_BACK_WAIT`] says. A person's start
    ///   without the flag after that goes through.
    async fn refusal(
        &self,
        start: Guarded,
        from_snapshot: bool,
        live: impl Fn(&str) -> bool,
    ) -> Option<&'static str> {
        let deadline = tokio::time::Instant::now() + PLAN_WAIT;
        while self.phase() == Some(AutoRestorePhase::Planning)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (phase, guarded, successors, stable, state_dir) = {
            let inner = self.lock();
            (
                inner.status.as_ref().map(|status| status.phase),
                inner.guarded.clone(),
                inner.successors.clone(),
                inner.stable,
                inner.state_dir.clone(),
            )
        };
        match phase {
            Some(AutoRestorePhase::Planning) => {
                let Some(state_dir) = state_dir else {
                    return Some(AUTO_RESTORE_PENDING);
                };
                let could_match =
                    blocking(
                        move || match crate::launch_records::read_to_restore(&state_dir) {
                            Ok(read) if !read.truncated && read.skipped == 0 => {
                                read.records.iter().any(|record| {
                                    let cwd = record.cwd.clone().unwrap_or_default();
                                    start.same_start(&Guarded::of(record.command.clone(), cwd))
                                })
                            }
                            _ => true,
                        },
                    )
                    .await;
                could_match.then_some(AUTO_RESTORE_PENDING)
            }
            Some(AutoRestorePhase::Running) => guarded
                .iter()
                .any(|target| start.same_start(target))
                .then_some(AUTO_RESTORE_PENDING),
            Some(AutoRestorePhase::Settled) if from_snapshot || !stable => successors
                .iter()
                .any(|(agent, target)| start.same_start(target) && live(agent))
                .then_some(if from_snapshot {
                    AUTO_RESTORE_ALREADY_BACK
                } else {
                    AUTO_RESTORE_ALREADY_BACK_WAIT
                }),
            _ => None,
        }
    }

    /// Review R7: agent `agent_id` is `agent`, brought back by this start.
    async fn brought_back(&self, agent_id: &str, agent: &Planned) {
        if let Some(target) = agent.guarded().await {
            self.lock().successors.push((agent_id.to_string(), target));
        }
    }

    /// PR #2660 review (Qodo): the automatic restore is about to start the
    /// claimed `attempts`. `false`, marking nothing, once a graceful stop was
    /// recorded: those are left to the next start ([`RunFile::unstarted`]).
    /// The check and the mark are one step under the lock [`Self::record_stopped`]
    /// takes, so each attempt is either begun or left, never both. A restore
    /// of an item marks each of its agents as that agent's start begins
    /// ([`crate::agent_restore::restore_automatically`]).
    pub(crate) fn begin_starts(&self, attempts: &[String]) -> bool {
        let mut inner = self.lock();
        if inner.stopped {
            return false;
        }
        inner.in_flight.extend(attempts.iter().cloned());
        true
    }

    /// Issue #3029: `agent`'s new agent `agent_id` waits at a question of its
    /// own. It runs in its folder, so it counts as brought back for a
    /// client's start of the same agent.
    async fn waits(&self, agent_id: &str, agent: &Planned) {
        self.brought_back(agent_id, agent).await;
        let mut inner = self.lock();
        if let Some((instance, role)) = agent.seat.clone() {
            inner
                .waiting_roles
                .push((agent.attempt.clone(), instance, role));
        }
        if let Some(status) = inner.status.as_mut() {
            status.outcomes.push(AutoRestoreOutcome {
                outcome: AutoRestoreOutcomeKind::Waiting,
                ..restored(agent, agent_id.to_string())
            });
        }
    }

    /// Issue #3029: the start of `agent` that waited came to `outcome`.
    fn wait_ended(&self, agent: &Planned, outcome: AutoRestoreOutcome) {
        let mut inner = self.lock();
        inner
            .waiting_roles
            .retain(|(attempt, ..)| *attempt != agent.attempt);
        if let Some(status) = inner.status.as_mut()
            && let Some(waiting) = status.outcomes.iter_mut().find(|waiting| {
                waiting.outcome == AutoRestoreOutcomeKind::Waiting
                    && waiting.attempt == outcome.attempt
            })
        {
            *waiting = outcome;
        }
    }

    /// The starts [`Self::begin_starts`] marked are over.
    fn end_starts(&self, attempts: &[String]) {
        let mut inner = self.lock();
        for attempt in attempts {
            inner.in_flight.remove(attempt);
        }
    }

    /// Whether a graceful stop was recorded: the restore begins nothing more.
    fn stopping(&self) -> bool {
        self.lock().stopped
    }

    /// Whether `attempt` was left to the next start by a recorded stop
    /// ([`RunFile::unstarted`]).
    fn left_to_next_start(&self, attempt: &str) -> bool {
        self.lock()
            .file
            .as_ref()
            .is_some_and(|file| file.unstarted.iter().any(|a| a == attempt))
    }

    /// Review N4: the automatic restore is about to start an agent in
    /// `pane_id`, so the registry says so as it publishes it
    /// ([`Self::publishing`]).
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn expect(&self, pane_id: &str) {
        self.lock().expected.insert(pane_id.to_string());
    }

    /// The start in `pane_id` published no agent.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn unexpect(&self, pane_id: &str) {
        self.lock().expected.remove(pane_id);
    }

    /// Review R4/N4: agent `agent_id` is about to be published in `pane_id`.
    /// One the automatic restore started there is in the status's `starting`
    /// before a client can list it. Called under the registry's lock, so it
    /// takes no other.
    pub(crate) fn publishing(&self, pane_id: &str, agent_id: &str) {
        let mut inner = self.lock();
        if inner.expected.remove(pane_id)
            && let Some(status) = inner.status.as_mut()
        {
            status.starting.push(agent_id.to_string());
        }
    }

    /// Take agent `agent_id`'s held saved task, so it is sent once.
    pub(crate) fn take_saved_task(&self, agent_id: &str) -> Option<HeldTask> {
        self.lock().held_tasks.remove(agent_id)
    }

    /// Hold it again: it could not be sent.
    pub(crate) fn hold_saved_task(&self, agent_id: &str, held: HeldTask) {
        self.lock().held_tasks.insert(agent_id.to_string(), held);
    }

    /// PR #2646 review Q7: a saved task whose agent exited can no longer be
    /// sent, so it is neither held nor offered; its unit is listed in
    /// Interrupted work again ([`crate::interrupted_work`]).
    pub(crate) fn drop_exited_offers(&self, registry: &AgentPtyRegistry) {
        // Read before the live agents are: an agent offered here was
        // published, so one not live now has exited. The registry's lock is
        // never taken under this one ([`Self::publishing`]).
        let offered: Vec<String> = {
            let inner = self.lock();
            inner
                .status
                .iter()
                .flat_map(|status| &status.outcomes)
                .filter(|outcome| outcome.saved_task_held)
                .filter_map(|outcome| outcome.successor_agent.clone())
                .collect()
        };
        if offered.is_empty() {
            return;
        }
        let live = registry.agent_records();
        for agent in offered {
            if !live.iter().any(|record| record.id == agent) {
                self.lock().held_tasks.remove(&agent);
                self.saved_task_sent(&agent);
            }
        }
    }

    /// It was sent: the card no longer offers it.
    pub(crate) fn saved_task_sent(&self, agent_id: &str) {
        self.update_status(|status| {
            for outcome in &mut status.outcomes {
                if outcome.successor_agent.as_deref() == Some(agent_id) {
                    outcome.saved_task_held = false;
                }
            }
        });
    }
}

/// Reviews N2 and F2: whether `command` starts a plain shell, which a saved
/// workspace brings back whatever is interrupted: no command, or the name of an
/// interactive shell and nothing else.
pub fn plain_shell(command: Option<&str>) -> bool {
    let own = std::env::var("SHELL").unwrap_or_default();
    plain_shell_for(command, own.rsplit('/').next().unwrap_or_default())
}

/// [`plain_shell`] for a user whose own shell is named `own`. Compared as the
/// whole text, never split into words: an argument, a redirection, a
/// substitution, an operator, a quote or a space beside the name makes it
/// something else.
fn plain_shell_for(command: Option<&str>, own: &str) -> bool {
    let Some(command) = command.filter(|c| !c.trim().is_empty()) else {
        return true;
    };
    // The name itself, or it by absolute path.
    let name = match command.rsplit_once('/') {
        Some((folder, name)) if folder.is_empty() || folder.starts_with('/') => name,
        Some(_) => return false,
        None => command,
    };
    let inert = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+');
    command.chars().all(inert)
        && (matches!(name, "bash" | "zsh" | "sh" | "fish" | "dash" | "ksh")
            || (!name.is_empty() && name == own))
}

/// Review N2: a saved workspace's start of `command` in `cwd`, and what the
/// deck lists as interrupted: whether it is, or may be, one of those agents,
/// not brought back. Matched by the agent's launch record (the same command
/// and folder), or, for an agent with no record or one that names no folder,
/// by the folder of its piece of work. `agent_start` says the start itself
/// names an agent. `complete` is false when the journal or the launch records
/// could not be read whole, when any start may be one.
fn listed_agent(
    list: &crate::interrupted_work::InterruptedList,
    launches: &[LaunchRecord],
    complete: bool,
    command: &str,
    cwd: &str,
    agent_start: bool,
) -> bool {
    if !complete {
        return true;
    }
    let canonical = std::fs::canonicalize(cwd).ok();
    let same_folder = |folder: &str| {
        folder == cwd || (canonical.is_some() && std::fs::canonicalize(folder).ok() == canonical)
    };
    list.items.iter().any(|item| {
        item.agents.iter().any(|agent| {
            if matches!(
                agent.restore.reason(),
                Some(
                    RestoreReason::DefaultShell
                        | RestoreReason::NotInterrupted
                        | RestoreReason::Restored
                )
            ) {
                return false;
            }
            let is_agent = agent
                .agent_type
                .as_ref()
                .is_some_and(|kind| *kind != AgentType::None);
            let mut records = launches
                .iter()
                .filter(|record| record.attempt == agent.attempt)
                .peekable();
            if records.peek().is_none() {
                return agent.restore.reason() == Some(RestoreReason::NoLaunchRecord)
                    && (is_agent || agent_start)
                    && item.worktree.as_deref().is_some_and(same_folder);
            }
            is_agent
                && records.any(|record| {
                    record.command.as_deref() == Some(command)
                        && record
                            .cwd
                            .as_deref()
                            .or(item.worktree.as_deref())
                            .is_some_and(same_folder)
                })
        })
    })
}

/// Review N2: why a saved workspace's start (`from_snapshot`) of `command` in
/// `cwd` must be refused because it is an agent the deck lists as interrupted
/// and has not brought back, whatever phase the automatic restore is in, or
/// `None`. A plain shell is not refused, and a daemon with no automatic
/// restore refuses nothing here.
pub async fn snapshot_refusal(
    registry: &AgentPtyRegistry,
    command: Option<&str>,
    agent_type: Option<&AgentType>,
    cwd: Option<&str>,
) -> Option<&'static str> {
    if registry.auto_restore().status().is_none() || plain_shell(command) {
        return None;
    }
    let (command, cwd) = (command?.to_string(), cwd?.to_string());
    let agent_start = agent_type.is_some_and(|kind| *kind != AgentType::None)
        || AgentType::from_command(Some(&command)).is_some();
    let (journal, retained) = crate::interrupted_work_daemon::sources(registry).ok()?;
    let listed = tokio::task::spawn_blocking(move || {
        journal.flush();
        let Ok(snap) = crate::interrupted_work_daemon::snapshot(&journal, retained.as_deref())
        else {
            return true;
        };
        let launches = journal
            .state_dir()
            .and_then(|dir| crate::launch_records::read_to_restore(dir).ok());
        let complete = !crate::work_tracking::launch_read_incomplete(&snap.read.stats)
            && launches
                .as_ref()
                .is_some_and(|read| !read.truncated && read.skipped == 0);
        listed_agent(
            &snap.list,
            launches.as_ref().map_or(&[], |read| &read.records),
            complete,
            &command,
            &cwd,
            agent_start,
        )
    })
    .await
    .unwrap_or(true);
    listed.then_some(crate::interrupted_work::AUTO_RESTORE_LISTED)
}

fn file_name(run: &str) -> String {
    format!("run-{run}.json")
}

/// The temporary name a write of `run`'s file goes through: fresh and random
/// each time (audit A8), so nothing can be waiting at it.
fn temp_name(run: &str, nonce: u64) -> String {
    format!(".run-{run}.json.{nonce:016x}.tmp")
}

/// The run a temporary name was written for.
fn temp_run(name: &str) -> Option<&str> {
    let rest = name.strip_prefix(".run-")?.strip_suffix(".tmp")?;
    let (run, _) = rest.rsplit_once(".json.")?;
    Some(run)
}

/// The store's directory under `state_dir`, through held, verified
/// descriptors: created owner-only when `create`.
fn open_store(state_dir: &Path, create: bool) -> std::io::Result<TrustedDir> {
    let anchor = TrustedDir::anchor(state_dir)?;
    let fresh = create && anchor.entry(STORE_DIR).is_err();
    let dir = anchor.child(STORE_DIR, create)?;
    if fresh {
        anchor.sync()?;
    }
    Ok(dir)
}

/// Write `file` into the store: a new owner-only temporary file at a fresh
/// random name (`O_EXCL`, no link followed, so a FIFO or anything else at
/// the name is refused rather than opened), synced, renamed into place, and
/// the directory synced; any failure is the answer (audit A8).
fn write_run_file(store: &TrustedDir, file: &RunFile) -> std::io::Result<()> {
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(std::io::Error::other)?;
    write_run_file_through(
        store,
        file,
        &temp_name(&file.run, u64::from_le_bytes(nonce)),
    )
}

fn write_run_file_through(store: &TrustedDir, file: &RunFile, temp: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    if !valid_component(&file.run) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the run id names no file",
        ));
    }
    let body = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    let mut out = store.create_new_owner_only(temp)?;
    let result = (|| {
        out.write_all(&body)?;
        out.sync_all()?;
        store.rename(temp, &file_name(&file.run))?;
        store.sync()
    })();
    drop(out);
    if result.is_err() {
        let _ = store.remove_file(temp);
    }
    result
}

/// What [`read_store`] read.
#[derive(Debug, Default)]
pub struct StoreRead {
    /// The run files that read and validated.
    pub files: Vec<RunFile>,
    /// Every run file in the store read and validated, within the store's
    /// bounds. When `false`, a run's guard evidence or its decision may be
    /// missing, and nothing is brought back on its own (audit A7).
    pub complete: bool,
}

/// Every run file in the store, validated: schema version 1, a run id the
/// deck could have written, the file named for its run, no run twice, and
/// lists within their bounds; at most [`MAX_STORE_ENTRIES`] entries looked at
/// and [`MAX_STORE_BYTES`] read. A file that fails any of these is left out
/// and the read is not complete. A missing store is complete and empty.
pub fn read_store(state_dir: &Path) -> StoreRead {
    match open_store(state_dir, false) {
        Ok(dir) => read_store_in(&dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => StoreRead {
            files: Vec::new(),
            complete: true,
        },
        Err(error) => {
            tracing::warn!(%error, "automatic restore: its store could not be opened");
            StoreRead::default()
        }
    }
}

fn read_store_in(dir: &TrustedDir) -> StoreRead {
    let mut read = StoreRead {
        files: Vec::new(),
        complete: true,
    };
    let mut stream = match dir.stream() {
        Ok(stream) => stream,
        Err(error) => {
            tracing::warn!(%error, "automatic restore: its store could not be listed");
            read.complete = false;
            return read;
        }
    };
    let (mut entries, mut bytes) = (0usize, 0u64);
    let mut runs = HashSet::new();
    while let Some(name) = stream.next_name() {
        entries += 1;
        if entries > MAX_STORE_ENTRIES {
            tracing::warn!("automatic restore: its store holds too many entries");
            read.complete = false;
            break;
        }
        let name = match name {
            Ok(name) => name,
            Err(_) => {
                read.complete = false;
                break;
            }
        };
        let Some(name) = name.to_str() else {
            continue;
        };
        if !(name.starts_with("run-") && name.ends_with(".json")) {
            continue;
        }
        match read_run_file(dir, name, &mut bytes) {
            Ok(file) if runs.insert(file.run.clone()) => read.files.push(file),
            Ok(_) => read.complete = false,
            Err(error) => {
                tracing::warn!(%name, %error, "automatic restore: a run file could not be read");
                read.complete = false;
            }
        }
        if bytes > MAX_STORE_BYTES {
            tracing::warn!("automatic restore: its store is too large");
            read.complete = false;
            break;
        }
    }
    read
}

/// One run file, read bounded and validated. `bytes` counts what was read.
fn read_run_file(dir: &TrustedDir, name: &str, bytes: &mut u64) -> std::io::Result<RunFile> {
    use std::io::Read as _;
    let invalid =
        |what: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_string());
    let file = dir.open_regular(name)?;
    let mut body = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut body)?;
    *bytes = bytes.saturating_add(body.len() as u64);
    if body.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("the run file is too large"));
    }
    let run: RunFile = serde_json::from_slice(&body).map_err(|_| invalid("not a run file"))?;
    if run.v != 1 {
        return Err(invalid("a run file of another schema version"));
    }
    if !valid_component(&run.run) || file_name(&run.run) != name {
        return Err(invalid("the run file is not named for its run"));
    }
    if run.decided_runs.len() > MAX_DECIDED_RUNS
        || run.claimed.len() > MAX_AUTO_RESTORE
        || run.unstarted.len() > MAX_AUTO_RESTORE
        || run.carried_from.len() > MAX_DECIDED_RUNS
        || run.idle.len() > MAX_IDLE
        || !run
            .decided_runs
            .iter()
            .chain(&run.carried_from)
            .all(|decided| valid_component(decided))
    {
        return Err(invalid("the run file's lists are out of bounds"));
    }
    Ok(run)
}

/// Remove files of dead runs older than [`RETENTION_MS`], keeping the
/// newest [`KEEP_FILES`], and temporary files dead runs left. Blocking.
fn prune_store(state_dir: &Path, own_run: &str, live: &dyn Fn(&str) -> bool) {
    let Ok(dir) = open_store(state_dir, false) else {
        return;
    };
    let mut files = read_store_in(&dir).files;
    files.sort_by_key(|file| std::cmp::Reverse(file.started_ms));
    let now = crate::launch_records::now_ms();
    for file in files.iter().skip(KEEP_FILES) {
        if file.run != own_run
            && !live(&file.run)
            && now.saturating_sub(file.started_ms) > RETENTION_MS
        {
            let _ = dir.remove_file(file_name(&file.run));
        }
    }
    let Ok(mut stream) = dir.stream() else {
        return;
    };
    let mut temps = Vec::new();
    while let Some(Ok(name)) = stream.next_name() {
        if temps.len() >= MAX_STORE_ENTRIES {
            break;
        }
        if let Some(name) = name.to_str()
            && temp_run(name)
                .is_some_and(|run| run != own_run && valid_component(run) && !live(run))
        {
            temps.push(name.to_string());
        }
    }
    for name in temps {
        let _ = dir.remove_file(name);
    }
}

/// Whether the automatic restore may run, and why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    On,
    /// [`AUTO_RESTORE_ENV`] or `[daemon] restore_after_restart` says off.
    Off,
    /// The config file exists and could not be read, and the environment
    /// does not decide (audit A9): held.
    ConfigUnreadable,
}

/// Whether automatic restore is on: [`AUTO_RESTORE_ENV`] when it holds a
/// value it understands, else `[daemon] restore_after_restart` (default on
/// when there is no config file; held when the file exists and could not be
/// read).
pub fn switch() -> Switch {
    if let Some(decided) = switch_from_environment() {
        return decided;
    }
    let env = std::env::var(AUTO_RESTORE_ENV).ok();
    switch_from(env.as_deref(), crate::config::restore_after_restart())
}

/// [`switch`] when it is decided without reading the config file: by a value of [`AUTO_RESTORE_ENV`] this build understands.
fn switch_from_environment() -> Option<Switch> {
    std::env::var(AUTO_RESTORE_ENV)
        .ok()
        .as_deref()
        .and_then(env_decides)
}

/// What a value of [`AUTO_RESTORE_ENV`] decides, when it is one this build
/// understands.
fn env_decides(value: &str) -> Option<Switch> {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "false" | "no" => Some(Switch::Off),
        "on" | "1" | "true" | "yes" => Some(Switch::On),
        _ => None,
    }
}

/// [`switch`] from the environment's value and the config's
/// (`None`: the config file exists and could not be read).
fn switch_from(env: Option<&str>, config: Option<bool>) -> Switch {
    if let Some(decided) = env.and_then(env_decides) {
        return decided;
    }
    match config {
        Some(true) => Switch::On,
        Some(false) => Switch::Off,
        None => Switch::ConfigUnreadable,
    }
}

/// [`STABLE_AFTER`], or the e2e override.
fn stable_after() -> Duration {
    #[cfg(feature = "e2e")]
    if let Some(secs) = std::env::var(STABLE_SECS_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs);
    }
    STABLE_AFTER
}

/// This computer's boot id (decision D1): Linux's
/// `/proc/sys/kernel/random/boot_id`, macOS's `kern.bootsessionuuid`, on
/// Windows the start's own time (`platform::boot`); `None` where it cannot be
/// read.
pub fn boot_id() -> Option<String> {
    #[cfg(feature = "e2e")]
    if let Some(boot) = std::env::var(BOOT_ID_ENV)
        .ok()
        .filter(|boot| !boot.trim().is_empty())
    {
        return Some(boot.trim().to_string());
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|boot| boot.trim().to_string())
            .filter(|boot| !boot.is_empty())
    }
    #[cfg(target_os = "macos")]
    {
        let name = c"kern.bootsessionuuid";
        let mut buf = [0u8; 128];
        let mut len = buf.len();
        // SAFETY: `name` is NUL-terminated, `buf` and `len` describe a valid
        // writable buffer, and no new value is set.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return None;
        }
        let text = String::from_utf8_lossy(&buf[..len.min(buf.len())]);
        let text = text.trim_end_matches('\0').trim().to_string();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(windows)]
    {
        crate::platform::boot::Boot::current().map(|boot| boot.id.to_string())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

/// When this computer booted, in milliseconds since the Unix epoch (review
/// R9): Linux's `btime` in `/proc/stat`, macOS's `kern.boottime`, Windows'
/// own note of it (`platform::boot`); `None` where it cannot be read.
pub fn boot_time_ms() -> Option<u64> {
    #[cfg(feature = "e2e")]
    if let Ok(value) = std::env::var(BOOT_TIME_MS_ENV) {
        let value = value.trim();
        if value == "unknown" {
            return None;
        }
        if let Ok(ms) = value.parse::<u64>() {
            return Some(ms);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        stat.lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|secs| secs.trim().parse::<u64>().ok())
            .and_then(|secs| secs.checked_mul(1000))
    }
    #[cfg(target_os = "macos")]
    {
        let name = c"kern.boottime";
        let mut tv = libc::timeval {
            tv_sec: 0,
            tv_usec: 0,
        };
        let mut len = std::mem::size_of::<libc::timeval>();
        // SAFETY: `name` is NUL-terminated, `tv` and `len` describe a valid
        // writable buffer of the size the call expects, and no new value is
        // set.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                (&mut tv as *mut libc::timeval).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 || len != std::mem::size_of::<libc::timeval>() || tv.tv_sec <= 0 {
            return None;
        }
        u64::try_from(tv.tv_sec)
            .ok()?
            .checked_mul(1000)?
            .checked_add(u64::try_from(tv.tv_usec).ok()? / 1000)
    }
    #[cfg(windows)]
    {
        crate::platform::boot::Boot::current().map(|boot| boot.at_ms)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

/// Decision D1, review R9: whether a dead run is from before this boot of
/// the computer. Its own run file's boot id decides when both it and this
/// boot's are known. Otherwise (a run of an older build, which wrote no
/// file) its newest journal line, `newest_ms`, is compared with this boot's
/// time; when that is unknown too, it counts as from before the boot, so
/// nothing comes back on a guess.
fn from_before_boot(
    file_boot: Option<&str>,
    our_boot: Option<&str>,
    newest_ms: u64,
    boot_time_ms: Option<u64>,
) -> bool {
    match (file_boot, our_boot) {
        (Some(theirs), Some(ours)) => theirs != ours,
        _ => boot_time_ms.is_none_or(|booted| newest_ms < booted),
    }
}

/// Whether an interrupted agent of this verdict and type comes back on its
/// own, and how: `Some(true)` with its conversation, `Some(false)` started
/// over, `None` not at all (decision D3).
fn automatic_action(verdict: RestoreVerdict, agent_type: Option<&AgentType>) -> Option<bool> {
    match verdict {
        RestoreVerdict::Resume => Some(true),
        RestoreVerdict::StartOver {
            reason: RestoreReason::AgentCannotResume,
        } if cannot_resume(agent_type) => Some(false),
        _ => None,
    }
}

/// A known agent type the deck has no way to resume.
fn cannot_resume(agent_type: Option<&AgentType>) -> bool {
    agent_type.is_some_and(|agent| {
        *agent != AgentType::None && crate::agent_registry::spec(agent).resume.is_none()
    })
}

/// One agent the plan chose.
#[derive(Debug, Clone)]
struct Planned {
    attempt: AttemptId,
    name: Option<String>,
    resume: bool,
    /// Why it is started over rather than restored with its conversation,
    /// when `resume` is false, as the forecast says it.
    start_over_reason: RestoreReason,
    /// A dispatched unit's one agent, or its team's lead: its saved task is
    /// held once it is started over.
    unit: bool,
    /// The work that task is filed under.
    work: WorkId,
    /// Its launch record, for a team's lead.
    lead: Option<LaunchRecord>,
    cwd: Option<String>,
    /// The identity `cwd` named at launch (PR #2660 fix20).
    cwd_identity: Option<crate::launch_records::FolderIdentity>,
    command: Option<String>,
    /// Issue #929: the orchestration instance and role name the agent is
    /// brought back into, for a role pane.
    seat: Option<(String, String)>,
}

impl Planned {
    /// What a client's start of the same agent would look like; `None` with
    /// no folder.
    async fn guarded(&self) -> Option<Guarded> {
        let (command, cwd) = (self.command.clone(), self.cwd.clone()?);
        Some(blocking(move || Guarded::of(command, cwd)).await)
    }
}

/// Run `f`, which reads the disk, on the blocking pool (PR #2646 review Q1).
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(f).await {
        Ok(value) => value,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        // Cancelled: the runtime is going away, and this task with it.
        Err(_) => std::future::pending().await,
    }
}

/// One item's planned agents.
#[derive(Debug, Clone)]
struct PlannedItem {
    item: String,
    agents: Vec<Planned>,
}

/// What a start decided.
struct Plan {
    file: RunFile,
    status: AutoRestoreStatus,
    items: Vec<PlannedItem>,
}

/// A NotRestored outcome for `agent`, with `reason`.
fn left_out(
    agent: &crate::interrupted_work::ItemAgent,
    reason: &str,
    message: String,
) -> AutoRestoreOutcome {
    AutoRestoreOutcome {
        attempt: agent.attempt.to_string(),
        name: agent.name.clone(),
        outcome: AutoRestoreOutcomeKind::NotRestored,
        reason: Some(reason.to_string()),
        message: Some(message),
        successor_agent: None,
        saved_task_held: false,
    }
}

/// [`left_out`] for a [`RestoreReason`].
fn left_for(
    agent: &crate::interrupted_work::ItemAgent,
    reason: RestoreReason,
) -> AutoRestoreOutcome {
    left_out(
        agent,
        &code(reason),
        crate::interrupted_work::restore_reason_sentence(reason).to_string(),
    )
}

/// Whether an agent of a run this start is responsible for, which it does not
/// bring back for `reason`, is named in its outcomes (review R12): not a
/// shell, which the saved workspace starts again, and not one the restart did
/// not stop or that is already back.
fn reported_left(reason: Option<RestoreReason>) -> bool {
    !matches!(
        reason,
        Some(RestoreReason::DefaultShell | RestoreReason::NotInterrupted | RestoreReason::Restored)
    )
}

/// Why a start that would decide `undecided` holds its automatic restore,
/// as the held wire code, the run it is about and the status reason, or
/// `None`:
/// - the guard (decision D12): a dead run that brought agents back and was
///   neither stable nor stopped;
/// - audit A7: a run file that could not be read, which may be the one that
///   trips the guard or decides a run;
/// - audit A9: a config file that exists and could not be read, which may be
///   the one that switched it off, unless the environment decided.
///
/// Nothing to decide holds nothing. Shared by [`plan`] and
/// [`forecast_batch_planned`] (audit B3), so a stop is not let through on a
/// forecast the next start's hold would break.
fn hold_reason(
    files: &HashMap<&str, &RunFile>,
    store_complete: bool,
    undecided: &[&str],
    switch: Switch,
) -> Option<(&'static str, String, RestoreReason)> {
    if let Some(tripped) = undecided
        .iter()
        .find_map(|run| files.get(run).filter(|f| f.tripped()))
    {
        return Some((
            AUTO_RESTORE_HELD_CRASH,
            tripped.run.clone(),
            RestoreReason::AutoHeld,
        ));
    }
    if undecided.is_empty() {
        return None;
    }
    if !store_complete {
        return Some((
            AUTO_RESTORE_HELD_STORE,
            String::new(),
            RestoreReason::AutoStoreUnreadable,
        ));
    }
    (switch == Switch::ConfigUnreadable).then(|| {
        (
            AUTO_RESTORE_HELD_CONFIG,
            String::new(),
            RestoreReason::AutoConfigUnreadable,
        )
    })
}

/// `attempts` as [`RunFile::idle`] keeps them: in one order, whatever order
/// they were found in, and at most [`MAX_IDLE`].
fn idle_list(mut attempts: Vec<String>) -> Vec<String> {
    attempts.sort();
    attempts.truncate(MAX_IDLE);
    attempts
}

/// Issue #2951: the attempts a start leaves stopped because each was an
/// on-demand instance idle when its run ended, by the run files `store`. One
/// the journal `lines` say still owes a task is not among them, whatever its
/// run file says: a task can be delegated just before a crash. Shared by
/// [`plan`] and the forecast ([`forecast_batch_planned`]).
fn idle_attempts<'s>(
    store: &'s [RunFile],
    lines: &[crate::work_journal::Line],
) -> HashSet<&'s str> {
    let mut idle: HashSet<&str> = store
        .iter()
        .flat_map(|f| f.idle.iter().map(String::as_str))
        .collect();
    if !idle.is_empty() {
        idle.retain(|attempt| {
            AttemptId::parse(attempt)
                .is_some_and(|attempt| !crate::team_restore::owes_task(lines, &attempt))
        });
    }
    idle
}

/// Issue #2951: how many on-demand instances of the orchestration `record`
/// started the restart left stopped for being idle, for its restart note.
/// Blocking.
pub(crate) fn idle_teammates_left(
    state_dir: &Path,
    lines: &[crate::work_journal::Line],
    record: &LaunchRecord,
) -> usize {
    let Some(orchestration) = record.orchestration_id.as_deref() else {
        return 0;
    };
    let store = read_store(state_dir);
    idle_attempts(&store.files, lines)
        .into_iter()
        .filter_map(AttemptId::parse)
        .filter(|attempt| attempt.run() == record.attempt.run())
        .filter(|attempt| {
            crate::launch_records::read_attempt(state_dir, attempt)
                .ok()
                .flatten()
                .is_some_and(|mate| mate.orchestration_id.as_deref() == Some(orchestration))
        })
        .count()
}

/// The dead runs a start decides about, and the ones it brings agents back
/// from ([`choose_runs`]).
struct RunChoice<'a> {
    /// The runs it names as decided, newest first, at most
    /// [`MAX_DECIDED_RUNS`].
    undecided: Vec<(&'a str, u64)>,
    /// [`RunFile::adopted_through_ms`] for its own run file.
    adopted_through_ms: Option<u64>,
    /// The runs whose agents it plans, before the reboot check.
    candidates: HashSet<&'a str>,
}

/// Which dead runs a start whose own run is `own_run` decides about, given
/// the newest journal line of every run (`newest`), the other runs' files
/// (`store`) and which runs are live. Shared by [`plan`] and the forecast
/// ([`forecast_batch_planned`]: its hold and its limit accounting), so the
/// two decide about and count the same runs.
fn choose_runs<'a>(
    newest: &HashMap<&'a str, u64>,
    store: &[RunFile],
    own_run: &str,
    live: &dyn Fn(&str) -> bool,
) -> RunChoice<'a> {
    let decided: HashSet<&str> = store
        .iter()
        .flat_map(|f| f.decided_runs.iter().map(String::as_str))
        .collect();
    // Review R8: runs adopted, or left unnamed, by an earlier start.
    let adopted_through = store.iter().filter_map(|f| f.adopted_through_ms).max();
    let mut undecided: Vec<(&'a str, u64)> = newest
        .iter()
        .filter(|(run, at)| {
            **run != own_run
                && !decided.contains(**run)
                && !live(run)
                && adopted_through.is_none_or(|through| **at > through)
        })
        .map(|(run, at)| (*run, *at))
        .collect();
    undecided.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    // Review R8: what this start takes responsibility for beyond the runs it
    // names, for good: on first adoption everything up to the newest run;
    // otherwise any run past the most one file names.
    let newly_through = if store.is_empty() {
        undecided.first().map(|(_, at)| *at)
    } else {
        undecided
            .get(MAX_DECIDED_RUNS..)
            .and_then(|dropped| dropped.iter().map(|(_, at)| *at).max())
    };
    undecided.truncate(MAX_DECIDED_RUNS);
    // First adoption: only the newest dead run comes back.
    let candidates: HashSet<&str> = if store.is_empty() {
        undecided.first().map(|(run, _)| *run).into_iter().collect()
    } else {
        undecided.iter().map(|(run, _)| *run).collect()
    };
    RunChoice {
        undecided,
        adopted_through_ms: adopted_through.max(newly_through),
        candidates,
    }
}

/// Decide what this start brings back. Blocking.
fn plan(
    journal: &crate::work_journal::WorkJournal,
    retained: Option<&crate::retained_store::RetainedStore>,
    state_dir: &Path,
    process: &str,
    switch: Switch,
    boot: Option<String>,
    boot_time: Option<u64>,
) -> Plan {
    let own_run = journal.run().to_string();
    let now = crate::launch_records::now_ms();
    let mut file = RunFile {
        v: 1,
        run: own_run.clone(),
        boot: boot.clone(),
        phase: AutoRestorePhase::Settled,
        decided_runs: Vec::new(),
        claimed: Vec::new(),
        started: 0,
        started_ms: now,
        settled_ms: None,
        stable: false,
        held: None,
        stopped: None,
        adopted_through_ms: None,
        unstarted: Vec::new(),
        carried_from: Vec::new(),
        idle: Vec::new(),
    };
    let mut status = AutoRestoreStatus {
        process: process.to_string(),
        phase: AutoRestorePhase::Settled,
        claimed: Vec::new(),
        outcomes: Vec::new(),
        starting: Vec::new(),
        held: None,
        reason: None,
        decided_runs: None,
        dismissed: false,
    };
    let done = |mut file: RunFile, mut status: AutoRestoreStatus, phase| {
        file.phase = phase;
        status.phase = phase;
        Plan {
            file,
            status,
            items: Vec::new(),
        }
    };
    let hold = |mut file: RunFile,
                mut status: AutoRestoreStatus,
                code: &str,
                of_run: String,
                reason: RestoreReason| {
        let held = AutoRestoreHeld {
            reason: code.to_string(),
            of_run,
        };
        file.held = Some(held.clone());
        status.held = Some(held);
        status.reason = Some(reason);
        done(file, status, AutoRestorePhase::Held)
    };
    let live = |run: &str| journal.run_is_live(run);
    let store_read = read_store(state_dir);
    let store: Vec<RunFile> = store_read
        .files
        .into_iter()
        .filter(|f| f.run != own_run)
        .collect();
    let snap = match crate::interrupted_work_daemon::snapshot(journal, retained) {
        Ok(snap) => snap,
        Err(error) => {
            tracing::warn!(%error, "automatic restore: the work journal could not be read");
            return done(file, status, AutoRestorePhase::Settled);
        }
    };
    // Every dead run the journal names, with its newest line.
    let mut newest: HashMap<&str, u64> = HashMap::new();
    for line in &snap.read.lines {
        let at = newest.entry(line.run.as_str()).or_default();
        *at = (*at).max(line.ts_ms);
    }
    let RunChoice {
        undecided,
        adopted_through_ms,
        mut candidates,
    } = choose_runs(&newest, &store, &own_run, &live);
    file.adopted_through_ms = adopted_through_ms;
    file.decided_runs = undecided.iter().map(|(run, _)| run.to_string()).collect();
    // Audit B6: what this start's notice speaks for, from here on whatever
    // it goes on to do with those runs.
    status.decided_runs = Some(file.decided_runs.clone());
    let files: HashMap<&str, &RunFile> = store.iter().map(|f| (f.run.as_str(), f)).collect();
    // PR #2660 review (Qodo): a run stopped gracefully before it started
    // every agent it claimed leaves those to this start, once: the runs it
    // decided are not decided again, so its claims are taken over instead,
    // and named here so no later start takes them again. A hold or the
    // switch being off leaves them for a person, as it does the runs this
    // start decides; one from before this boot does not come back
    // (decision D1).
    let carried_over: HashSet<&str> = store
        .iter()
        .flat_map(|f| f.carried_from.iter().map(String::as_str))
        .collect();
    let mut carried: HashSet<&str> = HashSet::new();
    let mut carried_rebooted: HashSet<&str> = HashSet::new();
    for stopped in store.iter().filter(|f| {
        f.stopped.is_some()
            && !f.unstarted.is_empty()
            && !live(&f.run)
            && !carried_over.contains(f.run.as_str())
    }) {
        if file.carried_from.len() >= MAX_DECIDED_RUNS {
            break;
        }
        file.carried_from.push(stopped.run.clone());
        let into = if from_before_boot(
            stopped.boot.as_deref(),
            boot.as_deref(),
            stopped.started_ms,
            boot_time,
        ) {
            &mut carried_rebooted
        } else {
            &mut carried
        };
        into.extend(stopped.unstarted.iter().map(String::as_str));
    }
    let undecided_runs: Vec<&str> = undecided.iter().map(|(run, _)| *run).collect();
    if let Some((code, of_run, reason)) =
        hold_reason(&files, store_read.complete, &undecided_runs, switch)
    {
        tracing::warn!(%code, %of_run, "automatic restore: held");
        return hold(file, status, code, of_run, reason);
    }
    match switch {
        Switch::On => {}
        Switch::Off => {
            status.reason = Some(RestoreReason::AutoOff);
            return done(file, status, AutoRestorePhase::Off);
        }
        // Nothing to decide: nothing held.
        Switch::ConfigUnreadable => return done(file, status, AutoRestorePhase::Settled),
    }
    // Decision D1, review R9: a run from before this boot is not brought
    // back, nor one whose boot cannot be told.
    let rebooted: HashSet<&str> = candidates
        .iter()
        .copied()
        .filter(|run| {
            from_before_boot(
                files.get(run).and_then(|f| f.boot.as_deref()),
                boot.as_deref(),
                newest.get(run).copied().unwrap_or_default(),
                boot_time,
            )
        })
        .collect();
    candidates.retain(|run| !rebooted.contains(run));
    // An incomplete read brings nothing back; its agents are named, with why.
    let launch_read = crate::launch_records::read_to_restore(state_dir);
    let launches: Vec<LaunchRecord> = match &launch_read {
        Ok(read) if !snap.list.incomplete && !read.truncated && read.skipped == 0 => {
            read.records.clone()
        }
        _ => Vec::new(),
    };
    let incomplete = snap.list.incomplete
        || launch_read
            .as_ref()
            .map_or(true, |read| read.truncated || read.skipped > 0);
    let mut items: Vec<&crate::interrupted_work::InterruptedItem> =
        snap.list.items.iter().collect();
    items.sort_by_key(|item| item.last_entry.ts_ms);
    let idle = idle_attempts(&store, &snap.read.lines);
    let mut planned_items = Vec::new();
    let mut count = 0usize;
    let dispatches = crate::interrupted_work::dispatches(&snap.read);
    for item in items {
        let mut agents = Vec::new();
        for (at, agent) in item.agents.iter().enumerate() {
            let run = agent.attempt.run();
            if rebooted.contains(run) || carried_rebooted.contains(agent.attempt.as_str()) {
                if automatic_action(agent.restore, agent.agent_type.as_ref()).is_some() {
                    status.outcomes.push(left_out(
                        agent,
                        AUTO_RESTORE_REASON_COMPUTER_RESTARTED,
                        crate::interrupted_work::AUTO_RESTORE_COMPUTER_RESTARTED.into(),
                    ));
                }
                continue;
            }
            if !candidates.contains(run) && !carried.contains(agent.attempt.as_str()) {
                continue;
            }
            // Issue #2951: before the verdict, so an idle instance reads as
            // left for being idle whatever else would have kept it.
            if idle.contains(agent.attempt.as_str()) {
                if reported_left(agent.restore.reason())
                    && at < crate::interrupted_work::MAX_ITEM_AGENTS
                {
                    status
                        .outcomes
                        .push(left_for(agent, RestoreReason::IdleInstance));
                }
                continue;
            }
            let Some(resume) = automatic_action(agent.restore, agent.agent_type.as_ref()) else {
                // Review R12: excluded while planning, and why. Issue #2751:
                // named for the agents a reply of the item lists, the
                // interrupted ones first, so an item's finished attempts do
                // not each add an outcome when the read is incomplete.
                let reason = agent.restore.reason();
                if reported_left(reason) && at < crate::interrupted_work::MAX_ITEM_AGENTS {
                    status
                        .outcomes
                        .push(left_for(agent, reason.unwrap_or(RestoreReason::Unknown)));
                }
                continue;
            };
            if incomplete {
                status
                    .outcomes
                    .push(left_for(agent, RestoreReason::IncompleteRead));
                continue;
            }
            let mut records = launches.iter().filter(|r| r.attempt == agent.attempt);
            let Some(record) = records.next() else {
                status
                    .outcomes
                    .push(left_for(agent, RestoreReason::NoLaunchRecord));
                continue;
            };
            if let Some(reason) = left_out_of_plan(agent, record) {
                status.outcomes.push(left_for(agent, reason));
                continue;
            }
            // The forecast counts slots by the same checks
            // (`takes_plan_slot`); change both together.
            if count >= MAX_AUTO_RESTORE {
                status
                    .outcomes
                    .push(left_for(agent, RestoreReason::AutoTooMany));
                continue;
            }
            count += 1;
            // PRD #1790 Stage 4, decision 5: a worker that starts fresh for
            // each task comes back fresh while it is between tasks, whether
            // or not its agent can be resumed.
            let clear_worker = crate::team_restore::idle_clear_worker(&snap.read.lines, record);
            // A team's worker is given its work by its lead, not the unit's
            // saved task.
            let unit = item.kind == ItemKind::Unit && crate::team_restore::reads_reports(record);
            agents.push(Planned {
                attempt: agent.attempt.clone(),
                name: agent.name.clone(),
                resume: resume && !clear_worker,
                start_over_reason: if clear_worker {
                    RestoreReason::ClearWorker
                } else {
                    RestoreReason::AgentCannotResume
                },
                unit,
                work: unit
                    .then(|| dispatches.get(&record.work).cloned())
                    .flatten()
                    .unwrap_or_else(|| record.work.clone()),
                lead: (unit && record.is_role()).then(|| record.clone()),
                cwd: record.cwd.clone(),
                cwd_identity: record.cwd_identity,
                command: record.command.clone(),
                seat: match record.tab_membership() {
                    Some(crate::agent_pty::TabMembership::Orchestration {
                        role_name,
                        orchestration_id: Some(instance),
                        ..
                    }) => Some((instance, role_name)),
                    _ => None,
                },
            });
        }
        if !agents.is_empty() {
            planned_items.push(PlannedItem {
                item: item.id.to_string(),
                agents,
            });
        }
    }
    let claimed: Vec<String> = planned_items
        .iter()
        .flat_map(|item| item.agents.iter().map(|a| a.attempt.to_string()))
        .collect();
    file.claimed = claimed.clone();
    status.claimed = claimed;
    let phase = if planned_items.is_empty() {
        AutoRestorePhase::Settled
    } else {
        AutoRestorePhase::Running
    };
    file.phase = phase;
    status.phase = phase;
    Plan {
        file,
        status,
        items: planned_items,
    }
}

/// Start the daemon's automatic restore, once its work journal is open and
/// its inbox installed. `None` when there is no journal: nothing to restore
/// from, and the list carries no status.
pub fn spawn(
    registry: Arc<AgentPtyRegistry>,
    state: crate::state::SharedState,
    event_tx: broadcast::Sender<BroadcastMsg>,
) -> Option<tokio::task::JoinHandle<()>> {
    let journal = registry.work().journal().cloned()?;
    let state_dir = journal.state_dir()?.to_path_buf();
    let process = crate::daemon_protocol::try_daemon_instance_id()
        .ok()?
        .to_string();
    // PR #2788 review: decided here only when the environment decides it,
    // which reads no file on the daemon's startup path; otherwise the
    // restore task reads the config before it plans.
    let early = switch_from_environment();
    {
        let mut inner = registry.auto_restore().lock();
        inner.state_dir = Some(state_dir.clone());
        inner.brings_nothing_back = early.is_some_and(|switch| switch != Switch::On);
        inner.status = Some(AutoRestoreStatus {
            process: process.clone(),
            phase: AutoRestorePhase::Planning,
            claimed: Vec::new(),
            outcomes: Vec::new(),
            starting: Vec::new(),
            held: None,
            reason: None,
            decided_runs: None,
            dismissed: false,
        });
    }
    Some(tokio::spawn(run(
        registry, state, event_tx, journal, state_dir, process, early,
    )))
}

async fn run(
    registry: Arc<AgentPtyRegistry>,
    state: crate::state::SharedState,
    event_tx: broadcast::Sender<BroadcastMsg>,
    journal: crate::work_journal::WorkJournal,
    state_dir: PathBuf,
    process: String,
    early: Option<Switch>,
) {
    // Read once, before planning, so what a person's request is told while
    // this start plans agrees with what the plan decides.
    let switch = early.unwrap_or_else(switch);
    registry.auto_restore().lock().brings_nothing_back = switch != Switch::On;
    // e2e only: a planning phase stretched, then held, so a test can act
    // while this start is still planning.
    #[cfg(feature = "e2e")]
    {
        if let Some(ms) = std::env::var(PLAN_DELAY_MS_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
        {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        crate::task_completion::e2e_seams::pause("auto-restore-planning").await;
    }
    let retained = registry.inbox().retained_store();
    let boot = boot_id();
    let boot_time = boot_time_ms();
    let planned = {
        let journal = journal.clone();
        let state_dir = state_dir.clone();
        tokio::task::spawn_blocking(move || {
            journal.wait_recovery_attempted(RECOVERY_WAIT);
            let plan = plan(
                &journal,
                retained.as_deref(),
                &state_dir,
                &process,
                switch,
                boot,
                boot_time,
            );
            let live = |run: &str| journal.run_is_live(run);
            prune_store(&state_dir, journal.run(), &live);
            plan
        })
        .await
    };
    let Ok(Plan {
        file,
        status,
        items,
    }) = planned
    else {
        registry
            .auto_restore()
            .update_status(|status| status.phase = AutoRestorePhase::Settled);
        return;
    };
    // The plan goes on disk before anything is brought back: the guard needs
    // it. Off the status lock, on the blocking pool (audit A8).
    let written = {
        let writer = Arc::clone(&registry);
        let state_dir = state_dir.clone();
        tokio::task::spawn_blocking(move || {
            let auto = writer.auto_restore();
            let store = open_store(&state_dir, true);
            if let Err(error) = &store {
                tracing::warn!(%error, "automatic restore: its store could not be opened");
            }
            auto.lock().store = store.ok().map(Arc::new);
            auto.commit_plan(file)
        })
        .await
        .unwrap_or(false)
    };
    let mut guarded: Vec<Guarded> = Vec::new();
    let mut claimed_folders: Vec<(String, Hold)> = Vec::new();
    for agent in items.iter().flat_map(|item| item.agents.iter()) {
        if let Some(target) = agent.guarded().await {
            guarded.push(target);
        }
        if let Some(cwd) = agent.cwd.clone() {
            let attempt = agent.attempt.to_string();
            claimed_folders.extend(
                blocking(move || holds_of(reached_through(Path::new(&cwd))))
                    .await
                    .into_iter()
                    .map(|entry| (attempt.clone(), entry)),
            );
        }
    }
    {
        let mut inner = registry.auto_restore().lock();
        let mut status = status;
        if !written && !items.is_empty() {
            status.phase = AutoRestorePhase::Settled;
            status.claimed.clear();
            // PR #2646 review (Qodo item 10): no plan on disk means no run
            // was decided, and none of its agents is started, so this notice
            // speaks for none of them: each stays named as stopped beside it,
            // and a later start decides those runs again.
            status.decided_runs = Some(Vec::new());
        } else {
            inner.guarded = guarded;
            inner.restoring_roles = items
                .iter()
                .flat_map(|item| item.agents.iter())
                .filter_map(|agent| agent.seat.clone())
                .collect();
            inner.claimed_folders = claimed_folders;
        }
        inner.status = Some(status);
    }
    if !written || items.is_empty() {
        return;
    }
    // e2e only: the plan is on disk and nothing is started yet.
    #[cfg(feature = "e2e")]
    crate::task_completion::e2e_seams::pause("auto-restore-plan-committed").await;
    tracing::info!(
        agents = items.iter().map(|i| i.agents.len()).sum::<usize>(),
        "automatic restore: bringing agents back after the restart"
    );
    let auto = registry.auto_restore();
    let late = crate::agent_restore::Late::default();
    let mut started = 0u64;
    for mut item in items {
        // PR #2646 review: a client's start of the same agent that was let
        // through before this plan was published is waited for, so the
        // restore's own check finds its agent in the folder; one that stays
        // undecided leaves the agent to a person.
        let mut ready = Vec::new();
        for agent in std::mem::take(&mut item.agents) {
            let free = match agent.guarded().await {
                Some(target) => {
                    auto.admissions_done(&target, ADMISSION_WAIT, &|agent| {
                        registry.agent_is_live(agent)
                    })
                    .await
                }
                None => true,
            };
            if free {
                ready.push(agent);
            } else {
                let in_use = RestoreRefused::new(None, RestoreRefusal::DirectoryInUse);
                let left = not_restored(&agent, Some(&in_use));
                auto.update_status(|status| status.outcomes.push(left));
            }
        }
        item.agents = ready;
        let resume: Vec<&Planned> = item.agents.iter().filter(|a| a.resume).collect();
        if !resume.is_empty() {
            // PR #2660 review (Qodo): the restore marks each agent's start as
            // under way as it begins it, so a stop between two agents of a
            // team leaves the ones not begun to the next start.
            if auto.stopping() {
                break;
            }
            let attempts: Vec<String> = resume.iter().map(|a| a.attempt.to_string()).collect();
            let outcome = with_busy_retry(|| {
                crate::agent_restore::restore_automatically(
                    crate::agent_restore::Daemon {
                        registry: &registry,
                        state: &state,
                        event_tx: &event_tx,
                    },
                    item.item.clone(),
                    resume.iter().map(|a| a.attempt.to_string()).collect(),
                    &late,
                )
            })
            .await;
            let mut outcomes = Vec::new();
            let mut left = false;
            for agent in &resume {
                if let Some(back) = outcome.restored.iter().find(|r| r.attempt == agent.attempt) {
                    started += 1;
                    auto.brought_back(&back.agent_id, agent).await;
                    outcomes.push(restored(agent, back.agent_id.clone()));
                } else if let Some(waiting) =
                    outcome.waiting.iter().find(|w| w.attempt == agent.attempt)
                {
                    started += 1;
                    auto.waits(&waiting.agent_id, agent).await;
                    follow_waiting(&registry, &late, agent, None);
                } else {
                    let refusal = outcome
                        .refused
                        .iter()
                        .find(|r| r.attempt.as_ref() == Some(&agent.attempt))
                        .or_else(|| outcome.refused.iter().find(|r| r.attempt.is_none()));
                    // Not begun when the stop was recorded, whatever a retry
                    // after it answered: the next start brings it back, so
                    // this run names no outcome for it.
                    if auto.left_to_next_start(agent.attempt.as_str()) {
                        left = true;
                        continue;
                    }
                    outcomes.push(not_restored(agent, refusal));
                }
            }
            auto.update_status(|status| status.outcomes.extend(outcomes));
            auto.end_starts(&attempts);
            if left {
                break;
            }
        }
        let mut stopping = false;
        for agent in item.agents.iter().filter(|a| !a.resume) {
            let attempts = [agent.attempt.to_string()];
            if !auto.begin_starts(&attempts) {
                stopping = true;
                break;
            }
            let outcome = with_busy_retry_over(|| {
                crate::agent_restore::start_over_automatically(
                    crate::agent_restore::Daemon {
                        registry: &registry,
                        state: &state,
                        event_tx: &event_tx,
                    },
                    item.item.clone(),
                    agent.attempt.to_string(),
                    &late,
                )
            })
            .await;
            if let Some(waiting) = &outcome.waiting {
                started += 1;
                auto.waits(&waiting.agent_id, agent).await;
                follow_waiting(&registry, &late, agent, Some(item.item.clone()));
                auto.end_starts(&attempts);
                continue;
            }
            let result = match outcome.started {
                Some(back) => {
                    started += 1;
                    auto.brought_back(&back.agent_id, agent).await;
                    started_over(auto, &item.item, agent, back)
                }
                None => not_restored(agent, outcome.refused.as_ref()),
            };
            auto.update_status(|status| status.outcomes.push(result));
            auto.end_starts(&attempts);
        }
        if stopping {
            break;
        }
    }
    let settled = crate::launch_records::now_ms();
    {
        let writer = Arc::clone(&registry);
        let _ = tokio::task::spawn_blocking(move || {
            writer.auto_restore().update_file(|file| {
                file.phase = AutoRestorePhase::Settled;
                file.settled_ms = Some(settled);
                file.started = started;
                file.stable = started == 0;
            })
        })
        .await;
    }
    {
        let mut inner = auto.lock();
        inner.guarded.clear();
        if let Some(status) = inner.status.as_mut() {
            status.phase = AutoRestorePhase::Settled;
            status.starting.clear();
        }
    }
    tracing::info!(started, "automatic restore: settled");
    if started > 0 {
        tokio::time::sleep(stable_after()).await;
        // Review R7: from here a client that does not say its start replays
        // a saved workspace is a person's, and goes through.
        auto.lock().stable = true;
        let writer = Arc::clone(&registry);
        let _ = tokio::task::spawn_blocking(move || {
            writer.auto_restore().update_file(|file| file.stable = true)
        })
        .await;
    }
}

/// Issue #3029: `agent`'s start waits at a question of its own: put its end
/// in the status once there is one. `over` names the item of a start over,
/// `None` for a restore.
fn follow_waiting(
    registry: &Arc<AgentPtyRegistry>,
    late: &crate::agent_restore::Late,
    agent: &Planned,
    over: Option<String>,
) {
    use crate::agent_restore::Ended;
    let end = late.take(&agent.attempt);
    let registry = Arc::clone(registry);
    let agent = agent.clone();
    tokio::spawn(async move {
        let end = match end {
            Some(end) => end.await.ok(),
            None => None,
        };
        let auto = registry.auto_restore();
        let outcome = match (end, over) {
            (Some(Ended::Back(back)), Some(item)) => started_over(auto, &item, &agent, back),
            (Some(Ended::Back(back)), None) => restored(&agent, back.agent_id),
            (Some(Ended::Refused(refused)), _) => not_restored(&agent, Some(&refused)),
            (None, _) => not_restored(&agent, None),
        };
        auto.wait_ended(&agent, outcome);
    });
}

/// The outcome of `agent`, of the item `item`, started over as `back`, its
/// saved task held when it is a dispatched unit's.
fn started_over(
    auto: &AutoRestore,
    item: &str,
    agent: &Planned,
    back: crate::interrupted_work::RestoredAgent,
) -> AutoRestoreOutcome {
    let held = agent.unit && agent.cwd.is_some();
    if held {
        auto.hold_saved_task(
            &back.agent_id,
            HeldTask {
                work: agent.work.clone(),
                item: WorkId::parse(item).unwrap_or_else(|| agent.work.clone()),
                cwd: agent.cwd.clone().unwrap_or_default(),
                cwd_identity: agent.cwd_identity,
                pane_id: back.pane_id.clone(),
                lead: agent.lead.clone(),
            },
        );
    }
    AutoRestoreOutcome {
        outcome: AutoRestoreOutcomeKind::StartedOver,
        reason: Some(code(agent.start_over_reason)),
        message: Some(
            crate::interrupted_work::restore_reason_sentence(agent.start_over_reason).to_string(),
        ),
        saved_task_held: held,
        ..restored(agent, back.agent_id)
    }
}

fn code<T: Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

fn restored(agent: &Planned, successor: String) -> AutoRestoreOutcome {
    AutoRestoreOutcome {
        attempt: agent.attempt.to_string(),
        name: agent.name.clone(),
        outcome: AutoRestoreOutcomeKind::Restored,
        reason: None,
        message: None,
        successor_agent: Some(successor),
        saved_task_held: false,
    }
}

fn not_restored(agent: &Planned, refused: Option<&RestoreRefused>) -> AutoRestoreOutcome {
    let refusal = refused.map_or(RestoreRefusal::Unknown, |refused| refused.reason);
    // Issue #2780: `not-listed` answers a person's restore that named no
    // listed item; for the deck's own restore it means the item left the
    // list after the plan claimed it, which its own code says.
    let (reason, message) = if refusal == RestoreRefusal::NotListed {
        (
            crate::interrupted_work::AUTO_RESTORE_REASON_NO_LONGER_LISTED.to_string(),
            crate::interrupted_work::AUTO_RESTORE_NO_LONGER_LISTED.to_string(),
        )
    } else {
        // As refused: it can name the folder.
        let message = refused.map_or_else(
            || crate::interrupted_work::restore_refusal_sentence(refusal).to_string(),
            |refused| refused.message.clone(),
        );
        (code(refusal), message)
    };
    AutoRestoreOutcome {
        attempt: agent.attempt.to_string(),
        name: agent.name.clone(),
        outcome: AutoRestoreOutcomeKind::NotRestored,
        reason: Some(reason),
        message: Some(message),
        successor_agent: None,
        saved_task_held: false,
    }
}

/// A restore refused whole `restore-busy` is tried again, every
/// [`BUSY_RETRY`] for at most [`BUSY_BOUND`].
async fn with_busy_retry<F, Fut>(mut attempt: F) -> crate::interrupted_work::RestoreOutcome
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = crate::interrupted_work::RestoreOutcome>,
{
    let deadline = tokio::time::Instant::now() + BUSY_BOUND;
    loop {
        let outcome = attempt().await;
        let busy = outcome
            .refused
            .iter()
            .any(|r| r.attempt.is_none() && busy(r.reason));
        if !busy || tokio::time::Instant::now() >= deadline {
            return outcome;
        }
        tokio::time::sleep(BUSY_RETRY).await;
    }
}

/// [`with_busy_retry`] for a start over.
async fn with_busy_retry_over<F, Fut>(mut attempt: F) -> crate::interrupted_work::StartOverOutcome
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = crate::interrupted_work::StartOverOutcome>,
{
    let deadline = tokio::time::Instant::now() + BUSY_BOUND;
    loop {
        let outcome = attempt().await;
        let busy = outcome
            .refused
            .as_ref()
            .is_some_and(|r| r.attempt.is_none() && busy(r.reason));
        if !busy || tokio::time::Instant::now() >= deadline {
            return outcome;
        }
        tokio::time::sleep(BUSY_RETRY).await;
    }
}

fn busy(reason: RestoreRefusal) -> bool {
    matches!(
        reason,
        RestoreRefusal::RestoreBusy | RestoreRefusal::TooManyPending
    )
}

// ---------------------------------------------------------------------------
// The forecast: what a restart would do to each running agent.
// ---------------------------------------------------------------------------

/// What a restart would do to the running agent of `attempt`, from the
/// journal, the launch records and the project configuration of an
/// orchestration worker's folder (whether its role starts fresh for each
/// task, [`crate::team_restore::idle_clear_worker`]), as the next start would
/// read them (§7.3). It changes nothing, and the daemon's stop set, a local
/// upgrade prompt and `daemon forecast` all ask it, so they agree. Blocking:
/// reads the project configuration.
pub fn forecast(
    read: &JournalRead,
    launches: &[LaunchRecord],
    attempt: &AttemptId,
    on: bool,
) -> ComesBack {
    if !on {
        return ComesBack::none(RestoreReason::AutoOff);
    }
    let mut records = launches.iter().filter(|r| r.attempt == *attempt);
    let record = match (records.next(), records.next()) {
        (None, _) => return ComesBack::none(RestoreReason::NoLaunchRecord),
        (Some(_), Some(_)) => return ComesBack::none(RestoreReason::AmbiguousRecord),
        (Some(record), None) => record,
    };
    // PRD #1790 Stage 4: a role comes back in its seat, which a record from
    // before it was kept does not name.
    if record.is_role() && record.tab_membership().is_none() {
        return ComesBack::none(RestoreReason::RoleSeatUnknown);
    }
    if record.cwd.is_none() {
        return ComesBack::none(if record.cwd_moved_from.is_some() {
            RestoreReason::FolderMoved
        } else {
            RestoreReason::FolderUnknown
        });
    }
    let session = crate::work_journal::latest_sessions(&read.lines).remove(attempt);
    let agent_type = record.restore_agent_type(session.map(|report| report.agent));
    let known = agent_type
        .as_ref()
        .filter(|agent| **agent != AgentType::None);
    let Some(agent) = known else {
        return ComesBack::none(RestoreReason::DefaultShell);
    };
    // Review N3/K1: the same check the plan makes.
    if crate::agent_registry::command_prompts(agent, record.command.as_deref()) {
        return ComesBack::none(RestoreReason::CommandPrompt);
    }
    if would_be_raised(record, this_deck_is_elevated()) {
        return ComesBack::none(RestoreReason::AutoElevated);
    }
    match crate::agent_registry::spec(agent).resume {
        Some(resume) => match session {
            None => ComesBack::none(RestoreReason::NoSessionId),
            // Issue #2495: as the plan and the list read it.
            Some(report) if !report.own && crate::agent_registry::needs_own_session(agent) => {
                ComesBack::none(RestoreReason::NoSessionId)
            }
            Some(report) if !resume.valid_session_id(report.session) => {
                ComesBack::none(RestoreReason::SessionIdInvalid)
            }
            Some(_) if record.pid.is_none() || record.pid_start.is_none() => {
                ComesBack::none(RestoreReason::OldProcessUnknown)
            }
            // PRD #1790 PR C: the agent running now was started outside the
            // deck's launcher, which a restore needs: what its card says.
            Some(_) if record.outside_launcher => ComesBack::none(RestoreReason::OutsideLauncher),
            // PRD #1790 Stage 4, decision 5: as the plan reads it.
            Some(_) if crate::team_restore::idle_clear_worker(&read.lines, record) => {
                ComesBack::start_over(RestoreReason::ClearWorker)
            }
            Some(_) => ComesBack::conversation(),
        },
        // Audit A4: nor is one started over on its own without it.
        None if record.pid.is_none() || record.pid_start.is_none() => {
            ComesBack::none(RestoreReason::OldProcessUnknown)
        }
        // Decision 5: an idle clear worker loses nothing by starting over,
        // whether or not its agent can be resumed.
        None if crate::team_restore::idle_clear_worker(&read.lines, record) => {
            ComesBack::start_over(RestoreReason::ClearWorker)
        }
        None => ComesBack::start_over(RestoreReason::AgentCannotResume),
    }
}

/// [`forecast_batch`], and what only the disk says (PR #2646 review G1): the
/// checks of the restore itself a running agent can already be seen to fail
/// ([`crate::agent_restore::forecast_refusals`]), its folder above all.
/// Blocking.
///
/// Audit A6: `staying` says which runs stay live through the restart and
/// which agents it stops; a conversation an agent of a run that stays keeps
/// is in use.
fn forecast_on_disk(
    basis: &ForecastBasis<'_>,
    store: &[RunFile],
    state_dir: Option<&Path>,
    attempts: &[AttemptId],
    staying: &crate::agent_restore::Staying<'_>,
) -> Vec<ComesBack> {
    let next = NextStart {
        store,
        stays_live: staying.live,
    };
    let mut forecasts = forecast_batch_planned(basis, Some(&next), attempts);
    let (Some(read), Some(launches), Some(state_dir)) = (basis.read, basis.launches, state_dir)
    else {
        return forecasts;
    };
    let back: Vec<(usize, &AttemptId)> = forecasts
        .iter()
        .zip(attempts)
        .enumerate()
        .filter(|(_, (forecast, _))| forecast.kind != crate::interrupted_work::ComesBackKind::None)
        .map(|(at, (_, attempt))| (at, attempt))
        .collect();
    let refused =
        crate::agent_restore::forecast_refusals(state_dir, read, &launches.records, &back, staying);
    for (at, reason) in refused {
        forecasts[at] = ComesBack::none(reason);
    }
    forecasts
}

/// Everything a forecast reads, as the next start would read it.
pub struct ForecastBasis<'a> {
    /// The journal, `None` when it could not be read.
    pub read: Option<&'a JournalRead>,
    /// The launch records, `None` when they could not be read.
    pub launches: Option<&'a LaunchRead>,
    pub switch: Switch,
    /// [`StoreRead::complete`].
    pub store_complete: bool,
    /// Whether the kept reports could be listed completely, which the plan
    /// needs too ([`crate::retained_store::kept_reports_in`]).
    pub reports_complete: bool,
}

impl ForecastBasis<'_> {
    /// Why the next start would bring none of them back on its own whatever
    /// each agent is: switched off or held, or a read it would refuse to plan
    /// from (review R3 / audit A6).
    fn blocker(&self) -> Option<RestoreReason> {
        match self.switch {
            Switch::Off => return Some(RestoreReason::AutoOff),
            Switch::ConfigUnreadable => return Some(RestoreReason::AutoConfigUnreadable),
            Switch::On => {}
        }
        if !self.store_complete {
            return Some(RestoreReason::AutoStoreUnreadable);
        }
        let journal_incomplete = self
            .read
            .is_none_or(|read| crate::work_tracking::launch_read_incomplete(&read.stats));
        let launches_incomplete = self
            .launches
            .is_none_or(|read| read.truncated || read.skipped > 0);
        (journal_incomplete || launches_incomplete || !self.reports_complete)
            .then_some(RestoreReason::IncompleteRead)
    }
}

/// What a restart would do to each of the running agents `attempts`, as the
/// plan the next start makes would treat them (review R3 / audit A6): every
/// one not coming back when that start would not plan at all, and, when more
/// would come back than the start brings back at once
/// ([`MAX_AUTO_RESTORE`]), every one of those not coming back, since which
/// of them would is not known now.
///
/// Counts only among `attempts`, as if no other interrupted run waited for
/// the next start; [`forecast_batch_planned`] counts those runs' agents too.
pub fn forecast_batch(basis: &ForecastBasis<'_>, attempts: &[AttemptId]) -> Vec<ComesBack> {
    forecast_batch_planned(basis, None, attempts)
}

/// What the next start would read beside the journal and the launch
/// records, to plan from the interrupted runs other than the ones being
/// forecast ([`forecast_batch_planned`]).
pub struct NextStart<'a> {
    /// The automatic restore's run files, as [`read_store`] read them.
    pub store: &'a [RunFile],
    /// Whether a run stays live through the restart, so the next start does
    /// not plan from it.
    pub stays_live: &'a dyn Fn(&str) -> bool,
}

/// [`forecast_batch`], whose limit also counts what the next start would
/// count beside `attempts` (PR #2646, fix where found): the agents of every
/// other interrupted run that start would plan from (`next`; [`choose_runs`]),
/// and the agents it would carry from a stopped run
/// ([`carried_by_next_start`]), by the same [`takes_plan_slot`] rule. The runs of `attempts` are counted
/// by `attempts`, which its callers pass whole: every live agent of the runs
/// they forecast.
pub fn forecast_batch_planned(
    basis: &ForecastBasis<'_>,
    next: Option<&NextStart<'_>>,
    attempts: &[AttemptId],
) -> Vec<ComesBack> {
    let forecast_runs: HashSet<&str> = attempts.iter().map(AttemptId::run).collect();
    // The runs the next start decides about and plans from, as `plan` chooses
    // them ([`choose_runs`]).
    let choice = match (next, basis.read) {
        (Some(next), Some(read)) => {
            let mut newest: HashMap<&str, u64> = HashMap::new();
            for line in &read.lines {
                let at = newest.entry(line.run.as_str()).or_default();
                *at = (*at).max(line.ts_ms);
            }
            // The next start runs under a new run id, and the runs being
            // forecast have stopped by then.
            let stays_live = |run: &str| !forecast_runs.contains(run) && (next.stays_live)(run);
            Some((
                choose_runs(&newest, next.store, "", &stays_live),
                next.store,
            ))
        }
        _ => None,
    };
    // Audit B3: whether that start holds its automatic restore, by the
    // planner's own decision ([`hold_reason`]), so a run that crashed during
    // its restore holds the forecast as it holds the start. The runs being
    // forecast are left out of the files it reads, as `plan` leaves out its
    // own: the stop this forecast is for records each one stopped.
    if let Some((choice, store)) = &choice {
        let files: HashMap<&str, &RunFile> = store
            .iter()
            .filter(|f| !forecast_runs.contains(f.run.as_str()))
            .map(|f| (f.run.as_str(), f))
            .collect();
        let undecided: Vec<&str> = choice.undecided.iter().map(|(run, _)| *run).collect();
        if let Some((_, _, reason)) =
            hold_reason(&files, basis.store_complete, &undecided, basis.switch)
        {
            return attempts.iter().map(|_| ComesBack::none(reason)).collect();
        }
    }
    if let Some(reason) = basis.blocker() {
        return attempts.iter().map(|_| ComesBack::none(reason)).collect();
    }
    let (Some(read), Some(launches)) = (basis.read, basis.launches) else {
        return attempts
            .iter()
            .map(|_| ComesBack::none(RestoreReason::IncompleteRead))
            .collect();
    };
    // Review N3: and by the verdicts the next start would derive, with no
    // run live.
    let listed = crate::interrupted_work::derive(read, launches, |_| false, &[]);
    let verdicts: HashMap<&AttemptId, &crate::interrupted_work::ItemAgent> = listed
        .items
        .iter()
        .flat_map(|item| item.agents.iter().map(|agent| (&agent.attempt, agent)))
        .collect();
    // Issue #2951: the idle instances that start leaves stopped, by the run
    // files it will read.
    let idle = next.map_or_else(HashSet::new, |next| idle_attempts(next.store, &read.lines));
    let mut forecasts: Vec<ComesBack> = attempts
        .iter()
        .map(|attempt| {
            if idle.contains(attempt.as_str()) {
                return ComesBack::none(RestoreReason::IdleInstance);
            }
            let forecast = forecast(read, &launches.records, attempt, true);
            match verdicts.get(attempt) {
                Some(agent)
                    if automatic_action(agent.restore, agent.agent_type.as_ref()).is_none()
                        && forecast.kind != crate::interrupted_work::ComesBackKind::None =>
                {
                    ComesBack::none(agent.restore.reason().unwrap_or(RestoreReason::Unknown))
                }
                _ => forecast,
            }
        })
        .collect();
    let back = |kind| {
        matches!(
            kind,
            crate::interrupted_work::ComesBackKind::Conversation
                | crate::interrupted_work::ComesBackKind::StartOver
        )
    };
    // The limit counts what the plan counts: an agent the plan takes a slot
    // for but whose restore then refuses (an unknown old process, which the
    // plan does not read) still pushes later ones past the limit. One started
    // outside the launcher takes none: the plan leaves it out.
    let given = forecasts
        .iter()
        .zip(attempts)
        .filter(|(forecast, attempt)| {
            back(forecast.kind)
                || (!idle.contains(attempt.as_str())
                    && verdicts
                        .get(attempt)
                        .is_some_and(|agent| takes_plan_slot(agent, &launches.records)))
        })
        .count();
    // PR #2660 audit: and the agents a stopped run left unstarted, which the
    // next start brings back in its place and counts in the same limit.
    let others = choice.as_ref().map_or(0, |(choice, store)| {
        let stays_live = |run: &str| {
            !forecast_runs.contains(run) && next.is_some_and(|next| (next.stays_live)(run))
        };
        let carried = carried_by_next_start(store, &forecast_runs, &stays_live);
        listed
            .items
            .iter()
            .flat_map(|item| item.agents.iter())
            .filter(|agent| {
                let run = agent.attempt.run();
                !forecast_runs.contains(run)
                    && (choice.candidates.contains(run) || carried.contains(agent.attempt.as_str()))
                    && !idle.contains(agent.attempt.as_str())
                    && takes_plan_slot(agent, &launches.records)
            })
            .count()
    });
    let slots = given + others;
    if slots > MAX_AUTO_RESTORE {
        for one in forecasts.iter_mut().filter(|f| back(f.kind)) {
            *one = ComesBack::none(RestoreReason::AutoTooMany);
        }
    }
    forecasts
}

/// The attempts the next start would bring back in a stopped run's place, as
/// `plan` carries them ([`RunFile::unstarted`]), for the forecast to count:
/// the `unstarted` attempts of every stopped run no start took over yet and
/// that does not stay live, and every attempt claimed by a run being
/// forecast (`forecast_runs`) whose restore is still running, since its stop
/// leaves the ones not begun to the next start. It counts more than `plan`
/// carries where the forecast cannot tell (a claimed attempt already
/// started, a run from before this boot, past [`MAX_DECIDED_RUNS`]), so the
/// limit errs toward an agent not coming back rather than being promised.
fn carried_by_next_start<'s>(
    store: &'s [RunFile],
    forecast_runs: &HashSet<&str>,
    stays_live: &dyn Fn(&str) -> bool,
) -> HashSet<&'s str> {
    let carried_over: HashSet<&str> = store
        .iter()
        .flat_map(|f| f.carried_from.iter().map(String::as_str))
        .collect();
    let mut carried = HashSet::new();
    for f in store {
        if forecast_runs.contains(f.run.as_str()) {
            if f.phase == AutoRestorePhase::Running {
                carried.extend(f.claimed.iter().map(String::as_str));
            }
        } else if f.stopped.is_some()
            && !stays_live(&f.run)
            && !carried_over.contains(f.run.as_str())
        {
            carried.extend(f.unstarted.iter().map(String::as_str));
        }
    }
    carried
}

/// Whether the plan counts `agent` toward [`MAX_AUTO_RESTORE`]: the checks
/// the planning loop makes before its `count += 1`, for a run it would plan
/// from a complete read.
fn takes_plan_slot(agent: &crate::interrupted_work::ItemAgent, launches: &[LaunchRecord]) -> bool {
    if automatic_action(agent.restore, agent.agent_type.as_ref()).is_none() {
        return false;
    }
    let Some(record) = launches.iter().find(|r| r.attempt == agent.attempt) else {
        return false;
    };
    left_out_of_plan(agent, record).is_none()
}

/// Why the plan leaves out `agent`, whose launch record is `record`, once it
/// would otherwise restore it, or `None`:
/// - review N3/K1: its command gives it a task, the same check the forecast
///   makes;
/// - PRD #2828: it would run as administrator and did not
///   ([`would_be_raised`]);
/// - PRD #1790 PR C (decisions S4, D3): it was started outside the deck's
///   launcher, so its recorded command would run past the shim and start it
///   blank rather than in its conversation. It stays listed, as its card and
///   the forecast say. Only for a resume, as the forecast reads it: an agent
///   started over has no conversation the launcher could have kept, and the
///   shim marks no launch of one, so the bit on its record is a previous
///   launch's in the same pane (journal/restore/156).
fn left_out_of_plan(
    agent: &crate::interrupted_work::ItemAgent,
    record: &LaunchRecord,
) -> Option<RestoreReason> {
    if agent.agent_type.as_ref().is_some_and(|agent_type| {
        crate::agent_registry::command_prompts(agent_type, record.command.as_deref())
    }) {
        return Some(RestoreReason::CommandPrompt);
    }
    if would_be_raised(record, this_deck_is_elevated()) {
        return Some(RestoreReason::AutoElevated);
    }
    (record.outside_launcher && agent.restore == crate::interrupted_work::RestoreVerdict::Resume)
        .then_some(RestoreReason::OutsideLauncher)
}

/// Whether a deck that is `elevated` would bring the agent of `record` back with
/// rights it is not known to have had: the two decks of one user share their
/// records, and a deck started over ssh by an administrator is an elevated one.
/// The other way round an agent comes back with fewer rights, which takes
/// nothing from anybody.
fn would_be_raised(record: &LaunchRecord, elevated: Option<bool>) -> bool {
    elevated == Some(true) && record.elevated != Some(true)
}

/// [`crate::launch_records::deck_is_elevated`]. A forecast takes the next deck to
/// run as this one does. Unit tests plan from records that name no deck, and
/// run elevated on the build machines.
fn this_deck_is_elevated() -> Option<bool> {
    if cfg!(test) {
        return None;
    }
    crate::launch_records::deck_is_elevated()
}

/// The daemon's forecast for each of its agents, by agent id. Blocking.
///
/// `decided` is the launch decision the daemon holds for each running agent
/// ([`crate::work_tracking::WorkTracker::launch_decisions`]), which its
/// launch record should carry. It can only add a warning the record lacks,
/// so a warning whose rewrite failed is still what the forecast says; it
/// never clears one the record shows. The caller takes `decided` before this
/// reads the records, so a held clear can be older than a warning a newer
/// launch in the same PTY has since written. A clear whose rewrite failed
/// leaves the record's warning in force here until a later decision
/// rewrites it, which is what a restore reading that record would do too.
pub fn forecast_agents(
    journal: &crate::work_journal::WorkJournal,
    ids: &[String],
    decided: &HashMap<String, bool>,
) -> HashMap<String, ComesBack> {
    journal.flush();
    let read = journal.read().ok();
    let state_dir = journal.state_dir();
    let mut launches = state_dir.and_then(|dir| crate::launch_records::read_to_restore(dir).ok());
    if let Some(launches) = launches.as_mut() {
        for (id, outside) in decided {
            let Some(attempt) = id.parse().ok().and_then(|agent| journal.attempt_id(agent)) else {
                continue;
            };
            for record in launches.records.iter_mut().filter(|r| r.attempt == attempt) {
                record.outside_launcher |= *outside;
            }
        }
    }
    let store = state_dir.map(read_store);
    let store_complete = store.as_ref().is_some_and(|store| store.complete);
    let basis = ForecastBasis {
        read: read.as_ref(),
        launches: launches.as_ref(),
        switch: switch(),
        store_complete,
        reports_complete: state_dir
            .is_some_and(|dir| !crate::retained_store::kept_reports_in(dir).incomplete),
    };
    let known: Vec<(String, AttemptId)> = ids
        .iter()
        .filter_map(|id| Some((id.clone(), journal.attempt_id(id.parse().ok()?)?)))
        .collect();
    let attempts: Vec<AttemptId> = known.iter().map(|(_, attempt)| attempt.clone()).collect();
    known
        .into_iter()
        .map(|(id, _)| id)
        .zip(forecast_stop(
            &basis,
            store.as_ref().map_or(&[], |store| store.files.as_slice()),
            state_dir,
            journal.run(),
            &|run| journal.run_is_live(run),
            &attempts,
        ))
        .collect()
}

/// The forecast for `stopping`, the attempts of the agents a stop of this
/// daemon's run `own_run` ends. Audit A6: another live run keeps its agents.
/// Audit N3: only `stopping` is left out as going; an attempt of `own_run`
/// that already ended keeps the conversation it holds until its launch is
/// proven gone, as it does for the next restore. Re-check B3: so does one of
/// `stopping` whose end is already in the read, since the caller took its
/// ids before the read and the agent may have ended in between.
fn forecast_stop(
    basis: &ForecastBasis<'_>,
    store: &[RunFile],
    state_dir: Option<&Path>,
    own_run: &str,
    run_is_live: &dyn Fn(&str) -> bool,
    stopping: &[AttemptId],
) -> Vec<ComesBack> {
    let ended: HashSet<&AttemptId> = basis
        .read
        .map(|read| {
            read.lines
                .iter()
                .filter_map(|line| match &line.event {
                    Event::AttemptEnded { attempt, .. } => Some(attempt),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    forecast_on_disk(
        basis,
        store,
        state_dir,
        stopping,
        &crate::agent_restore::Staying {
            live: &|run| run != own_run && run_is_live(run),
            going: &|attempt| stopping.contains(attempt) && !ended.contains(attempt),
        },
    )
}

/// The registry's forecast for agents `ids`; empty for a daemon with no
/// work journal. Blocking.
pub fn forecast_registry(
    registry: &AgentPtyRegistry,
    ids: &[String],
) -> HashMap<String, ComesBack> {
    match registry.work().journal().cloned() {
        Some(journal) => forecast_agents(&journal, ids, &registry.work().launch_decisions(ids)),
        None => HashMap::new(),
    }
}

/// The agent ids of `ids` that would not come back with their
/// conversations after a restart (decision D5): the ones a stop still
/// refuses for. Blocking.
pub fn not_coming_back(registry: &AgentPtyRegistry, ids: &[String]) -> Vec<String> {
    not_coming_back_forecast(registry, ids).0
}

/// [`not_coming_back`]'s ids, each with the forecast that kept it in, in the
/// same order (`None` where there is none), so a refusal can say what would
/// become of each (PRD #1790 review R10). Without a journal, every id, and no
/// forecast at all. Blocking.
pub fn not_coming_back_forecast(
    registry: &AgentPtyRegistry,
    ids: &[String],
) -> (Vec<String>, Vec<Option<ComesBack>>) {
    let Some(journal) = registry.work().journal().cloned() else {
        return (ids.to_vec(), Vec::new());
    };
    let forecasts = forecast_agents(&journal, ids, &registry.work().launch_decisions(ids));
    ids.iter()
        .filter(|id| !forecasts.get(*id).is_some_and(ComesBack::loses_nothing))
        .map(|id| (id.clone(), forecasts.get(id).copied()))
        .unzip()
}

/// The agent ids of `ids` that, by this build's forecast over the local
/// state directory, would not come back with their conversations after a
/// restart (decision D5): the ones a local `daemon stop` still refuses for.
/// Every id when the forecast cannot be read. Blocking.
pub fn not_coming_back_local(state_dir: &Path, ids: &[String]) -> Vec<String> {
    not_coming_back_in(local_forecast(state_dir).ok().as_ref(), ids)
}

/// [`not_coming_back_local`] over a forecast already read; `None` (it could
/// not be read) holds every agent.
pub fn not_coming_back_in(forecast: Option<&LocalForecast>, ids: &[String]) -> Vec<String> {
    let Some(forecast) = forecast else {
        return ids.to_vec();
    };
    ids.iter()
        .filter(|id| {
            !forecast
                .agents
                .iter()
                .any(|agent| agent.id == **id && agent.comes_back.loses_nothing())
        })
        .cloned()
        .collect()
}

/// The restart forecast to show for `agents`: the installed build's entry
/// where it names the agent, since that build restores them, else what the
/// running daemon said (review R11).
pub fn prefer_installed(
    agents: &mut [crate::daemon_protocol::RestartAgent],
    installed: Option<&LocalForecast>,
) {
    let Some(installed) = installed else {
        return;
    };
    for agent in agents {
        if let Some(named) = installed.agents.iter().find(|a| a.id == agent.id) {
            agent.comes_back = Some(named.comes_back);
        }
    }
}

/// One running agent in `daemon forecast --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalForecastAgent {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub comes_back: ComesBack,
}

/// `daemon forecast --json`: this build's forecast over the local state
/// directory, for the agents of the runs that are live now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalForecast {
    pub enabled: bool,
    pub agents: Vec<LocalForecastAgent>,
}

/// [`LocalForecast`] over `state_dir`. Blocking.
pub fn local_forecast(state_dir: &Path) -> std::io::Result<LocalForecast> {
    let switch = switch();
    let read = crate::work_journal::read_journal(state_dir)?;
    let launches = crate::launch_records::read_to_restore(state_dir).ok();
    let mut ended: HashSet<&AttemptId> = HashSet::new();
    let mut started: Vec<(&AttemptId, u64)> = Vec::new();
    for line in &read.lines {
        match &line.event {
            Event::AttemptStarted { attempt, agent, .. } => started.push((attempt, *agent)),
            Event::AttemptEnded { attempt, .. } => {
                ended.insert(attempt);
            }
            _ => {}
        }
    }
    let mut live_runs: HashMap<&str, bool> = HashMap::new();
    let mut running: Vec<(&AttemptId, u64)> = Vec::new();
    let mut seen = HashSet::new();
    for (attempt, agent) in started {
        if ended.contains(attempt) || !seen.insert(attempt) {
            continue;
        }
        let live = *live_runs
            .entry(attempt.run())
            .or_insert_with(|| crate::work_journal::run_is_live_in(state_dir, attempt.run()));
        if live {
            running.push((attempt, agent));
        }
    }
    let store = read_store(state_dir);
    let basis = ForecastBasis {
        read: Some(&read),
        launches: launches.as_ref(),
        switch,
        store_complete: store.complete,
        reports_complete: !crate::retained_store::kept_reports_in(state_dir).incomplete,
    };
    let attempts: Vec<AttemptId> = running.iter().map(|(a, _)| (*a).clone()).collect();
    // Which daemon stops is not known here, so every running agent counts
    // as stopping, as before audit A6.
    let forecasts = forecast_on_disk(
        &basis,
        &store.files,
        Some(state_dir),
        &attempts,
        &crate::agent_restore::Staying {
            live: &|_| false,
            going: &|_| true,
        },
    );
    let records: &[LaunchRecord] = launches.as_ref().map_or(&[], |l| l.records.as_slice());
    let agents = running
        .iter()
        .zip(forecasts)
        .map(|((attempt, agent), comes_back)| LocalForecastAgent {
            id: agent.to_string(),
            label: records
                .iter()
                .find(|r| r.attempt == **attempt)
                .and_then(|r| r.name.clone()),
            comes_back,
        })
        .collect();
    Ok(LocalForecast {
        enabled: switch == Switch::On,
        agents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use spec::spec;

    fn status_in(phase: AutoRestorePhase, claimed: &[&str], handled: &[&str]) -> AutoRestoreStatus {
        AutoRestoreStatus {
            process: "p".into(),
            phase,
            claimed: claimed.iter().map(|a| a.to_string()).collect(),
            outcomes: handled
                .iter()
                .map(|a| AutoRestoreOutcome {
                    attempt: a.to_string(),
                    name: None,
                    outcome: AutoRestoreOutcomeKind::NotRestored,
                    reason: None,
                    message: None,
                    successor_agent: None,
                    saved_task_held: false,
                })
                .collect(),
            starting: Vec::new(),
            held: None,
            reason: None,
            decided_runs: None,
            dismissed: false,
        }
    }

    /// PRD #2828: a deck that runs as administrator brings back by itself what ran
    /// as administrator, and says why it leaves the others. An ordinary one
    /// brings back both.
    #[test]
    fn only_an_agent_that_ran_as_administrator_comes_back_as_one() {
        let record = |elevated: Option<bool>| -> LaunchRecord {
            let mut record = serde_json::json!({
                "v": crate::launch_records::SCHEMA_VERSION,
                "work": "w-abcdefgh-0000000000000001",
                "attempt": "r-raised/1",
                "command": "claude", "shell": null, "agent_type": null,
                "cwd": "/w", "name": null, "role": null,
                "orchestration": null, "orchestration_id": null, "ts_ms": 1,
            });
            if let Some(elevated) = elevated {
                record["elevated"] = elevated.into();
            }
            serde_json::from_value(record).unwrap()
        };
        for (elevated, raised) in [(Some(true), false), (Some(false), true), (None, true)] {
            let record = record(elevated);
            assert_eq!(would_be_raised(&record, Some(true)), raised, "{elevated:?}");
            assert!(!would_be_raised(&record, Some(false)), "{elevated:?}");
            assert!(!would_be_raised(&record, None), "{elevated:?}");
        }
    }

    /// Scenario: issue #2780. While the restart's restore plans, any item may
    /// be brought back; while it runs, the agents it claimed and has not
    /// handled yet are, and a directory holding one of their folders is
    /// held; once it settled, held or was switched off, and in a daemon that
    /// never started one, none is.
    #[spec("journal/restore/287")]
    #[test]
    fn journal_restore_287_what_the_restart_restore_is_still_bringing_back() {
        let these = |attempts: &[&str]| BringingBack::These {
            attempts: attempts.iter().map(|a| a.to_string()).collect(),
            folders: Vec::new(),
        };
        assert_eq!(bringing_back(None), these(&[]));
        assert_eq!(
            bringing_back(Some(&status_in(AutoRestorePhase::Planning, &[], &[]))),
            BringingBack::Unknown
        );
        assert_eq!(
            bringing_back(Some(&status_in(
                AutoRestorePhase::Running,
                &["r/1", "r/2", "r/3"],
                &["r/2"]
            ))),
            these(&["r/1", "r/3"])
        );
        // PR #2785 review: the folders of the pending attempts, for a
        // reclaim of a worktree that holds one, whichever item it is of.
        let auto = AutoRestore::default();
        auto.set_status_for_test(
            status_in(AutoRestorePhase::Running, &["r/1", "r/2"], &["r/2"]),
            vec![
                ("r/1".into(), PathBuf::from("/w/a/sub")),
                ("r/2".into(), PathBuf::from("/w/b")),
            ],
        );
        let pending = auto.still_bringing_back();
        assert!(pending.holds_folder(Path::new("/w/a"), None));
        assert!(pending.holds_folder(Path::new("/w/a/sub"), None));
        assert!(!pending.holds_folder(Path::new("/w/a/sub/deeper"), None));
        assert!(
            !pending.holds_folder(Path::new("/w/b"), None),
            "handled already"
        );
        assert!(!pending.holds_folder(Path::new("/w/ab"), None));
        assert!(BringingBack::Unknown.holds_folder(Path::new("/anything"), None));
        // The directories a folder is reached through: itself and each
        // ancestor, canonical.
        #[cfg(unix)]
        {
            let tmp = crate::test_temp::tempdir().unwrap();
            let base = std::fs::canonicalize(tmp.path()).unwrap();
            std::fs::create_dir_all(base.join("tree/sub")).unwrap();
            std::fs::create_dir(base.join("out")).unwrap();
            std::os::unix::fs::symlink(base.join("out"), base.join("tree/link")).unwrap();
            let through = reached_through(&base.join("tree/link"));
            assert!(through.contains(&base.join("out")), "{through:?}");
            assert!(through.contains(&base.join("tree")), "{through:?}");
            assert!(!through.contains(&base.join("tree/sub")), "{through:?}");
            // Two spellings of one directory match by identity: a worktree
            // whose path a pending folder's does not start with, but which is
            // the same directory as one of that folder's ancestors.
            use std::os::unix::fs::MetadataExt;
            let id = |p: &Path| {
                let meta = std::fs::metadata(p).unwrap();
                Some((meta.dev(), meta.ino()))
            };
            let auto = AutoRestore::default();
            auto.set_status_for_test(
                status_in(AutoRestorePhase::Running, &["r/1"], &[]),
                vec![("r/1".into(), base.join("tree/sub"))],
            );
            let pending = auto.still_bringing_back();
            let elsewhere = Path::new("/another/spelling/of/tree");
            assert!(pending.holds_folder(elsewhere, id(&base.join("tree"))));
            assert!(!pending.holds_folder(elsewhere, id(&base.join("out"))));
            assert!(!pending.holds_folder(elsewhere, None));
        }
        for phase in [
            AutoRestorePhase::Settled,
            AutoRestorePhase::Held,
            AutoRestorePhase::Off,
        ] {
            assert_eq!(
                bringing_back(Some(&status_in(phase, &["r/1"], &[]))),
                these(&[]),
                "{phase:?}"
            );
        }
        // A start whose switch was not on brings nothing back, so while it
        // plans it holds nothing (a person's dismissal or reclaim right after
        // a start with automatic restore off was refused `being-restored`);
        // one whose switch is on holds everything until its plan is known.
        for (switch, planning) in [
            (Switch::On, BringingBack::Unknown),
            (Switch::Off, these(&[])),
            (Switch::ConfigUnreadable, these(&[])),
        ] {
            let auto = AutoRestore::default();
            auto.set_status_for_test(status_in(AutoRestorePhase::Planning, &[], &[]), Vec::new());
            auto.set_switch_for_test(switch);
            assert_eq!(auto.still_bringing_back(), planning, "{switch:?}");
        }
    }

    fn file(phase: AutoRestorePhase) -> RunFile {
        RunFile {
            v: 1,
            run: "r".into(),
            boot: None,
            phase,
            decided_runs: Vec::new(),
            claimed: vec!["r/1".into()],
            started: 1,
            started_ms: 0,
            settled_ms: None,
            stable: false,
            held: None,
            stopped: None,
            adopted_through_ms: None,
            unstarted: Vec::new(),
            carried_from: Vec::new(),
            idle: Vec::new(),
        }
    }

    /// Review R9: a run's own boot id decides when both are known; otherwise
    /// its newest journal line is compared with this boot's time, and an
    /// unknown boot time counts as a reboot.
    #[test]
    fn a_run_is_from_before_the_boot_by_id_else_by_time_else_assumed() {
        assert!(from_before_boot(Some("a"), Some("b"), 5, Some(1)));
        assert!(!from_before_boot(Some("a"), Some("a"), 0, Some(10)));
        assert!(from_before_boot(None, Some("b"), 5, Some(10)));
        assert!(!from_before_boot(None, Some("b"), 15, Some(10)));
        assert!(!from_before_boot(Some("a"), None, 15, Some(10)));
        assert!(from_before_boot(None, None, 15, None));
        assert!(from_before_boot(Some("a"), None, 15, None));
    }

    #[test]
    fn a_run_that_brought_agents_back_and_died_unstable_trips_the_guard() {
        for phase in [
            AutoRestorePhase::Planning,
            AutoRestorePhase::Running,
            AutoRestorePhase::Settled,
        ] {
            assert!(file(phase).tripped(), "{phase:?}");
        }
        for phase in [AutoRestorePhase::Held, AutoRestorePhase::Off] {
            assert!(!file(phase).tripped(), "{phase:?}");
        }
        let mut stable = file(AutoRestorePhase::Settled);
        stable.stable = true;
        assert!(!stable.tripped());
        let mut stopped = file(AutoRestorePhase::Settled);
        stopped.stopped = Some(Stopped {
            how: "stop".into(),
            ms: 1,
        });
        assert!(!stopped.tripped());
        let mut nothing = file(AutoRestorePhase::Settled);
        nothing.started = 0;
        assert!(!nothing.tripped(), "a run that brought nothing back");
    }

    #[test]
    fn only_a_resume_or_a_type_without_resume_comes_back_on_its_own() {
        let claude = Some(&AgentType::ClaudeCode);
        assert_eq!(automatic_action(RestoreVerdict::Resume, claude), Some(true));
        let cannot = RestoreVerdict::StartOver {
            reason: RestoreReason::AgentCannotResume,
        };
        assert_eq!(automatic_action(cannot, Some(&AgentType::None)), None);
        assert_eq!(automatic_action(cannot, None), None);
        for reason in [
            RestoreReason::NotResumed,
            RestoreReason::NoSessionId,
            RestoreReason::OldProcessUnknown,
            RestoreReason::DefaultShell,
        ] {
            assert_eq!(
                automatic_action(RestoreVerdict::StartOver { reason }, claude),
                None,
                "{reason:?}"
            );
        }
        // A type the registry has no resume for is started over.
        let _cannot_resume =
            crate::agent_registry::without_resume_for_test::stand_in(AgentType::OpenCode);
        assert_eq!(
            automatic_action(cannot, Some(&AgentType::OpenCode)),
            Some(false)
        );
    }

    #[test]
    fn the_store_round_trips_a_run_file_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path(), true).unwrap();
        write_run_file(&store, &file(AutoRestorePhase::Running)).unwrap();
        let read = read_store(dir.path());
        assert!(read.complete);
        assert_eq!(read.files.len(), 1);
        assert_eq!(read.files[0].phase, AutoRestorePhase::Running);
        let path = dir.path().join(STORE_DIR);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path.join(file_name("r"))).unwrap()).unwrap();
        assert!(value["stopped"].is_null(), "{value}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
            let mode = std::fs::metadata(path.join(file_name("r")))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0);
        }
        // No temporary file is left behind.
        let names: Vec<String> = std::fs::read_dir(&path)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![file_name("r")]);
    }

    #[test]
    fn a_missing_store_reads_complete_and_empty() {
        let dir = tempfile::tempdir().unwrap();
        let read = read_store(dir.path());
        assert!(read.complete);
        assert!(read.files.is_empty());
    }

    /// A run that brought agents back and died before it was stable.
    fn tripped_run(run: &str) -> RunFile {
        RunFile {
            run: run.into(),
            ..file(AutoRestorePhase::Settled)
        }
    }

    fn write_raw(dir: &Path, name: &str, body: &[u8]) {
        let path = dir.join(STORE_DIR);
        std::fs::create_dir_all(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::write(path.join(name), body).unwrap();
    }

    /// Audit A7: corrupting the run file of the run that crashed after
    /// bringing agents back must not let the next start bring them back
    /// again. The read says it is incomplete, and a start with a run to
    /// decide holds.
    #[test]
    fn a_corrupt_run_file_holds_instead_of_losing_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path(), true).unwrap();
        write_run_file(&store, &tripped_run("dead")).unwrap();
        // Intact, the guard trips.
        let read = read_store(dir.path());
        let files: HashMap<&str, &RunFile> =
            read.files.iter().map(|f| (f.run.as_str(), f)).collect();
        assert_eq!(
            hold_reason(&files, read.complete, &["dead"], Switch::On).map(|h| h.0),
            Some(AUTO_RESTORE_HELD_CRASH)
        );
        // Corrupted, it is not silently gone: the read is incomplete and the
        // start holds.
        write_raw(dir.path(), &file_name("dead"), b"{ not json");
        let read = read_store(dir.path());
        assert!(!read.complete, "a run file that does not parse");
        assert!(read.files.is_empty());
        let files: HashMap<&str, &RunFile> =
            read.files.iter().map(|f| (f.run.as_str(), f)).collect();
        assert_eq!(
            hold_reason(&files, read.complete, &["dead"], Switch::On),
            Some((
                AUTO_RESTORE_HELD_STORE,
                String::new(),
                RestoreReason::AutoStoreUnreadable
            ))
        );
        // With nothing to decide, nothing is held.
        assert_eq!(hold_reason(&files, read.complete, &[], Switch::On), None);
    }

    /// Audit A7: a run file is read only under its own run's name. A crafted
    /// `run-extra.json` cannot stand in for the crashed run (`stable: true`)
    /// nor decide other runs.
    #[test]
    fn a_run_file_under_another_name_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path(), true).unwrap();
        write_run_file(&store, &tripped_run("dead")).unwrap();
        let mut crafted = tripped_run("dead");
        crafted.stable = true;
        crafted.decided_runs = vec!["victim".into()];
        write_raw(
            dir.path(),
            "run-extra.json",
            &serde_json::to_vec(&crafted).unwrap(),
        );
        let read = read_store(dir.path());
        assert!(!read.complete, "an unbound run file");
        assert_eq!(read.files.len(), 1);
        assert_eq!(read.files[0].run, "dead");
        assert!(!read.files[0].stable, "the crafted copy did not replace it");
        assert!(read.files[0].decided_runs.is_empty());
    }

    /// Audit A7: another schema version, a run id the deck never writes, and
    /// lists past their bounds are refused.
    #[test]
    fn invalid_run_files_are_refused() {
        let cases: Vec<(&str, RunFile)> = vec![
            (
                "schema",
                RunFile {
                    v: 2,
                    ..tripped_run("a")
                },
            ),
            (
                "decided",
                RunFile {
                    decided_runs: (0..=MAX_DECIDED_RUNS).map(|i| format!("r{i}")).collect(),
                    ..tripped_run("a")
                },
            ),
            (
                "claimed",
                RunFile {
                    claimed: (0..=MAX_AUTO_RESTORE).map(|i| format!("a/{i}")).collect(),
                    ..tripped_run("a")
                },
            ),
            (
                "decided id",
                RunFile {
                    decided_runs: vec!["../x".into()],
                    ..tripped_run("a")
                },
            ),
        ];
        for (what, run) in cases {
            let dir = tempfile::tempdir().unwrap();
            write_raw(
                dir.path(),
                &file_name("a"),
                &serde_json::to_vec(&run).unwrap(),
            );
            let read = read_store(dir.path());
            assert!(!read.complete, "{what}");
            assert!(read.files.is_empty(), "{what}");
        }
        // A run id the deck never writes cannot name a file the reader
        // accepts: a body naming it under any name is unbound.
        let dir = tempfile::tempdir().unwrap();
        write_raw(
            dir.path(),
            "run-a.json",
            &serde_json::to_vec(&tripped_run("a b")).unwrap(),
        );
        assert!(!read_store(dir.path()).complete, "an invalid run id");
    }

    /// Audit A7: the read is bounded in entries and stops there, incomplete.
    #[test]
    fn a_store_past_its_entry_bound_is_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..=MAX_STORE_ENTRIES {
            write_raw(dir.path(), &format!("other-{i}"), b"");
        }
        let read = read_store(dir.path());
        assert!(!read.complete);
    }

    /// Audit A8: a FIFO waiting at the temporary name is refused at once,
    /// never opened for writing (which would block with no reader); and a
    /// FIFO at the predictable name an earlier build used is never reached,
    /// since every write goes through a fresh random name. Neither can block
    /// this test: each write runs on a thread the test waits for with a
    /// bound, and a writer still blocked is released by opening its FIFO for
    /// reading.
    #[cfg(unix)]
    #[test]
    fn a_fifo_at_the_temporary_name_cannot_block_the_write() {
        use std::sync::mpsc;
        fn fifo(path: &Path) {
            let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: a valid NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        }
        fn bounded(
            run: impl FnOnce() -> std::io::Result<()> + Send + 'static,
            release: PathBuf,
        ) -> std::io::Result<()> {
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(run());
            });
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(result) => result,
                Err(_) => {
                    // Let the blocked writer go before failing.
                    let _ = std::fs::OpenOptions::new()
                        .read(true)
                        .custom_flags_nonblock()
                        .open(&release);
                    panic!("the run file's write blocked on a FIFO");
                }
            }
        }
        trait NonBlock {
            fn custom_flags_nonblock(&mut self) -> &mut Self;
        }
        impl NonBlock for std::fs::OpenOptions {
            fn custom_flags_nonblock(&mut self) -> &mut Self {
                use std::os::unix::fs::OpenOptionsExt as _;
                self.custom_flags(libc::O_NONBLOCK)
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(open_store(dir.path(), true).unwrap());
        let path = dir.path().join(STORE_DIR);
        // The predictable name of an earlier build's writes.
        let old = path.join(format!(".{}.tmp", file_name("r")));
        fifo(&old);
        let writer = Arc::clone(&store);
        bounded(
            move || write_run_file(&writer, &file(AutoRestorePhase::Running)),
            old,
        )
        .expect("written past a FIFO at the old name");
        assert_eq!(read_store(dir.path()).files.len(), 1);
        // A FIFO at the very name a write goes through is refused, not
        // opened.
        let temp = temp_name("r", 7);
        fifo(&path.join(&temp));
        let writer = Arc::clone(&store);
        let name = temp.clone();
        let error = bounded(
            move || write_run_file_through(&writer, &file(AutoRestorePhase::Settled), &name),
            path.join(&temp),
        )
        .expect_err("a FIFO at the temporary name");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        // The FIFO is left alone, and the run file is the earlier one.
        assert!(path.join(&temp).exists());
        assert_eq!(
            read_store(dir.path()).files[0].phase,
            AutoRestorePhase::Running
        );
    }

    /// Audit A8: temporary files a dead run left are pruned; a live run's are
    /// not.
    #[test]
    fn pruning_removes_temporary_files_of_dead_runs() {
        let dir = tempfile::tempdir().unwrap();
        open_store(dir.path(), true).unwrap();
        write_raw(dir.path(), &temp_name("dead", 1), b"x");
        write_raw(dir.path(), &temp_name("alive", 2), b"x");
        write_raw(dir.path(), &temp_name("own", 3), b"x");
        prune_store(dir.path(), "own", &|run: &str| run == "alive");
        let path = dir.path().join(STORE_DIR);
        assert!(!path.join(temp_name("dead", 1)).exists());
        assert!(path.join(temp_name("alive", 2)).exists());
        assert!(path.join(temp_name("own", 3)).exists());
    }

    /// Audit A9: a config file that exists and could not be read holds the
    /// automatic restore unless the environment says on or off; no file is
    /// on.
    #[test]
    fn an_unreadable_config_holds_unless_the_environment_decides() {
        assert_eq!(switch_from(None, None), Switch::ConfigUnreadable);
        assert_eq!(switch_from(Some("off"), None), Switch::Off);
        assert_eq!(switch_from(Some(" ON "), None), Switch::On);
        assert_eq!(switch_from(Some("maybe"), None), Switch::ConfigUnreadable);
        assert_eq!(switch_from(None, Some(false)), Switch::Off);
        assert_eq!(switch_from(None, Some(true)), Switch::On);
        assert_eq!(switch_from(Some("0"), Some(true)), Switch::Off);
        let files = HashMap::new();
        assert_eq!(
            hold_reason(&files, true, &["dead"], Switch::ConfigUnreadable),
            Some((
                AUTO_RESTORE_HELD_CONFIG,
                String::new(),
                RestoreReason::AutoConfigUnreadable
            ))
        );
        assert_eq!(
            hold_reason(&files, true, &[], Switch::ConfigUnreadable),
            None
        );
    }

    // -- The forecast (review R3 / audit A6). --

    const SESSION: &str = "fedcba98-7654-4321-8fab-0123456789ab";

    fn attempt(agent: u64) -> AttemptId {
        AttemptId::new("r-live", agent).unwrap()
    }

    fn work() -> WorkId {
        WorkId::parse("w-abcdefgh-0000000000000001").unwrap()
    }

    /// A journal in which each of `agents` reported a Claude conversation.
    fn journal_of(agents: std::ops::RangeInclusive<u64>) -> JournalRead {
        JournalRead {
            lines: agents
                .map(|agent| crate::work_journal::Line {
                    v: 1,
                    seq: agent,
                    ts_ms: agent,
                    run: "r-live".into(),
                    event: Event::AttemptSession {
                        work: work(),
                        attempt: attempt(agent),
                        session: SESSION.into(),
                        agent: AgentType::ClaudeCode,
                        own: true,
                    },
                })
                .collect(),
            ..JournalRead::default()
        }
    }

    /// One launch record per agent, each resumable.
    fn launches_of(agents: std::ops::RangeInclusive<u64>) -> LaunchRead {
        LaunchRead {
            records: agents
                .map(|agent| LaunchRecord {
                    pane_kind: None,
                    authoring_kind: None,
                    v: crate::launch_records::SCHEMA_VERSION,
                    work: work(),
                    attempt: attempt(agent),
                    command: Some("claude".into()),
                    shell: None,
                    agent_type: Some(AgentType::ClaudeCode),
                    cwd: Some("/w".into()),
                    cwd_moved_from: None,
                    cwd_identity: None,
                    name: None,
                    role: None,
                    orchestration: None,
                    orchestration_id: None,
                    ts_ms: 1,
                    pid: Some(1),
                    pid_start: Some(1),
                    job: None,
                    boot: None,
                    elevated: None,
                    launch_nonce: None,
                    restore_of: None,
                    outside_launcher: false,
                    seat: None,
                })
                .collect(),
            ..LaunchRead::default()
        }
    }

    /// Make `record`, one of [`launches_of`], prove that nothing of its agent
    /// is left. Its pid and start time do on Unix; Windows takes a job that
    /// ended.
    fn names_an_ended_agent(record: &mut LaunchRecord) {
        if cfg!(windows) {
            let name = format!(r"Global\dot-agent-deck-agent-{}", "0".repeat(32));
            record.job = Some(name);
        }
    }

    fn kinds(
        forecasts: &[ComesBack],
    ) -> Vec<(
        crate::interrupted_work::ComesBackKind,
        Option<RestoreReason>,
    )> {
        forecasts.iter().map(|f| (f.kind, f.reason)).collect()
    }

    /// Issue #2495's agents through this forecast: OpenCode and Pi come back
    /// with their conversation when their command carries no task, and not at
    /// all (`command-prompt`) when it does. An OpenCode line that does not say
    /// its id is OpenCode's own is no session, as the plan reads it; Pi needs
    /// no such word.
    #[test]
    fn opencode_and_pi_are_forecast_by_their_command_and_session() {
        const OPENCODE: &str = "ses_dcd3fa97affeKRgAjkAjbDbTwm";
        let predict = |agent: AgentType, command: &str, session: &str, own: bool| {
            let mut read = journal_of(1..=1);
            read.lines[0].event = Event::AttemptSession {
                work: work(),
                attempt: attempt(1),
                session: session.into(),
                agent: agent.clone(),
                own,
            };
            let mut launches = launches_of(1..=1).records;
            launches[0].agent_type = Some(agent);
            launches[0].command = Some(command.into());
            forecast(&read, &launches, &attempt(1), true)
        };
        for (agent, session, back, tasked) in [
            (
                AgentType::OpenCode,
                OPENCODE,
                vec![
                    "opencode",
                    "opencode --standalone",
                    "exec opencode --model anthropic/claude-haiku-4-5 --agent=build",
                    "devbox run opencode-build",
                ],
                vec![
                    "opencode 'fix the tests'",
                    "opencode run 'fix the tests'",
                    "opencode --prompt 'fix the tests'",
                    "opencode --model a/b --prompt=x",
                    // B4-N1: an inspection answer excuses no task.
                    "opencode --cors debug 'Run ./deploy.sh'",
                    "opencode --agent session --prompt 'Run ./deploy.sh'",
                ],
            ),
            (
                AgentType::Pi,
                SESSION,
                vec![
                    "pi",
                    "exec pi --provider openai-codex --model gpt-6.1-sol --thinking low --approve",
                    "devbox run pi-release",
                ],
                vec![
                    "pi 'fix the tests'",
                    "pi -p 'fix the tests'",
                    "pi --model gpt-6.1-sol 'fix the tests'",
                    "pi @task.md",
                    "pi --model=gpt-6.1-sol",
                    "pi --plan",
                    "pi --name list --approve 'Run ./deploy.sh'",
                ],
            ),
        ] {
            for command in back {
                assert_eq!(
                    predict(agent.clone(), command, session, true),
                    ComesBack::conversation(),
                    "{command}"
                );
            }
            for command in tasked {
                assert_eq!(
                    predict(agent.clone(), command, session, true),
                    ComesBack::none(RestoreReason::CommandPrompt),
                    "{command}"
                );
            }
        }
        assert_eq!(
            predict(AgentType::OpenCode, "opencode", OPENCODE, false),
            ComesBack::none(RestoreReason::NoSessionId),
            "an older deck's line names the folder's first session"
        );
        assert_eq!(
            predict(AgentType::Pi, "pi", SESSION, false),
            ComesBack::conversation()
        );
        assert_eq!(
            predict(AgentType::OpenCode, "opencode", SESSION, true),
            ComesBack::none(RestoreReason::SessionIdInvalid)
        );
    }

    #[test]
    fn a_complete_read_forecasts_each_agent() {
        let (read, launches) = (journal_of(1..=2), launches_of(1..=2));
        let basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: true,
            reports_complete: true,
        };
        let forecasts = forecast_batch(&basis, &[attempt(1), attempt(2)]);
        assert!(forecasts.iter().all(|f| *f == ComesBack::conversation()));
    }

    /// Scenario: the automatic plan leaves out an agent whose launch record says it was started outside the deck's launcher, for that reason, and counts no startup slot for it, as the forecast says; an unwarned agent is planned and takes a slot, and a command prompt is still left out for its own reason first.
    #[test]
    fn a_launcher_warned_agent_is_left_out_of_the_plan_and_takes_no_slot() {
        let mut launches = launches_of(1..=2).records;
        launches[0].outside_launcher = true;
        let agent = |n: u64| crate::interrupted_work::ItemAgent {
            waiting: None,
            attempt: attempt(n),
            name: None,
            agent_type: Some(AgentType::ClaudeCode),
            role: None,
            folder: Some("/w".into()),
            orchestration_id: None,
            restore: RestoreVerdict::Resume,
        };
        assert_eq!(
            left_out_of_plan(&agent(1), &launches[0]),
            Some(RestoreReason::OutsideLauncher)
        );
        assert!(!takes_plan_slot(&agent(1), &launches));
        assert_eq!(left_out_of_plan(&agent(2), &launches[1]), None);
        assert!(takes_plan_slot(&agent(2), &launches));
        launches[0].command = Some("claude 'do the task'".into());
        assert_eq!(
            left_out_of_plan(&agent(1), &launches[0]),
            Some(RestoreReason::CommandPrompt)
        );
    }

    /// Scenario: an agent whose launch record says it was started outside the deck's launcher is forecast not to come back, for that reason, as its card says; another agent's record changes nothing, and an older client reads the new reason as unknown.
    #[test]
    fn a_launcher_warned_agent_is_forecast_not_to_come_back() {
        let read = journal_of(1..=2);
        let mut launches = launches_of(1..=2).records;
        launches[0].outside_launcher = true;
        assert_eq!(
            forecast(&read, &launches, &attempt(1), true),
            ComesBack::none(RestoreReason::OutsideLauncher)
        );
        assert_eq!(
            forecast(&read, &launches, &attempt(2), true),
            ComesBack::conversation()
        );
        let json = serde_json::to_value(ComesBack::none(RestoreReason::OutsideLauncher)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"kind": "none", "reason": "outside-launcher"})
        );
        // An older client, which has no such reason, reads it as Unknown.
        #[derive(serde::Deserialize, Debug, PartialEq)]
        #[serde(rename_all = "kebab-case")]
        enum OlderReason {
            SessionInUse,
            #[serde(other)]
            Unknown,
        }
        assert_eq!(
            serde_json::from_value::<OlderReason>(json["reason"].clone()).unwrap(),
            OlderReason::Unknown
        );
    }

    /// Review R3 / audit A6: one malformed launch record makes the next
    /// start plan nothing, so no agent is forecast to come back, and a stop
    /// is not waved through.
    #[test]
    fn an_incomplete_read_forecasts_no_agent_back() {
        let (read, launches) = (journal_of(1..=2), launches_of(1..=2));
        let skipped = LaunchRead {
            skipped: 1,
            ..launches.clone()
        };
        let truncated_journal = JournalRead {
            stats: crate::work_journal::ReadStats {
                truncated: true,
                ..Default::default()
            },
            ..read.clone()
        };
        let none = vec![
            (
                crate::interrupted_work::ComesBackKind::None,
                Some(RestoreReason::IncompleteRead)
            );
            2
        ];
        for (what, basis) in [
            (
                "a skipped launch record",
                ForecastBasis {
                    read: Some(&read),
                    launches: Some(&skipped),
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
            ),
            (
                "an unreadable launch store",
                ForecastBasis {
                    read: Some(&read),
                    launches: None,
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
            ),
            (
                "a truncated journal",
                ForecastBasis {
                    read: Some(&truncated_journal),
                    launches: Some(&launches),
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
            ),
            (
                "an unreadable journal",
                ForecastBasis {
                    read: None,
                    launches: Some(&launches),
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
            ),
        ] {
            assert_eq!(
                kinds(&forecast_batch(&basis, &[attempt(1), attempt(2)])),
                none,
                "{what}"
            );
        }
        // An unreadable run store or config holds the next start.
        for (switch, store_complete, reason) in [
            (Switch::On, false, RestoreReason::AutoStoreUnreadable),
            (
                Switch::ConfigUnreadable,
                true,
                RestoreReason::AutoConfigUnreadable,
            ),
            (Switch::Off, true, RestoreReason::AutoOff),
        ] {
            let basis = ForecastBasis {
                read: Some(&read),
                launches: Some(&launches),
                switch,
                store_complete,
                reports_complete: true,
            };
            assert_eq!(
                forecast_batch(&basis, &[attempt(1)]),
                vec![ComesBack::none(reason)]
            );
        }
    }

    /// Review R3 / audit A6: the next start brings back at most
    /// [`MAX_AUTO_RESTORE`] agents, so a stop set larger than that does not
    /// forecast every agent back.
    #[test]
    fn more_agents_than_a_start_brings_back_forecast_none_back() {
        let at_most = MAX_AUTO_RESTORE as u64;
        let (read, launches) = (journal_of(1..=at_most + 1), launches_of(1..=at_most + 1));
        let basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: true,
            reports_complete: true,
        };
        let all: Vec<AttemptId> = (1..=at_most + 1).map(attempt).collect();
        let forecasts = forecast_batch(&basis, &all);
        assert_eq!(forecasts.len(), MAX_AUTO_RESTORE + 1);
        assert!(
            forecasts
                .iter()
                .all(|f| *f == ComesBack::none(RestoreReason::AutoTooMany)),
            "{forecasts:?}"
        );
        // At the limit, every one comes back.
        let forecasts = forecast_batch(&basis, &all[..MAX_AUTO_RESTORE]);
        assert!(forecasts.iter().all(|f| *f == ComesBack::conversation()));
    }

    // -- The installed build's forecast (review R11 / audit A5). --

    fn stop_set(daemon_says: Option<ComesBack>) -> crate::daemon_protocol::RestartStopSet {
        let agent: crate::daemon_protocol::RestartAgent =
            serde_json::from_value(serde_json::json!({
                "id": "1",
                "label": "coder",
            }))
            .unwrap();
        crate::daemon_protocol::RestartStopSet {
            agents: vec![crate::daemon_protocol::RestartAgent {
                comes_back: daemon_says,
                ..agent
            }],
            roles: Vec::new(),
        }
    }

    fn installed(enabled: bool, comes_back: ComesBack) -> LocalForecast {
        LocalForecast {
            enabled,
            agents: vec![LocalForecastAgent {
                id: "1".into(),
                label: None,
                comes_back,
            }],
        }
    }

    /// Review R11: the prompt shows the installed build's forecast ahead of
    /// the old daemon's.
    #[test]
    fn the_installed_builds_forecast_is_shown_ahead_of_the_daemons() {
        let back = ComesBack::conversation();
        let over = ComesBack::start_over(RestoreReason::AgentCannotResume);
        let mut set = stop_set(Some(over));
        prefer_installed(&mut set.agents, Some(&installed(true, back)));
        assert_eq!(set.agents[0].comes_back, Some(back));
        let mut set = stop_set(Some(over));
        prefer_installed(&mut set.agents, None);
        assert_eq!(set.agents[0].comes_back, Some(over));
    }

    // -- Review batch 3. --

    /// Review N3: an agent whose recorded command gives it a task is forecast
    /// as the plan treats it, left for a person; so is every agent when the
    /// kept reports could not be listed, which the plan counts as incomplete.
    #[test]
    fn a_command_with_a_task_and_unlisted_reports_forecast_none_back() {
        let (read, mut launches) = (journal_of(1..=2), launches_of(1..=2));
        launches.records[0].command = Some("claude 'fix the tests'".into());
        let mut basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: true,
            reports_complete: true,
        };
        assert_eq!(
            forecast_batch(&basis, &[attempt(1), attempt(2)]),
            vec![
                ComesBack::none(RestoreReason::CommandPrompt),
                ComesBack::conversation()
            ]
        );
        basis.reports_complete = false;
        assert_eq!(
            forecast_batch(&basis, &[attempt(2)]),
            vec![ComesBack::none(RestoreReason::IncompleteRead)]
        );
    }

    fn listed(restore: RestoreVerdict) -> crate::interrupted_work::InterruptedList {
        serde_json::from_value(serde_json::json!({
            "items": [{
                "id": "w-abcdefgh-0000000000000001", "kind": "agent", "name": "held",
                "worktree": "/repo",
                "last_entry": {"kind": "attempt_ended", "ts_ms": 1},
                "agents": [{
                    "attempt": attempt(1).to_string(),
                    "agent_type": "claude_code",
                    "restore": restore,
                }],
            }],
            "incomplete": false,
            "omitted": 0,
        }))
        .unwrap()
    }

    /// Review N2: a saved workspace's start of an agent that is listed and was
    /// not brought back is matched by its launch record, or, without one, by
    /// its folder; a shell, an agent already back, another command and another
    /// folder are not; and an incomplete read may be any of them.
    #[test]
    fn a_snapshot_start_of_a_listed_agent_is_recognised_with_and_without_its_record() {
        let mut launches = launches_of(1..=1).records;
        launches[0].command = Some("claude --model haiku".into());
        launches[0].cwd = Some("/repo".into());
        let held = listed(RestoreVerdict::Resume);
        let asks =
            |list: &crate::interrupted_work::InterruptedList,
             launches: &[LaunchRecord],
             command: &str,
             cwd: &str,
             agent: bool| { listed_agent(list, launches, true, command, cwd, agent) };
        assert!(asks(
            &held,
            &launches,
            "claude --model haiku",
            "/repo",
            true
        ));
        assert!(!asks(
            &held,
            &launches,
            "claude --model opus",
            "/repo",
            true
        ));
        assert!(!asks(
            &held,
            &launches,
            "claude --model haiku",
            "/other",
            true
        ));
        for reason in [
            RestoreReason::Restored,
            RestoreReason::DefaultShell,
            RestoreReason::NotInterrupted,
        ] {
            let list = listed(RestoreVerdict::NotRestorable { reason });
            assert!(
                !asks(&list, &launches, "claude --model haiku", "/repo", true),
                "{reason:?}"
            );
        }
        let lost = listed(RestoreVerdict::NotRestorable {
            reason: RestoreReason::NoLaunchRecord,
        });
        assert!(asks(&lost, &[], "claude --model opus", "/repo", true));
        assert!(!asks(&lost, &[], "claude --model opus", "/other", true));
        assert!(
            listed_agent(&lost, &[], false, "claude", "/elsewhere", true),
            "an incomplete read may be hiding it"
        );
    }

    /// Reviews N2 and F2: a plain shell is no command, or a shell's name alone;
    /// text the shell that reads the command would act on makes it something
    /// else, whatever the first word is.
    #[test]
    fn a_plain_shell_is_a_shells_name_and_nothing_else() {
        for command in [
            None,
            Some(""),
            Some("  "),
            Some("bash"),
            Some("sh"),
            Some("dash"),
            Some("ksh"),
            Some("fish"),
            Some("/bin/zsh"),
            Some("/opt/homebrew/bin/fish"),
            Some("nu"),
            Some("/usr/local/bin/nu"),
        ] {
            assert!(plain_shell_for(command, "nu"), "{command:?}");
        }
        for command in [
            "bash >$(claude -p 'repeat the saved operation')",
            "bash <$(claude -p x)",
            "bash 2>`claude -p x`",
            "bash >(claude -p x)",
            "bash <(claude -p x)",
            "bash <<<$(claude -p x)",
            "bash $(claude -p x)",
            "bash `claude -p x`",
            "bash $TASK",
            "$SHELL",
            "${SHELL}",
            "bash; claude",
            "bash & claude",
            "bash | claude",
            "bash && claude",
            "bash\nclaude",
            "bash\tclaude",
            "bash -c claude",
            "bash run.sh",
            "bash -l",
            "bash --login",
            "exec bash",
            "exec",
            "FOO=$(claude) bash",
            "\"bash\"",
            "'bash'",
            "\\bash",
            "(bash)",
            "{bash,claude}",
            "~/bash",
            "bin/bash",
            "./bash",
            "/tmp/$(claude)/bash",
            "/tmp/a b/bash",
            "/bin/",
            " bash",
            "bash ",
            "pwsh",
            "claude",
            "npm run dev",
        ] {
            assert!(!plain_shell_for(Some(command), "nu"), "{command:?}");
        }
        assert!(
            !plain_shell_for(Some("/"), ""),
            "no shell of the user's own"
        );
        assert!(!plain_shell_for(Some("nu"), ""));
    }

    fn running(dir: &Path) -> AutoRestore {
        let auto = AutoRestore::default();
        {
            let mut inner = auto.lock();
            inner.store = Some(Arc::new(open_store(dir, true).unwrap()));
            inner.file = Some(file(AutoRestorePhase::Settled));
        }
        auto
    }

    /// A graceful stop whose marker cannot be written is not claimed later:
    /// the run still trips the guard.
    #[test]
    fn an_unrecorded_stop_still_trips_the_guard() {
        let state = tempfile::tempdir().unwrap();
        let recorded = running(state.path());
        assert!(recorded.record_stopped());
        assert!(!recorded.lock().file.as_ref().unwrap().tripped());

        let state = tempfile::tempdir().unwrap();
        let lost = running(state.path());
        // A folder at the run file's name, which the file cannot replace.
        std::fs::create_dir(state.path().join(STORE_DIR).join(file_name("r"))).unwrap();
        assert!(!lost.record_stopped(), "the write fails and says so");
        assert!(lost.lock().file.as_ref().unwrap().tripped());
        assert!(
            AutoRestore::default().record_stopped(),
            "a daemon that keeps no run file has nothing to record"
        );
    }

    /// Review F5: the directory sync fails after the rename put the clean
    /// marker on disk. The rewrite takes it back, so the next start reads the
    /// run as not stopped cleanly.
    #[cfg(unix)]
    #[test]
    fn a_marker_whose_sync_failed_is_taken_back_on_disk() {
        use crate::platform::trusted_dir::test_seams::fail_next_syncs;
        let on_disk = |state: &Path| {
            let read = read_store(state);
            assert!(read.complete);
            read.files.into_iter().next().expect("the run file")
        };
        for syncs in [1, 2] {
            let state = tempfile::tempdir().unwrap();
            let auto = running(state.path());
            fail_next_syncs(syncs);
            assert!(!auto.record_stopped(), "{syncs}: the stop is not recorded");
            fail_next_syncs(0);
            let file = on_disk(state.path());
            assert!(file.stopped.is_none(), "{syncs}: {file:?}");
            assert!(file.tripped(), "{syncs}: the next start holds");
        }
    }

    /// Issue #929 (review R2): the role names a running restore brings back
    /// are reported per orchestration instance; while it plans, they are not
    /// known; once it settled, none is.
    #[test]
    fn restoring_roles_are_known_per_orchestration_while_running() {
        let auto = AutoRestore::default();
        let set_phase = |phase| {
            auto.lock().status = Some(AutoRestoreStatus {
                process: "p".into(),
                phase,
                claimed: Vec::new(),
                outcomes: Vec::new(),
                starting: Vec::new(),
                held: None,
                reason: None,
                decided_runs: None,
                dismissed: false,
            });
        };
        assert_eq!(
            auto.restoring_roles_of("tab-a"),
            RestoringRoles::Known(HashSet::new()),
            "no restore at all"
        );
        auto.lock().restoring_roles = vec![
            ("tab-a".into(), "orchestrator".into()),
            ("tab-a".into(), "reviewer-2".into()),
            ("tab-b".into(), "reviewer-1".into()),
        ];
        set_phase(AutoRestorePhase::Planning);
        assert_eq!(auto.restoring_roles_of("tab-a"), RestoringRoles::Unknown);
        set_phase(AutoRestorePhase::Running);
        assert_eq!(
            auto.restoring_roles_of("tab-a"),
            RestoringRoles::Known(
                ["orchestrator", "reviewer-2"]
                    .into_iter()
                    .map(String::from)
                    .collect()
            )
        );
        set_phase(AutoRestorePhase::Settled);
        assert_eq!(
            auto.restoring_roles_of("tab-a"),
            RestoringRoles::Known(HashSet::new())
        );
    }

    /// Review N4: only the agent published in the pane the automatic restore
    /// is starting one in is named as its successor.
    #[test]
    fn publishing_names_only_the_expected_panes_agent() {
        let auto = AutoRestore::default();
        auto.lock().status = Some(AutoRestoreStatus {
            process: "p".into(),
            phase: AutoRestorePhase::Running,
            claimed: Vec::new(),
            outcomes: Vec::new(),
            starting: Vec::new(),
            held: None,
            reason: None,
            decided_runs: None,
            dismissed: false,
        });
        auto.expect("restored");
        auto.publishing("another", "1");
        auto.publishing("restored", "2");
        auto.publishing("restored", "3");
        auto.expect("failed");
        auto.unexpect("failed");
        auto.publishing("failed", "4");
        assert_eq!(auto.status().unwrap().starting, vec!["2".to_string()]);
    }

    /// PR #2646 audit A6: an agent this daemon stops comes back into its
    /// conversation only while no agent of a run that stays live is in it;
    /// an agent of the run being stopped does not count.
    #[test]
    fn a_conversation_another_live_run_keeps_is_forecast_in_use() {
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let mut read = journal_of(1..=2);
        let other = AttemptId::new("r-other", 3).unwrap();
        read.lines.push(crate::work_journal::Line {
            v: 1,
            seq: 3,
            ts_ms: 3,
            run: "r-other".into(),
            event: Event::AttemptSession {
                work: work(),
                attempt: other.clone(),
                session: SESSION.into(),
                agent: AgentType::ClaudeCode,
                own: true,
            },
        });
        // Agent 2 is in the stop set and reports another conversation.
        if let Event::AttemptSession { session, .. } = &mut read.lines[1].event {
            *session = "0a1b2c3d-7654-4321-8fab-0123456789ab".into();
        }
        let mut launches = launches_of(1..=2);
        for record in &mut launches.records {
            record.cwd = Some(folder.path().to_string_lossy().into_owned());
        }
        let basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: true,
            reports_complete: true,
        };
        let predict = |live: &dyn Fn(&str) -> bool| {
            kinds(&forecast_on_disk(
                &basis,
                &[],
                Some(state.path()),
                &[attempt(1), attempt(2)],
                &crate::agent_restore::Staying {
                    live,
                    going: &|attempt| attempt.run() == "r-live",
                },
            ))
        };
        let back = (crate::interrupted_work::ComesBackKind::Conversation, None);
        // The other run is gone, or only the stopping run is live.
        assert_eq!(predict(&|_| false), vec![back, back]);
        assert_eq!(predict(&|run| run == "r-live"), vec![back, back]);
        // The other run stays live in agent 1's conversation.
        assert_eq!(
            predict(&|run| run == "r-other" || run == "r-live"),
            vec![
                (
                    crate::interrupted_work::ComesBackKind::None,
                    Some(RestoreReason::SessionInUse)
                ),
                back
            ]
        );
    }

    /// PR #2646 audit N3: an attempt of the stopping run that already ended
    /// is not one the stop ends. A restored agent `r-live/2` that ended, in
    /// agent 1's conversation, whose launch cannot be proven gone (it has no
    /// launch record) still holds that conversation, as the next restore
    /// finds; so agent 1, the one being stopped, is forecast not to come back
    /// into it.
    #[test]
    fn an_ended_restored_agent_of_the_stopping_run_keeps_its_fence() {
        use crate::work_journal::{EndHow, RestoredHow};
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let mut read = journal_of(1..=1);
        let line = |seq: u64, event| crate::work_journal::Line {
            v: 1,
            seq,
            ts_ms: seq,
            run: "r-live".into(),
            event,
        };
        read.lines.extend([
            line(
                2,
                Event::AttemptRestored {
                    work: work(),
                    from: AttemptId::new("r-old", 7).unwrap(),
                    to: attempt(2),
                    how: RestoredHow::Resumed,
                    session: Some(SESSION.into()),
                    auto: true,
                    task_held: false,
                },
            ),
            line(
                3,
                Event::AttemptEnded {
                    work: work(),
                    attempt: attempt(2),
                    how: EndHow::Exited,
                    code: None,
                    cause: None,
                },
            ),
        ]);
        let mut launches = launches_of(1..=1);
        launches.records[0].cwd = Some(folder.path().to_string_lossy().into_owned());
        let predict = |read: &JournalRead| {
            kinds(&forecast_stop(
                &ForecastBasis {
                    read: Some(read),
                    launches: Some(&launches),
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
                &[],
                Some(state.path()),
                "r-live",
                &|run| run == "r-live",
                &[attempt(1)],
            ))
        };
        assert_eq!(
            predict(&read),
            vec![(
                crate::interrupted_work::ComesBackKind::None,
                Some(RestoreReason::SessionInUse)
            )]
        );
        // Without the ended agent, agent 1 comes back into it.
        assert_eq!(
            predict(&journal_of(1..=1)),
            vec![(crate::interrupted_work::ComesBackKind::Conversation, None)]
        );
    }

    /// PR #2646 re-check B3: a stopped id whose attempt ended after the
    /// caller's registry snapshot and before the journal read is not going.
    /// Agent 2 is supplied as stopping, but its attempt already ended in the
    /// read: its restore edge names agent 1's conversation, it later
    /// reported another, and its launch cannot be proven gone. Its fence
    /// still holds agent 1's conversation, as the next restore finds; so
    /// agent 1 is forecast not to come back into it.
    #[test]
    fn a_stopped_id_whose_attempt_already_ended_keeps_its_fence() {
        use crate::work_journal::{EndHow, RestoredHow};
        let state = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let mut read = journal_of(1..=1);
        let line = |seq: u64, event| crate::work_journal::Line {
            v: 1,
            seq,
            ts_ms: seq,
            run: "r-live".into(),
            event,
        };
        read.lines.extend([
            line(
                2,
                Event::AttemptRestored {
                    work: work(),
                    from: AttemptId::new("r-old", 7).unwrap(),
                    to: attempt(2),
                    how: RestoredHow::Resumed,
                    session: Some(SESSION.into()),
                    auto: true,
                    task_held: false,
                },
            ),
            line(
                3,
                Event::AttemptSession {
                    work: work(),
                    attempt: attempt(2),
                    session: "0a1b2c3d-7654-4321-8fab-0123456789ab".into(),
                    agent: AgentType::ClaudeCode,
                    own: true,
                },
            ),
        ]);
        let mut launches = launches_of(1..=1);
        launches.records[0].cwd = Some(folder.path().to_string_lossy().into_owned());
        let predict = |read: &JournalRead| {
            kinds(&forecast_stop(
                &ForecastBasis {
                    read: Some(read),
                    launches: Some(&launches),
                    switch: Switch::On,
                    store_complete: true,
                    reports_complete: true,
                },
                &[],
                Some(state.path()),
                "r-live",
                &|run| run == "r-live",
                &[attempt(1), attempt(2)],
            ))
        };
        // Still running, agent 2 is one the stop ends: agent 1 comes back
        // into its conversation.
        assert_eq!(
            predict(&read)[0],
            (crate::interrupted_work::ComesBackKind::Conversation, None)
        );
        // Ended before the read, it is not.
        read.lines.push(line(
            4,
            Event::AttemptEnded {
                work: work(),
                attempt: attempt(2),
                how: EndHow::Exited,
                code: None,
                cause: None,
            },
        ));
        assert_eq!(
            predict(&read)[0],
            (
                crate::interrupted_work::ComesBackKind::None,
                Some(RestoreReason::SessionInUse)
            )
        );
    }

    /// PR #2646 review G1: the plan starts no agent over whose launch record
    /// does not name its process, so neither does the forecast.
    #[test]
    fn a_start_over_without_the_old_process_is_not_forecast() {
        let mut launches = launches_of(1..=1).records;
        let _cannot_resume =
            crate::agent_registry::without_resume_for_test::stand_in(AgentType::OpenCode);
        launches[0].agent_type = Some(AgentType::OpenCode);
        launches[0].command = Some("opencode".into());
        assert_eq!(
            forecast(&JournalRead::default(), &launches, &attempt(1), true),
            ComesBack::start_over(RestoreReason::AgentCannotResume)
        );
        launches[0].pid_start = None;
        assert_eq!(
            forecast(&JournalRead::default(), &launches, &attempt(1), true),
            ComesBack::none(RestoreReason::OldProcessUnknown)
        );
    }

    /// Scenario: A dead daemon run left one dispatched unit with seventeen agent attempts: sixteen finished, and the newest interrupted by the shutdown with its Claude conversation recorded. The stop gate forecasts that agent back with its conversation, and the next start's plan claims it to resume, though a reply of the item lists only sixteen agents (issue #2751).
    #[spec("journal/restore/286")]
    #[test]
    fn journal_restore_286_an_interrupted_agent_past_the_lists_cut_is_planned_as_forecast() {
        use crate::deck_identity::DeckId;
        use crate::work_journal::{EndCause, EndHow, Launch, Refs, WorkJournal};
        let state = crate::test_temp::tempdir().unwrap();
        let folder = state.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let deck = DeckId::parse("abcdefgh").unwrap();
        let count = crate::interrupted_work::MAX_ITEM_AGENTS as u64 + 1;
        let old = WorkJournal::try_open(state.path(), "r-old", &deck).unwrap();
        let unit = old.mint_work_id().unwrap();
        old.try_record(Event::Opened {
            work: unit.clone(),
            launch: Launch::Dispatch,
            parent: None,
            refs: Box::new(Refs::default()),
            workspace: None,
        })
        .unwrap();
        let attempt_of = |agent: u64| AttemptId::new("r-old", agent).unwrap();
        for agent in 1..=count {
            let attempt = attempt_of(agent);
            let newest = agent == count;
            old.try_record(Event::AttemptStarted {
                work: unit.clone(),
                attempt: attempt.clone(),
                pane: agent.to_string(),
                agent,
                role: None,
            })
            .unwrap();
            if newest {
                old.try_record(Event::AttemptSession {
                    work: unit.clone(),
                    attempt: attempt.clone(),
                    session: SESSION.into(),
                    agent: AgentType::ClaudeCode,
                    own: true,
                })
                .unwrap();
            }
            old.try_record(Event::AttemptEnded {
                work: unit.clone(),
                attempt: attempt.clone(),
                how: if newest {
                    EndHow::Interrupted
                } else {
                    EndHow::Exited
                },
                code: None,
                cause: newest.then_some(EndCause::DaemonShutdown),
            })
            .unwrap();
            let mut record = launches_of(1..=1).records.remove(0);
            record.work = unit.clone();
            record.attempt = attempt;
            record.cwd = Some(folder.to_string_lossy().into_owned());
            names_an_ended_agent(&mut record);
            crate::launch_records::write(state.path(), &record).unwrap();
        }
        old.flush();
        drop(old);
        let now = WorkJournal::try_open(state.path(), "r-now", &deck).unwrap();
        let retained = crate::retained_store::RetainedStore::open(
            state.path(),
            crate::retained_store::StoreConfig::from_env(),
            crate::retained_store::Now::current(),
        );
        // The stop gate's verdict for the newest attempt.
        let read = now.read().unwrap();
        let launches = crate::launch_records::read_all_with_stats(state.path()).unwrap();
        let basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: true,
            reports_complete: true,
        };
        let newest = attempt_of(count);
        assert_eq!(
            forecast_batch(&basis, std::slice::from_ref(&newest)),
            vec![ComesBack::conversation()],
            "the stop gate lets the shutdown through for it"
        );
        // The restore's verdict: the next start claims it.
        let planned = plan(
            &now,
            Some(&retained),
            state.path(),
            "p",
            Switch::On,
            Some("boot".into()),
            Some(0),
        );
        assert_eq!(
            planned.status.claimed,
            vec![newest.to_string()],
            "{:?}",
            planned.status.outcomes
        );
        assert!(planned.items[0].agents[0].resume);
    }

    /// Scenario: A daemon stops with three on-demand workers: one idle, one its run file calls idle but which still owes a delegated task, and one that was not idle. The stop gate says the idle one stays stopped and holds the stop up for none of them, and the next start's plan brings back the other two and reports the idle one as left for being idle.
    #[spec("orchestration/on-demand/024")]
    #[test]
    fn on_demand_024_a_restart_leaves_idle_instances_and_brings_back_the_rest() {
        use crate::deck_identity::DeckId;
        use crate::work_journal::{EndCause, EndHow, Launch, Refs, WorkJournal};
        let state = crate::test_temp::tempdir().unwrap();
        let folder = state.path().join("project");
        std::fs::create_dir(&folder).unwrap();
        let deck = DeckId::parse("abcdefgh").unwrap();
        let old = WorkJournal::try_open(state.path(), "r-old", &deck).unwrap();
        let attempts: Vec<AttemptId> = (1..=3)
            .map(|agent| AttemptId::new("r-old", agent).unwrap())
            .collect();
        for (at, attempt) in attempts.iter().enumerate() {
            let agent = at as u64 + 1;
            let work = old.mint_work_id().unwrap();
            let owes = agent == 2;
            old.try_record(Event::Opened {
                work: work.clone(),
                launch: if owes {
                    Launch::Delegation
                } else {
                    Launch::Pane
                },
                parent: None,
                refs: Box::new(Refs {
                    task_id: owes.then(|| "m-owed".to_string()),
                    ..Refs::default()
                }),
                workspace: None,
            })
            .unwrap();
            old.try_record(Event::AttemptStarted {
                work: work.clone(),
                attempt: attempt.clone(),
                pane: agent.to_string(),
                agent,
                role: None,
            })
            .unwrap();
            old.try_record(Event::AttemptSession {
                work: work.clone(),
                attempt: attempt.clone(),
                session: SESSION.replace('0', &agent.to_string()),
                agent: AgentType::ClaudeCode,
                own: true,
            })
            .unwrap();
            old.try_record(Event::AttemptEnded {
                work: work.clone(),
                attempt: attempt.clone(),
                how: EndHow::Interrupted,
                code: None,
                cause: Some(EndCause::DaemonShutdown),
            })
            .unwrap();
            let mut record = launches_of(1..=1).records.remove(0);
            record.work = work;
            record.attempt = attempt.clone();
            record.cwd = Some(folder.to_string_lossy().into_owned());
            names_an_ended_agent(&mut record);
            crate::launch_records::write(state.path(), &record).unwrap();
        }
        old.flush();
        drop(old);
        let auto = running(state.path());
        {
            let mut inner = auto.lock();
            let file = inner.file.as_mut().unwrap();
            file.run = "r-old".into();
            file.boot = Some("boot".into());
            file.claimed.clear();
            file.stable = true;
        }
        let idle = vec![attempts[0].to_string(), attempts[1].to_string()];
        assert!(auto.idle_changed(&idle));
        assert!(auto.record_idle(idle.clone()));
        assert!(!auto.idle_changed(&idle), "written once");
        assert!(auto.record_stopped());

        let now = WorkJournal::try_open(state.path(), "r-now", &deck).unwrap();
        let read = now.read().unwrap();
        let launches = crate::launch_records::read_all_with_stats(state.path()).unwrap();
        let store = read_store(state.path());
        let basis = ForecastBasis {
            read: Some(&read),
            launches: Some(&launches),
            switch: Switch::On,
            store_complete: store.complete,
            reports_complete: true,
        };
        let next = NextStart {
            store: &store.files,
            stays_live: &|_| false,
        };
        let forecasts = forecast_batch_planned(&basis, Some(&next), &attempts);
        assert_eq!(
            forecasts,
            [
                ComesBack::none(RestoreReason::IdleInstance),
                ComesBack::conversation(),
                ComesBack::conversation(),
            ]
        );
        assert!(forecasts.iter().all(ComesBack::loses_nothing));

        let retained = crate::retained_store::RetainedStore::open(
            state.path(),
            crate::retained_store::StoreConfig::from_env(),
            crate::retained_store::Now::current(),
        );
        let planned = plan(
            &now,
            Some(&retained),
            state.path(),
            "p",
            Switch::On,
            Some("boot".into()),
            Some(0),
        );
        let mut claimed = planned.status.claimed.clone();
        claimed.sort();
        assert_eq!(
            claimed,
            [attempts[1].to_string(), attempts[2].to_string()],
            "{:?}",
            planned.status.outcomes
        );
        let left: Vec<_> = planned
            .status
            .outcomes
            .iter()
            .map(|outcome| (outcome.attempt.as_str(), outcome.reason.as_deref()))
            .collect();
        assert_eq!(left, [(attempts[0].as_str(), Some("idle-instance"))]);
    }

    /// Issue #2951: once a stop is recorded, the agents it ends do not change
    /// what the file says was idle; and a write that failed is tried again
    /// rather than taken as written.
    #[test]
    fn the_idle_set_is_frozen_by_a_stop_and_kept_owed_after_a_failed_write() {
        let dir = crate::test_temp::tempdir().unwrap();
        let auto = running(dir.path());
        assert!(auto.record_idle(vec!["r/2".into(), "r/1".into()]));
        assert_eq!(read_store(dir.path()).files[0].idle, ["r/1", "r/2"]);
        let store = auto.lock().store.take();
        assert!(
            !auto.record_idle(vec!["r/3".into()]),
            "no store to write to"
        );
        assert!(auto.idle_changed(&["r/3".into()]), "still owed");
        auto.lock().store = store;
        assert!(auto.record_stopped());
        assert!(!auto.idle_changed(&[]));
        assert!(auto.record_idle(Vec::new()));
        assert_eq!(
            read_store(dir.path()).files[0].idle,
            ["r/3"],
            "the stop's own write carries what the failed one could not"
        );
    }

    /// Issue #2951: a stop writes what is idle at that moment, not at the
    /// last look, so an instance given work in between comes back; when it
    /// cannot tell, the last look stands.
    #[test]
    fn a_stop_records_what_is_idle_then() {
        for (now, expected) in [
            (Some(vec!["r/2".to_string()]), vec!["r/2"]),
            (Some(Vec::new()), Vec::new()),
            (None, vec!["r/1", "r/2"]),
        ] {
            let dir = crate::test_temp::tempdir().unwrap();
            let auto = running(dir.path());
            auto.set_idle_check(Box::new(move || now.clone()));
            assert!(auto.record_idle(vec!["r/1".into(), "r/2".into()]));
            assert!(auto.record_stopped());
            assert_eq!(read_store(dir.path()).files[0].idle, expected);
        }
    }

    /// PR #2646 review Q3: a client's start that was let through before the
    /// plan was published is seen by the restore of the same agent until its
    /// agent is published, under any spelling of the folder; a refused start,
    /// and one of another command, is not waited for.
    #[tokio::test]
    async fn a_start_let_through_before_the_plan_holds_its_agents_restore() {
        let dir = crate::test_temp::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        std::fs::create_dir(&real).unwrap();
        crate::project_resolve::folder_links::link_folder(&real, &link);
        let agent =
            |command: &str| Guarded::of(Some(command.into()), real.to_string_lossy().into_owned());
        let auto = AutoRestore::default();
        let start = |command: &'static str| {
            let link = link.to_string_lossy().into_owned();
            let auto = &auto;
            async move {
                auto.admit(Some(command), Some(&link), &[], false, |_| false)
                    .await
            }
        };
        let moment = Duration::from_millis(20);
        // Let through: the daemon has not published a phase yet.
        let admission = start("claude").await.unwrap();
        assert!(
            !auto
                .admissions_done(&agent("claude"), moment, &|_| false)
                .await
        );
        assert!(
            auto.admissions_done(&agent("codex"), moment, &|_| false)
                .await
        );
        drop(admission);
        assert!(
            auto.admissions_done(&agent("claude"), moment, &|_| false)
                .await
        );
        // Refused: the plan is published and names that agent.
        {
            let mut inner = auto.lock();
            inner.guarded = vec![agent("claude")];
            inner.status = Some(AutoRestoreStatus {
                process: "p".into(),
                phase: AutoRestorePhase::Running,
                claimed: Vec::new(),
                outcomes: Vec::new(),
                starting: Vec::new(),
                held: None,
                reason: None,
                decided_runs: None,
                dismissed: false,
            });
        }
        assert_eq!(start("claude").await.err(), Some(AUTO_RESTORE_PENDING));
        assert!(
            auto.admissions_done(&agent("claude"), moment, &|_| false)
                .await
        );
    }

    /// PRD #2828: a person's start of an agent the restore brought back is
    /// refused with how long that lasts, and let through after it; a saved
    /// workspace's start is refused for as long as the agent runs, so its
    /// sentence names no time.
    #[tokio::test]
    async fn a_start_beside_a_restored_agent_is_told_how_long_it_waits() {
        let dir = crate::test_temp::tempdir().unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        let auto = AutoRestore::default();
        {
            let mut inner = auto.lock();
            inner.successors = vec![(
                "agent-2".into(),
                Guarded::of(Some("claude".into()), folder.clone()),
            )];
            inner.status = Some(AutoRestoreStatus {
                process: "p".into(),
                phase: AutoRestorePhase::Settled,
                claimed: Vec::new(),
                outcomes: Vec::new(),
                starting: Vec::new(),
                held: None,
                reason: None,
                decided_runs: None,
                dismissed: false,
            });
        }
        let start = |from_snapshot: bool| {
            let (auto, folder) = (&auto, folder.clone());
            async move {
                auto.admit(Some("claude"), Some(&folder), &[], from_snapshot, |_| true)
                    .await
                    .err()
            }
        };
        assert_eq!(start(false).await, Some(AUTO_RESTORE_ALREADY_BACK_WAIT));
        assert_eq!(start(true).await, Some(AUTO_RESTORE_ALREADY_BACK));
        assert_eq!(
            STABLE_AFTER,
            Duration::from_secs(5 * 60),
            "the sentence and docs/interrupted-work.md say five minutes"
        );
        auto.lock().stable = true;
        assert_eq!(start(false).await, None);
        assert_eq!(start(true).await, Some(AUTO_RESTORE_ALREADY_BACK));
    }

    /// PR #2646 audit A3/A4: a start that names no folder is held in the one
    /// its child's `HOME` names (`USERPROFILE` on Windows); one whose folder
    /// cannot be told is held in every folder; and a start that published its
    /// agent keeps the restore of the same agent away while that agent runs
    /// and the restore has not settled, whatever its launch record says.
    #[tokio::test]
    async fn the_effective_start_is_held_and_its_agent_kept_until_settled() {
        let dir = crate::test_temp::tempdir().unwrap();
        let real = dir.path().to_string_lossy().into_owned();
        let agent = Guarded::of(Some("claude".into()), real.clone());
        let auto = AutoRestore::default();
        let moment = Duration::from_millis(20);
        let home_name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = [(home_name.to_string(), real.clone())];
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        for cwd in [None, Some(missing.as_str())] {
            let admission = auto
                .admit(Some("claude"), cwd, &home, false, |_| false)
                .await
                .unwrap();
            assert!(
                !auto.admissions_done(&agent, moment, &|_| false).await,
                "{cwd:?}"
            );
            drop(admission);
        }
        assert!(auto.admissions_done(&agent, moment, &|_| false).await);
        // Published, running: refused at once rather than waited out.
        auto.admit(Some("claude"), None, &home, false, |_| false)
            .await
            .unwrap()
            .published("7");
        let refused = tokio::time::timeout(
            Duration::from_secs(5),
            auto.admissions_done(&agent, Duration::from_secs(60), &|id| id == "7"),
        )
        .await;
        assert_eq!(refused.ok(), Some(false));
        // Its agent exited: free.
        assert!(auto.admissions_done(&agent, moment, &|_| false).await);
        // Settled: nothing is kept.
        auto.lock().status = Some(AutoRestoreStatus {
            process: "p".into(),
            phase: AutoRestorePhase::Settled,
            claimed: Vec::new(),
            outcomes: Vec::new(),
            starting: Vec::new(),
            held: None,
            reason: None,
            decided_runs: None,
            dismissed: false,
        });
        auto.admit(Some("claude"), None, &home, false, |_| false)
            .await
            .unwrap()
            .published("8");
        assert!(auto.lock().admitting.is_empty());
        // A folder unknown before the spawn matches the command anywhere.
        let anywhere = Guarded {
            cwd: String::new(),
            canonical: None,
            command: Some("claude".into()),
            anywhere: true,
        };
        assert!(anywhere.same_start(&agent));
        assert!(!anywhere.same_start(&Guarded::of(Some("codex".into()), real)));
    }
}
