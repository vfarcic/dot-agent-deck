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
//! newest journal line, so a long history does not come back at once. A
//! run from another boot of the computer is not brought back (decision D1).
//!
//! **The crash-loop guard** (decision D12). A run that brought agents back
//! writes `stable` five minutes after it settled ([`STABLE_AFTER`]), and a
//! graceful stop writes `stopped` before it stops any agent
//! ([`AutoRestore::record_stopped`], from
//! [`crate::agent_pty::AgentPtyRegistry::shutdown_all_graceful`]). A start
//! that finds a dead run which brought agents back, is neither stable nor
//! stopped, and was planning, running or settled, holds: it brings nothing
//! back, and the runs it decided stay for a person for good.
//!
//! **Not spawning twice.** From planning until settled, a client's start of
//! the same command in the same folder as a planned agent is refused
//! ([`AutoRestore::pending_refusal`], [`AUTO_RESTORE_PENDING`]).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::agent_pty::AgentPtyRegistry;
use crate::event::{AgentType, BroadcastMsg};
use crate::interrupted_work::{
    AUTO_RESTORE_HELD_CRASH, AUTO_RESTORE_REASON_COMPUTER_RESTARTED, AutoRestoreHeld,
    AutoRestoreOutcome, AutoRestoreOutcomeKind, AutoRestorePhase, AutoRestoreStatus, ComesBack,
    ItemKind, RestoreReason, RestoreRefusal, RestoreVerdict,
};
use crate::launch_records::LaunchRecord;
use crate::work_journal::{AttemptId, Event, JournalRead, WorkId};

pub use crate::interrupted_work::AUTO_RESTORE_PENDING;

/// The environment switch; `off` (or `0`, `false`, `no`) turns automatic
/// restore off and wins over `[daemon] restore_after_restart`.
pub const AUTO_RESTORE_ENV: &str = "DOT_AGENT_DECK_AUTO_RESTORE";
/// e2e only: [`STABLE_AFTER`] in seconds, so lane-1 tests do not wait five
/// minutes.
pub const STABLE_SECS_ENV: &str = "DOT_AGENT_DECK_TEST_AUTO_RESTORE_STABLE_SECS";
/// e2e only: the boot id this process reports, so a test can model a
/// computer restart.
pub const BOOT_ID_ENV: &str = "DOT_AGENT_DECK_TEST_BOOT_ID";

/// How long after settling a run that brought agents back must live before a
/// crash of it no longer holds the next start's restore (decision D12).
pub const STABLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// At most this many agents come back on their own per start.
pub const MAX_AUTO_RESTORE: usize = 64;
/// At most this many runs are named in one file's `decided_runs`.
const MAX_DECIDED_RUNS: usize = 256;
/// How long a client's start waits for the plan.
const PLAN_WAIT: Duration = Duration::from_secs(10);
/// How long planning waits for the journal's first recovery attempt.
const RECOVERY_WAIT: Duration = Duration::from_secs(10);
/// How often an item refused `restore-busy` is tried again, and for how long.
const BUSY_RETRY: Duration = Duration::from_millis(500);
const BUSY_BOUND: Duration = Duration::from_secs(120);
/// The store's directory under the state directory.
pub const STORE_DIR: &str = "auto-restore";
/// The largest run file read.
const MAX_FILE_BYTES: u64 = 256 * 1024;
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

/// A started-over unit's saved task, held for Send saved task.
#[derive(Debug, Clone)]
pub(crate) struct HeldTask {
    pub(crate) work: WorkId,
    pub(crate) cwd: String,
    pub(crate) pane_id: String,
}

/// A planned agent a client's start must not duplicate.
#[derive(Debug, Clone)]
struct Guarded {
    cwd: String,
    canonical: Option<PathBuf>,
    command: Option<String>,
}

#[derive(Default)]
struct Inner {
    status: Option<AutoRestoreStatus>,
    store: Option<PathBuf>,
    file: Option<RunFile>,
    stopped: bool,
    guarded: Vec<Guarded>,
    held_tasks: HashMap<String, HeldTask>,
}

/// The daemon's automatic restore: its status, the run file it keeps, the
/// targets it guards and the saved tasks it holds. Held by the registry
/// ([`AgentPtyRegistry::auto_restore`]).
#[derive(Default)]
pub struct AutoRestore {
    inner: Mutex<Inner>,
}

impl AutoRestore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The status a client reads on the interrupted work list; `None` before
    /// the daemon started its automatic restore, and in a daemon with no
    /// work journal.
    pub fn status(&self) -> Option<AutoRestoreStatus> {
        self.lock().status.clone()
    }

    /// This run stopped on purpose: written into its run file before any
    /// agent is stopped. Every graceful stop reaches it.
    pub fn record_stopped(&self) {
        let mut inner = self.lock();
        inner.stopped = true;
        let stopped = Stopped {
            how: "stop".into(),
            ms: crate::launch_records::now_ms(),
        };
        if let Some(file) = inner.file.as_mut() {
            file.stopped = Some(stopped);
        }
        persist(&inner);
    }

    /// Update the run file and write it.
    fn update_file(&self, change: impl FnOnce(&mut RunFile)) -> bool {
        let mut inner = self.lock();
        let Some(file) = inner.file.as_mut() else {
            return false;
        };
        change(file);
        persist(&inner)
    }

    fn update_status(&self, change: impl FnOnce(&mut AutoRestoreStatus)) {
        if let Some(status) = self.lock().status.as_mut() {
            change(status);
        }
    }

    fn phase(&self) -> Option<AutoRestorePhase> {
        self.lock().status.as_ref().map(|status| status.phase)
    }

    /// PRD #1790 §1.5: whether a client's start of `command` in `cwd` must
    /// be refused because the automatic restore is bringing that agent back.
    /// Waits for the plan, at most [`PLAN_WAIT`].
    pub async fn pending_refusal(&self, command: Option<&str>, cwd: Option<&str>) -> bool {
        let deadline = tokio::time::Instant::now() + PLAN_WAIT;
        while self.phase() == Some(AutoRestorePhase::Planning)
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let guarded = {
            let inner = self.lock();
            match inner.status.as_ref().map(|status| status.phase) {
                Some(AutoRestorePhase::Planning | AutoRestorePhase::Running) => {
                    inner.guarded.clone()
                }
                _ => return false,
            }
        };
        let Some(cwd) = cwd else {
            return false;
        };
        let canonical = std::fs::canonicalize(cwd).ok();
        guarded.iter().any(|target| {
            target.command.as_deref() == command
                && (target.cwd == cwd
                    || (canonical.is_some() && target.canonical.as_ref() == canonical.as_ref()))
        })
    }

    /// Take agent `agent_id`'s held saved task, so it is sent once.
    pub(crate) fn take_saved_task(&self, agent_id: &str) -> Option<HeldTask> {
        self.lock().held_tasks.remove(agent_id)
    }

    /// Hold it again: it could not be sent.
    pub(crate) fn hold_saved_task(&self, agent_id: &str, held: HeldTask) {
        self.lock().held_tasks.insert(agent_id.to_string(), held);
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

/// Write the run file, atomically. Answers whether it was written.
fn persist(inner: &Inner) -> bool {
    let (Some(store), Some(file)) = (&inner.store, &inner.file) else {
        return false;
    };
    match write_run_file(store, file) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, run = %file.run, "automatic restore: could not write its run file");
            false
        }
    }
}

fn file_name(run: &str) -> String {
    format!("run-{run}.json")
}

/// The store's directory, created owner-only.
fn store_dir(state_dir: &Path) -> std::io::Result<PathBuf> {
    let dir = state_dir.join(STORE_DIR);
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::symlink_metadata(&dir)?;
        if !meta.is_dir() {
            return Err(std::io::Error::other("the store is not a directory"));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(dir)
}

/// Temporary file, fsync, rename, directory fsync.
fn write_run_file(store: &Path, file: &RunFile) -> std::io::Result<()> {
    use std::io::Write as _;
    let body = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    let name = file_name(&file.run);
    let tmp = store.join(format!(".{name}.tmp"));
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut out = options.open(&tmp)?;
        out.write_all(&body)?;
        out.sync_all()?;
    }
    std::fs::rename(&tmp, store.join(name))?;
    if let Ok(dir) = std::fs::File::open(store) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Every run file in the store that reads; one that does not is skipped.
pub fn read_store(state_dir: &Path) -> Vec<RunFile> {
    use std::io::Read as _;
    let Ok(entries) = std::fs::read_dir(state_dir.join(STORE_DIR)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("run-") && name.ends_with(".json")
        })
        .filter_map(|entry| {
            let meta = std::fs::symlink_metadata(entry.path()).ok()?;
            if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
                return None;
            }
            let mut body = Vec::new();
            std::fs::File::open(entry.path())
                .ok()?
                .take(MAX_FILE_BYTES)
                .read_to_end(&mut body)
                .ok()?;
            serde_json::from_slice(&body).ok()
        })
        .collect()
}

/// Remove files of dead runs older than [`RETENTION_MS`], keeping the
/// newest [`KEEP_FILES`]. Blocking.
fn prune_store(state_dir: &Path, own_run: &str, live: &dyn Fn(&str) -> bool) {
    let mut files = read_store(state_dir);
    files.sort_by_key(|file| std::cmp::Reverse(file.started_ms));
    let now = crate::launch_records::now_ms();
    for file in files.iter().skip(KEEP_FILES) {
        if file.run != own_run
            && !live(&file.run)
            && now.saturating_sub(file.started_ms) > RETENTION_MS
        {
            let _ = std::fs::remove_file(state_dir.join(STORE_DIR).join(file_name(&file.run)));
        }
    }
}

/// Whether automatic restore is on: [`AUTO_RESTORE_ENV`] when it is set,
/// else `[daemon] restore_after_restart` (default on). Never off Unix, where
/// no agent can be restored.
pub fn enabled() -> bool {
    if !cfg!(unix) {
        return false;
    }
    match std::env::var(AUTO_RESTORE_ENV) {
        Ok(value) => !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "off" | "0" | "false" | "no"
        ),
        Err(_) => crate::config::restore_after_restart(),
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
/// `/proc/sys/kernel/random/boot_id`, macOS's `kern.bootsessionuuid`;
/// `None` where neither can be read.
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
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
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
    unit: bool,
    work: WorkId,
    cwd: Option<String>,
    command: Option<String>,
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

/// Decide what this start brings back. Blocking.
fn plan(
    journal: &crate::work_journal::WorkJournal,
    retained: Option<&crate::retained_store::RetainedStore>,
    state_dir: &Path,
    process: &str,
    on: bool,
    boot: Option<String>,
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
    };
    let mut status = AutoRestoreStatus {
        process: process.to_string(),
        phase: AutoRestorePhase::Settled,
        claimed: Vec::new(),
        outcomes: Vec::new(),
        held: None,
        reason: None,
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
    let live = |run: &str| journal.run_is_live(run);
    let store: Vec<RunFile> = read_store(state_dir)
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
    let decided: HashSet<&str> = store
        .iter()
        .flat_map(|f| f.decided_runs.iter().map(String::as_str))
        .collect();
    let mut undecided: Vec<(&str, u64)> = newest
        .iter()
        .filter(|(run, _)| **run != own_run && !decided.contains(**run) && !live(run))
        .map(|(run, at)| (*run, *at))
        .collect();
    undecided.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
    undecided.truncate(MAX_DECIDED_RUNS);
    file.decided_runs = undecided.iter().map(|(run, _)| run.to_string()).collect();
    // First adoption: only the newest dead run comes back.
    let mut candidates: HashSet<&str> = if store.is_empty() {
        undecided.first().map(|(run, _)| *run).into_iter().collect()
    } else {
        undecided.iter().map(|(run, _)| *run).collect()
    };
    let files: HashMap<&str, &RunFile> = store.iter().map(|f| (f.run.as_str(), f)).collect();
    // The guard (decision D12).
    if let Some(tripped) = undecided
        .iter()
        .find_map(|(run, _)| files.get(run).filter(|f| f.tripped()))
    {
        let held = AutoRestoreHeld {
            reason: AUTO_RESTORE_HELD_CRASH.to_string(),
            of_run: tripped.run.clone(),
        };
        tracing::warn!(of_run = %tripped.run, "automatic restore: held; the deck stopped unexpectedly soon after it last restored agents");
        file.held = Some(held.clone());
        status.held = Some(held);
        status.reason = Some(RestoreReason::AutoHeld);
        return done(file, status, AutoRestorePhase::Held);
    }
    if !on {
        status.reason = Some(RestoreReason::AutoOff);
        return done(file, status, AutoRestorePhase::Off);
    }
    // Decision D1: a run from another boot is not brought back.
    let rebooted: HashSet<&str> = candidates
        .iter()
        .copied()
        .filter(|run| {
            files
                .get(run)
                .and_then(|f| f.boot.as_deref())
                .is_some_and(|theirs| boot.as_deref().is_some_and(|ours| ours != theirs))
        })
        .collect();
    candidates.retain(|run| !rebooted.contains(run));
    if snap.list.incomplete {
        return done(file, status, AutoRestorePhase::Settled);
    }
    let launches = match crate::launch_records::read_all_with_stats(state_dir) {
        Ok(read) if !read.truncated && read.skipped == 0 => read.records,
        _ => return done(file, status, AutoRestorePhase::Settled),
    };
    let mut items: Vec<&crate::interrupted_work::InterruptedItem> =
        snap.list.items.iter().collect();
    items.sort_by_key(|item| item.last_entry.ts_ms);
    let mut planned_items = Vec::new();
    let mut count = 0usize;
    for item in items {
        let mut agents = Vec::new();
        for agent in &item.agents {
            let run = agent.attempt.run();
            let Some(resume) = automatic_action(agent.restore, agent.agent_type.as_ref()) else {
                continue;
            };
            if rebooted.contains(run) {
                status.outcomes.push(AutoRestoreOutcome {
                    attempt: agent.attempt.to_string(),
                    name: agent.name.clone(),
                    outcome: AutoRestoreOutcomeKind::NotRestored,
                    reason: Some(AUTO_RESTORE_REASON_COMPUTER_RESTARTED.to_string()),
                    message: Some(crate::interrupted_work::AUTO_RESTORE_COMPUTER_RESTARTED.into()),
                    successor_agent: None,
                    saved_task_held: false,
                });
                continue;
            }
            if !candidates.contains(run) || count >= MAX_AUTO_RESTORE {
                continue;
            }
            let mut records = launches.iter().filter(|r| r.attempt == agent.attempt);
            let Some(record) = records.next() else {
                continue;
            };
            count += 1;
            agents.push(Planned {
                attempt: agent.attempt.clone(),
                name: agent.name.clone(),
                resume,
                unit: item.kind == ItemKind::Unit,
                work: record.work.clone(),
                cwd: record.cwd.clone(),
                command: record.command.clone(),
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
    {
        let mut inner = registry.auto_restore().lock();
        inner.status = Some(AutoRestoreStatus {
            process: process.clone(),
            phase: AutoRestorePhase::Planning,
            claimed: Vec::new(),
            outcomes: Vec::new(),
            held: None,
            reason: None,
        });
    }
    Some(tokio::spawn(run(
        registry, state, event_tx, journal, state_dir, process,
    )))
}

async fn run(
    registry: Arc<AgentPtyRegistry>,
    state: crate::state::SharedState,
    event_tx: broadcast::Sender<BroadcastMsg>,
    journal: crate::work_journal::WorkJournal,
    state_dir: PathBuf,
    process: String,
) {
    let retained = registry.inbox().retained_store();
    let on = enabled();
    let boot = boot_id();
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
                on,
                boot,
            );
            let live = |run: &str| journal.run_is_live(run);
            prune_store(&state_dir, journal.run(), &live);
            plan
        })
        .await
    };
    let Ok(Plan {
        mut file,
        status,
        items,
    }) = planned
    else {
        registry
            .auto_restore()
            .update_status(|status| status.phase = AutoRestorePhase::Settled);
        return;
    };
    let store = store_dir(&state_dir);
    let written = {
        let mut inner = registry.auto_restore().lock();
        if inner.stopped {
            file.stopped = Some(Stopped {
                how: "stop".into(),
                ms: crate::launch_records::now_ms(),
            });
        }
        inner.store = store.as_ref().ok().cloned();
        if let Err(error) = &store {
            tracing::warn!(%error, "automatic restore: its store could not be opened");
        }
        inner.file = Some(file);
        let written = persist(&inner);
        // Nothing is brought back unless the plan is on disk: the guard needs
        // it.
        let mut status = status;
        if !written && !items.is_empty() {
            status.phase = AutoRestorePhase::Settled;
            status.claimed.clear();
        } else {
            inner.guarded = items
                .iter()
                .flat_map(|item| item.agents.iter())
                .filter_map(|agent| {
                    let cwd = agent.cwd.clone()?;
                    Some(Guarded {
                        canonical: std::fs::canonicalize(&cwd).ok(),
                        cwd,
                        command: agent.command.clone(),
                    })
                })
                .collect();
        }
        inner.status = Some(status);
        written
    };
    if !written || items.is_empty() {
        return;
    }
    tracing::info!(
        agents = items.iter().map(|i| i.agents.len()).sum::<usize>(),
        "automatic restore: bringing agents back after the restart"
    );
    let auto = registry.auto_restore();
    let mut started = 0u64;
    for item in items {
        let resume: Vec<&Planned> = item.agents.iter().filter(|a| a.resume).collect();
        if !resume.is_empty() {
            let outcome = with_busy_retry(|| {
                crate::agent_restore::restore_automatically(
                    crate::agent_restore::Daemon {
                        registry: &registry,
                        state: &state,
                        event_tx: &event_tx,
                    },
                    item.item.clone(),
                    resume.iter().map(|a| a.attempt.to_string()).collect(),
                )
            })
            .await;
            let mut outcomes = Vec::new();
            for agent in &resume {
                if let Some(back) = outcome.restored.iter().find(|r| r.attempt == agent.attempt) {
                    started += 1;
                    outcomes.push(restored(agent, back.agent_id.clone()));
                } else {
                    let refusal = outcome
                        .refused
                        .iter()
                        .find(|r| r.attempt.as_ref() == Some(&agent.attempt))
                        .or_else(|| outcome.refused.iter().find(|r| r.attempt.is_none()))
                        .map(|r| r.reason);
                    outcomes.push(not_restored(agent, refusal));
                }
            }
            auto.update_status(|status| status.outcomes.extend(outcomes));
        }
        for agent in item.agents.iter().filter(|a| !a.resume) {
            let outcome = with_busy_retry_over(|| {
                crate::agent_restore::start_over_automatically(
                    crate::agent_restore::Daemon {
                        registry: &registry,
                        state: &state,
                        event_tx: &event_tx,
                    },
                    item.item.clone(),
                    agent.attempt.to_string(),
                )
            })
            .await;
            let result = match outcome.started {
                Some(back) => {
                    started += 1;
                    let held = agent.unit && agent.cwd.is_some();
                    if held {
                        auto.hold_saved_task(
                            &back.agent_id,
                            HeldTask {
                                work: agent.work.clone(),
                                cwd: agent.cwd.clone().unwrap_or_default(),
                                pane_id: back.pane_id.clone(),
                            },
                        );
                    }
                    let mut result = restored(agent, back.agent_id);
                    result.outcome = AutoRestoreOutcomeKind::StartedOver;
                    result.reason = Some(code(RestoreReason::AgentCannotResume));
                    result.message = Some(
                        crate::interrupted_work::restore_reason_sentence(
                            RestoreReason::AgentCannotResume,
                        )
                        .to_string(),
                    );
                    result.saved_task_held = held;
                    result
                }
                None => not_restored(agent, outcome.refused.map(|r| r.reason)),
            };
            auto.update_status(|status| status.outcomes.push(result));
        }
    }
    let settled = crate::launch_records::now_ms();
    auto.update_file(|file| {
        file.phase = AutoRestorePhase::Settled;
        file.settled_ms = Some(settled);
        file.started = started;
        file.stable = started == 0;
    });
    {
        let mut inner = auto.lock();
        inner.guarded.clear();
        if let Some(status) = inner.status.as_mut() {
            status.phase = AutoRestorePhase::Settled;
        }
    }
    tracing::info!(started, "automatic restore: settled");
    if started > 0 {
        tokio::time::sleep(stable_after()).await;
        auto.update_file(|file| file.stable = true);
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

fn not_restored(agent: &Planned, refusal: Option<RestoreRefusal>) -> AutoRestoreOutcome {
    let refusal = refusal.unwrap_or(RestoreRefusal::Unknown);
    AutoRestoreOutcome {
        attempt: agent.attempt.to_string(),
        name: agent.name.clone(),
        outcome: AutoRestoreOutcomeKind::NotRestored,
        reason: Some(code(refusal)),
        message: Some(crate::interrupted_work::restore_refusal_sentence(refusal).to_string()),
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
/// journal and the launch records alone, as the next start would read it
/// (§7.3). A pure function, so the daemon's stop set, a local upgrade
/// prompt and `daemon forecast` agree.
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
    if record.role.is_some() || record.orchestration.is_some() {
        return ComesBack::none(RestoreReason::OrchestrationLater);
    }
    if record.cwd.is_none() {
        return ComesBack::none(if record.cwd_moved_from.is_some() {
            RestoreReason::FolderMoved
        } else {
            RestoreReason::FolderUnknown
        });
    }
    let session = crate::work_journal::latest_session_of(&read.lines, attempt);
    let agent_type = record
        .agent_type
        .clone()
        .or_else(|| session.map(|(_, agent)| agent.clone()))
        .or_else(|| AgentType::from_command(record.command.as_deref()));
    let known = agent_type
        .as_ref()
        .filter(|agent| **agent != AgentType::None);
    let Some(agent) = known else {
        return ComesBack::none(RestoreReason::DefaultShell);
    };
    match crate::agent_registry::spec(agent).resume {
        Some(resume) => match session {
            None => ComesBack::none(RestoreReason::NoSessionId),
            Some((id, _)) if !resume.valid_session_id(id) => {
                ComesBack::none(RestoreReason::SessionIdInvalid)
            }
            Some(_) if record.pid.is_none() || record.pid_start.is_none() => {
                ComesBack::none(RestoreReason::OldProcessUnknown)
            }
            Some(_) => ComesBack::conversation(),
        },
        None => ComesBack::start_over(RestoreReason::AgentCannotResume),
    }
}

/// The daemon's forecast for each of its agents, by agent id. Blocking.
pub fn forecast_agents(
    journal: &crate::work_journal::WorkJournal,
    ids: &[String],
) -> HashMap<String, ComesBack> {
    journal.flush();
    let on = enabled();
    let read = journal.read().unwrap_or_default();
    let launches = journal
        .state_dir()
        .and_then(|dir| crate::launch_records::read_all_with_stats(dir).ok())
        .map(|read| read.records)
        .unwrap_or_default();
    ids.iter()
        .filter_map(|id| {
            let attempt = journal.attempt_id(id.parse().ok()?)?;
            Some((id.clone(), forecast(&read, &launches, &attempt, on)))
        })
        .collect()
}

/// The registry's forecast for agents `ids`; empty for a daemon with no
/// work journal. Blocking.
pub fn forecast_registry(
    registry: &AgentPtyRegistry,
    ids: &[String],
) -> HashMap<String, ComesBack> {
    match registry.work().journal().cloned() {
        Some(journal) => forecast_agents(&journal, ids),
        None => HashMap::new(),
    }
}

/// The agent ids of `ids` that would not come back with their
/// conversations after a restart (decision D5): the ones a stop still
/// refuses for. Blocking.
pub fn not_coming_back(registry: &AgentPtyRegistry, ids: &[String]) -> Vec<String> {
    let Some(journal) = registry.work().journal().cloned() else {
        return ids.to_vec();
    };
    let forecasts = forecast_agents(&journal, ids);
    ids.iter()
        .filter(|id| {
            forecasts.get(*id).map(|f| f.kind)
                != Some(crate::interrupted_work::ComesBackKind::Conversation)
        })
        .cloned()
        .collect()
}

/// The agent ids of `ids` that, by this build's forecast over the local
/// state directory, would not come back with their conversations after a
/// restart (decision D5): the ones a local `daemon stop` still refuses for.
/// Every id when the forecast cannot be read. Blocking.
pub fn not_coming_back_local(state_dir: &Path, ids: &[String]) -> Vec<String> {
    let Ok(forecast) = local_forecast(state_dir) else {
        return ids.to_vec();
    };
    ids.iter()
        .filter(|id| {
            !forecast.agents.iter().any(|agent| {
                agent.id == **id
                    && agent.comes_back.kind == crate::interrupted_work::ComesBackKind::Conversation
            })
        })
        .cloned()
        .collect()
}

/// PRD #1790 decision D11: whether a restart that would stop `at_stake` may
/// go ahead with no one to ask: it stops agents and no orchestration role,
/// and every one comes back with its conversation, by `forecast` (the
/// installed build's) where it names the agent, else by the daemon's own
/// `comes_back`.
pub fn all_come_back(
    at_stake: &crate::daemon_protocol::RestartStopSet,
    forecast: Option<&LocalForecast>,
) -> bool {
    if !at_stake.roles.is_empty() || at_stake.agents.is_empty() {
        return false;
    }
    if forecast.is_some_and(|f| !f.enabled) {
        return false;
    }
    at_stake.agents.iter().all(|agent| {
        let named = forecast
            .and_then(|f| f.agents.iter().find(|a| a.id == agent.id))
            .map(|a| a.comes_back);
        named.or(agent.comes_back).map(|c| c.kind)
            == Some(crate::interrupted_work::ComesBackKind::Conversation)
    })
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
    let on = enabled();
    let read = crate::work_journal::read_journal(state_dir)?;
    let launches = crate::launch_records::read_all_with_stats(state_dir)
        .map(|read| read.records)
        .unwrap_or_default();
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
    let mut agents = Vec::new();
    let mut seen = HashSet::new();
    for (attempt, agent) in started {
        if ended.contains(attempt) || !seen.insert(attempt) {
            continue;
        }
        let live = *live_runs
            .entry(attempt.run())
            .or_insert_with(|| crate::work_journal::run_is_live_in(state_dir, attempt.run()));
        if !live {
            continue;
        }
        let label = launches
            .iter()
            .find(|r| r.attempt == *attempt)
            .and_then(|r| r.name.clone());
        agents.push(LocalForecastAgent {
            id: agent.to_string(),
            label,
            comes_back: forecast(&read, &launches, attempt, on),
        });
    }
    Ok(LocalForecast {
        enabled: on,
        agents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
        }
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
        if let Some(agent) = crate::agent_registry::ALL
            .iter()
            .find(|spec| spec.resume.is_none() && spec.agent_type != AgentType::None)
        {
            assert_eq!(
                automatic_action(cannot, Some(&agent.agent_type)),
                Some(false)
            );
        }
    }

    #[test]
    fn the_store_round_trips_a_run_file_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = store_dir(dir.path()).unwrap();
        write_run_file(&store, &file(AutoRestorePhase::Running)).unwrap();
        let read = read_store(dir.path());
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].phase, AutoRestorePhase::Running);
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(store.join(file_name("r"))).unwrap()).unwrap();
        assert!(value["stopped"].is_null(), "{value}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&store).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
    }
}
