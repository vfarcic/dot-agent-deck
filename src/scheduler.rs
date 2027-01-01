//! Daemon-side scheduler primitive (PRD #127, Phase 1).
//!
//! Pure-data foundation only: cron-expression evaluation, a daemon-side tokio
//! firing loop, skip-if-prior-run-still-active, a manual run-now trigger, and
//! the reload-apply diff that replaces the registered task set from a freshly
//! loaded config. The daemon socket `ReloadSchedules` wiring, the idle
//! carve-out, the spawn primitive, and the UI are separate later tasks and are
//! intentionally NOT implemented here — this module is registered into the
//! crate but kept inert (the daemon does not start the loop yet).
//!
//! **Timezone (PRD #127 Open Q2):** cron expressions are evaluated in **local
//! time** (`chrono::Local`). `0 9 * * MON-FRI` therefore means 09:00 in the
//! host's local zone. A per-schedule `timezone` field is deferred until demand
//! appears (see the PRD).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, LocalResult, NaiveDateTime, SubsecRound, TimeZone};
use cron::Schedule as CronSchedule;
use tokio::sync::oneshot;

use crate::config::ScheduledTask;

// ---------------------------------------------------------------------------
// Notification seam (PRD #126 dependency — soft for development)
// ---------------------------------------------------------------------------

/// Failure-surfacing seam for the scheduler. PRD #126 (agent-driven
/// notifications) is the eventual home for these events; until it lands this
/// trait plus the stderr default impl keep callers from hard-coding a sink.
/// When #126 ships, its channel implements `Notifier` and drops in here with
/// no reshaping of the scheduler callers.
pub trait Notifier: Send + Sync {
    fn notify(&self, event: NotifyEvent);
}

/// A surfaced scheduler event. Kept small and additive: a new variant (spawn
/// errors, mkdir failures) does not touch existing arms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyEvent {
    /// A `[[scheduled_tasks]]` entry (or the whole file) failed to load/parse.
    /// `entry` is the array index when the problem is attributable to a single
    /// entry, `None` for a file-level one.
    ConfigError {
        entry: Option<usize>,
        message: String,
    },
    /// A scheduled fire (cron tick or run-now) was skipped because the prior
    /// run for the same task name has not returned yet.
    SkippedStillRunning { task: String },
    /// PRD #127 M2.1: a fire could not create (`mkdir -p`) its `working_dir`.
    /// The fire is abandoned; other tasks keep running.
    WorkingDirError {
        task: String,
        path: String,
        message: String,
    },
    /// PRD #127 M2.1: a fire created/resolved its `working_dir` but the agent
    /// spawn itself failed. The fire is abandoned; other tasks keep running.
    SpawnFailed { task: String, message: String },
    /// PRD #1885: the fire would have started an orchestration whose commands
    /// and prompts are not approved (never, or not as they now read), so
    /// nothing was started. `message` names the orchestration, the project and
    /// the command that approves it.
    NotApproved { task: String, message: String },
}

/// The stderr line [`StderrNotifier`] prints for a [`NotifyEvent::ConfigError`].
fn config_error_line(entry: Option<usize>, message: &str) -> String {
    match entry {
        Some(i) => format!("[scheduler] config error in scheduled_tasks[{i}]: {message}"),
        None => format!("[scheduler] config error: {message}"),
    }
}

/// Default [`Notifier`] that logs to stderr. Stand-in until the PRD #126
/// notification channel exists; swapped out by passing a different `Notifier`
/// to [`Scheduler::new`].
#[derive(Debug, Default, Clone)]
pub struct StderrNotifier;

impl Notifier for StderrNotifier {
    fn notify(&self, event: NotifyEvent) {
        match event {
            NotifyEvent::ConfigError { entry, message } => {
                eprintln!("{}", config_error_line(entry, &message))
            }
            NotifyEvent::SkippedStillRunning { task } => {
                eprintln!("[scheduler] skipped fire of {task:?}: previous run still active");
            }
            NotifyEvent::WorkingDirError {
                task,
                path,
                message,
            } => {
                eprintln!(
                    "[scheduler] task {task:?}: could not create working_dir {path:?}: {message}"
                );
            }
            NotifyEvent::SpawnFailed { task, message } => {
                eprintln!("[scheduler] task {task:?}: spawn failed: {message}");
            }
            // PRD #1885: also recorded as the task's last fire, which `schedule
            // list` and the TUI's schedule manager show.
            NotifyEvent::NotApproved { task, message } => {
                eprintln!("[scheduler] task {task:?}: refused: {message}");
                crate::schedule_outcome::OutcomeStore::default_location()
                    .record_refusal(&task, &message);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, thiserror::Error)]
pub enum SchedulerError {
    #[error("invalid cron expression {expr:?}: {message}")]
    InvalidCron { expr: String, message: String },
    #[error("no schedule named {0:?}")]
    UnknownTask(String),
}

// ---------------------------------------------------------------------------
// Cron parsing / evaluation
// ---------------------------------------------------------------------------

/// Normalize a user-facing cron expression to the form the `cron` crate
/// expects.
///
/// The `cron` crate requires a 6- or 7-field expression
/// (`sec min hour day-of-month month day-of-week [year]`). Users (and the PRD
/// examples) write the familiar 5-field POSIX form (`0 9 * * MON-FRI`), so a
/// 5-field expression gets a `0` seconds field prepended. 6- and 7-field
/// expressions — including the per-second forms the fast unit tests use — pass
/// through unchanged.
fn normalize_cron_expr(expr: &str) -> String {
    let trimmed = expr.trim();
    if trimmed.split_whitespace().count() == 5 {
        format!("0 {trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Parse a cron expression into a [`CronSchedule`], accepting either the
/// 5-field POSIX form or the 6/7-field form (see [`normalize_cron_expr`]).
pub fn parse_cron(expr: &str) -> Result<CronSchedule, SchedulerError> {
    let normalized = normalize_cron_expr(expr);
    let invalid = |message: String| SchedulerError::InvalidCron {
        expr: expr.to_string(),
        message,
    };
    let schedule = CronSchedule::from_str(&normalized).map_err(|e| invalid(e.to_string()))?;
    // The crate accepts years up to 3000. Every other field's numbers stop at
    // 59, so in an expression that parsed, a larger number than `LAST_YEAR` is
    // in the year field.
    let too_late = normalized
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|digits| digits.parse::<i32>().ok())
        .find(|&number| number > LAST_YEAR);
    match too_late {
        Some(year) => Err(invalid(format!(
            "the year field takes numbers up to {LAST_YEAR} ('{year}' specified)"
        ))),
        None => Ok(schedule),
    }
}

/// The last year an expression can name and a schedule can fire in. The `cron`
/// crate's own limit was 2100 up to 0.17 and is 3000 since; keeping it here
/// keeps the accepted expressions independent of the crate's version.
const LAST_YEAR: i32 = 2100;

/// Validation helper reused by the CLI (`schedule add`, M1.5): returns `Ok(())`
/// for a well-formed cron expression, `Err` with a human-readable message
/// otherwise. Thin wrapper over [`parse_cron`] so the CLI and the scheduler
/// share one definition of "valid".
pub fn validate_cron(expr: &str) -> Result<(), String> {
    parse_cron(expr).map(|_| ()).map_err(|e| e.to_string())
}

/// Whether `schedule` fires at the given instant (second granularity). Lets
/// unit tests drive cron evaluation against constructed instants with no
/// wall-clock waits; the production loop uses the same predicate via
/// [`Scheduler::tick_at`].
pub fn fires_at<Z: TimeZone>(schedule: &CronSchedule, instant: DateTime<Z>) -> bool {
    let local = instant.naive_local();
    local.year() <= LAST_YEAR && schedule.includes(&wall_clock(local))
}

/// The next time `schedule` fires strictly after `after`, in the time zone of
/// `after`, or `None` when it never fires again.
///
/// `chrono` decides which instants a local time stands for, here as in the
/// firing loop. The `cron` crate only steps through local times: its own
/// time-zone search would read the host's zone a second way, through `jiff`.
///
/// A local time that a clock change skips is passed over, and one that it
/// repeats counts in both passes, so the answer is when the firing loop next
/// runs the schedule.
pub fn next_fire<Z: TimeZone>(schedule: &CronSchedule, after: DateTime<Z>) -> Option<DateTime<Z>> {
    let zone = after.timezone();
    let mut start = after.naive_local();
    // In the earlier pass of a repeated time, the later pass of what the clocks
    // have already shown is still to come, so begin as far back as they will go.
    if let [earlier, later] = &instants_at(&zone, &start)[..]
        && after == *earlier
    {
        start -= later.clone().signed_duration_since(earlier);
    }

    let mut next: Option<DateTime<Z>> = None;
    for fire in schedule.after(wall_clock(start)) {
        let local = DateTime::from_timestamp(fire.timestamp().as_second(), 0)?.naive_utc();
        if local.year() > LAST_YEAR {
            break;
        }
        let instants = instants_at(&zone, &local);
        // The clocks show every later local time after they first show this one,
        // so once that is still to come, nothing further on can be sooner.
        let last = instants.first().is_some_and(|first| *first > after);
        let to_come = instants.into_iter().find(|instant| *instant > after);
        next = next.into_iter().chain(to_come).min();
        if last {
            break;
        }
    }
    next
}

/// The instants at which the clocks of `zone` show `local`, earliest first: one,
/// or around a clock change none or two.
///
/// `chrono::Local` cannot be taken at its word here. On Unix it lists the later
/// pass of a repeated hour first, and at the edge of a change it also answers
/// with the offset that has just ended: 02:00 summer time when the clocks went
/// back at that moment, or 02:00 winter time when they went forward.
fn instants_at<Z: TimeZone>(zone: &Z, local: &NaiveDateTime) -> Vec<DateTime<Z>> {
    let mut instants = match zone.from_local_datetime(local) {
        LocalResult::None => vec![],
        LocalResult::Single(only) => vec![only],
        LocalResult::Ambiguous(one, other) => vec![one, other],
    };
    instants.retain(|instant| zone.from_utc_datetime(&instant.naive_utc()).naive_local() == *local);
    instants.sort();
    instants
}

/// A local date and time as the `cron` crate takes it, to the second. It is
/// labelled UTC, which has no daylight-saving changes, so the crate matches and
/// steps through the wall-clock fields and nothing else. A year outside `jiff`'s
/// range becomes the nearest one in it, which is as far from a schedule's years.
fn wall_clock(local: NaiveDateTime) -> jiff::ZonedDateTime {
    let seconds = local.and_utc().timestamp();
    let nearest = if seconds < 0 {
        jiff::Timestamp::MIN
    } else {
        jiff::Timestamp::MAX
    };
    jiff::Timestamp::from_second(seconds)
        .unwrap_or(nearest)
        .to_zoned_datetime(jiff::tz::TimeZone::UTC)
}

// ---------------------------------------------------------------------------
// Callbacks and registered tasks
// ---------------------------------------------------------------------------

/// How one fire went: `Err` with why, when it started nothing.
pub type FireResult = Result<(), String>;

/// The future returned by a task callback. `'static + Send` so it can be moved
/// onto a `tokio::spawn`.
pub type CallbackFuture = Pin<Box<dyn Future<Output = FireResult> + Send + 'static>>;

/// A registered task's body. Invoked on each fire (cron tick or run-now). For
/// the static-prompt case (M2.3) this calls `spawn` once.
pub type Callback = Arc<dyn Fn() -> CallbackFuture + Send + Sync + 'static>;

/// An opaque handle returned by [`Scheduler::register`]. Carries the task name,
/// which is the reuse-registry key (PRD #127) and the run-now / reload key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskHandle {
    pub name: String,
}

/// The fire-affecting fields of a scheduled task, retained on the registered
/// task so a reload can detect when ANY of them changed — not just the cron.
/// The live callback ([`crate::daemon`]'s `make_schedule_callback`) CLONES
/// these values into the `SpawnRequest` it captures, so a prompt-only edit that
/// the diff misses would keep firing the prompt captured at first registration
/// (PRD #127 stale-prompt bug). Comparing the whole struct forces a callback
/// rebuild on any change. `cron` is kept un-normalized so the comparison
/// matches the value written in `schedules.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FireFields {
    cron: String,
    working_dir: String,
    command: Option<String>,
    prompt: String,
    new_tab_per_fire: bool,
    /// Issue #835: the declared spawn shape. Fire-affecting because it decides
    /// WHAT the fire opens, so a shape-only edit
    /// must rebuild the callback. Without it here, `schedule update --shape …`
    /// writes the file, the daemon reloads, this struct still compares equal, and
    /// the old callback keeps firing the old shape until some other field changes
    /// or the daemon restarts — i.e. the headline edit path silently does nothing.
    shape: Option<String>,
}

impl FireFields {
    /// All fire-affecting fields of a freshly-loaded config entry.
    fn from_task(task: &ScheduledTask) -> Self {
        Self {
            cron: task.cron.clone(),
            working_dir: task.working_dir.clone(),
            command: task.command.clone(),
            prompt: task.prompt.clone(),
            new_tab_per_fire: task.new_tab_per_fire,
            shape: task.shape.clone(),
        }
    }

    /// Cron-only fields, for [`Scheduler::register`] (test/non-config callers
    /// that carry a cron but no full [`ScheduledTask`]). The remaining fields
    /// default to empty, so a later config-driven reload of the same name
    /// always reads as changed and re-registers — the safe direction.
    fn from_cron(cron_expr: &str) -> Self {
        Self {
            cron: cron_expr.to_string(),
            working_dir: String::new(),
            command: None,
            prompt: String::new(),
            new_tab_per_fire: false,
            shape: None,
        }
    }
}

struct RegisteredTask {
    name: String,
    /// All fire-affecting fields (incl. the un-normalized cron), retained so
    /// reload-apply can detect ANY change without re-deriving it.
    fire_fields: FireFields,
    schedule: CronSchedule,
    callback: Callback,
    /// Skip-if-prior-run-still-active flag. Set when a fire starts, cleared
    /// when its callback future completes.
    running: Arc<AtomicBool>,
}

// ---------------------------------------------------------------------------
// Reload diff
// ---------------------------------------------------------------------------

/// What a reload changed about the registered task set. Returned by
/// [`Scheduler::reload_apply`] so the caller (the daemon's future
/// `ReloadSchedules` handler) can log/surface the delta. Pure data.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReloadDiff {
    /// Newly registered task names.
    pub added: Vec<String>,
    /// Task names removed (no longer in the config, or now disabled).
    pub removed: Vec<String>,
    /// Task names whose fire-affecting config changed — cron, prompt,
    /// working_dir, command, new_tab_per_fire or shape
    /// (re-registered in place).
    pub updated: Vec<String>,
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

/// The daemon-side scheduler. Holds the registered tasks and evaluates them
/// against local time. The map is guarded by a plain `std::sync::Mutex` — it is
/// only ever held for brief map operations, never across an `.await`, so it is
/// safe to call from both sync (`run_now`, `reload_apply`) and async (the
/// firing loop) contexts.
pub struct Scheduler {
    tasks: Mutex<HashMap<String, Arc<RegisteredTask>>>,
    notifier: Arc<dyn Notifier>,
    /// Issue #887: how many times the registered task SET has changed since this
    /// daemon came up. Read by [`Self::revision`]; see it for what the number is
    /// for and what it deliberately is not.
    revision: AtomicU64,
}

impl Scheduler {
    /// Construct a scheduler that surfaces failures through `notifier`.
    pub fn new(notifier: Arc<dyn Notifier>) -> Self {
        Self {
            tasks: Mutex::new(HashMap::new()),
            notifier,
            revision: AtomicU64::new(0),
        }
    }

    /// Convenience constructor wiring the stderr stand-in notifier (PRD #126
    /// not yet available).
    pub fn with_stderr_notifier() -> Self {
        Self::new(Arc::new(StderrNotifier))
    }

    /// Register a task under `name` firing on `cron_expr`, invoking `callback`
    /// on each fire. Returns a [`TaskHandle`]; replaces any existing task with
    /// the same name. Errors if the cron expression is invalid.
    pub fn register(
        &self,
        name: impl Into<String>,
        cron_expr: &str,
        callback: Callback,
    ) -> Result<TaskHandle, SchedulerError> {
        let name = name.into();
        let task = Arc::new(self.build_task(&name, FireFields::from_cron(cron_expr), callback)?);
        self.tasks
            .lock()
            .expect("scheduler task map poisoned")
            .insert(name.clone(), task);
        // Issue #887: the task set moved. Unconditional here — `register`
        // replaces any same-named task, and a replacement is a change to what
        // the set fires even when the count is unchanged.
        self.revision.fetch_add(1, Ordering::SeqCst);
        Ok(TaskHandle { name })
    }

    fn build_task(
        &self,
        name: &str,
        fire_fields: FireFields,
        callback: Callback,
    ) -> Result<RegisteredTask, SchedulerError> {
        let schedule = parse_cron(&fire_fields.cron)?;
        Ok(RegisteredTask {
            name: name.to_string(),
            fire_fields,
            schedule,
            callback,
            running: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Number of currently-registered tasks.
    pub fn len(&self) -> usize {
        self.tasks
            .lock()
            .expect("scheduler task map poisoned")
            .len()
    }

    /// Whether any task is registered. The daemon's idle carve-out (a later
    /// task) will consult this to decide whether a schedule keeps it alive.
    pub fn is_empty(&self) -> bool {
        self.tasks
            .lock()
            .expect("scheduler task map poisoned")
            .is_empty()
    }

    /// Whether a task with `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.tasks
            .lock()
            .expect("scheduler task map poisoned")
            .contains_key(name)
    }

    /// Names of all currently-registered tasks, sorted. Since the daemon only
    /// registers ENABLED tasks (and `reload_apply` drops disabled ones), this
    /// is the set of live enabled task names — what the `ReloadSchedules`
    /// handler echoes back to the caller.
    pub fn registered_names(&self) -> Vec<String> {
        let tasks = self.tasks.lock().expect("scheduler task map poisoned");
        let mut names: Vec<String> = tasks.keys().cloned().collect();
        names.sort();
        names
    }

    /// Issue #887: a monotonic counter that moves whenever the registered task
    /// set changes.
    ///
    /// **It exists so a client can notice that the daemon's PROJECT list may
    /// have moved.** `crate::project_resolve` seeds that list from four places,
    /// one of which is [`Self::registered_working_dirs`] — so registering a
    /// schedule in a directory the daemon has nothing else running in adds a
    /// project. The desktop's re-list key is built from what it can observe, and
    /// **no schedule data reaches the desktop at all**: `schedule` appears
    /// nowhere in its types and its snapshot has no field for one. The picker
    /// therefore could not re-list in response, and the project stayed missing
    /// until the user pressed Refresh.
    ///
    /// **One integer, and that is the point.** The alternative — putting the
    /// directories themselves on the wire — would leak schedule contents to a
    /// surface that shows none. A client can tell "this changed" from "this did
    /// not" without being told what changed.
    ///
    /// **Conservative, never under-counting.** It counts task-set MUTATIONS, not
    /// working-directory changes, so a prompt-only edit moves it and costs one
    /// re-list that answers with the same projects. That is the safe direction:
    /// a revision that moves when it need not costs a rare, user-initiated
    /// round trip, while one that fails to move is the bug this closes. A
    /// reload that changes nothing does NOT move it — see
    /// [`Self::reload_apply`].
    ///
    /// **Per daemon process, and comparable only against itself.** It starts at
    /// 0 on every start, so it says nothing across a restart — which costs
    /// nothing, because a restart is a new connection and the client's key
    /// already carries the connection status.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::SeqCst)
    }

    /// PRD #819 M3: the `working_dir` of every currently-registered task,
    /// deduplicated and sorted.
    ///
    /// One of the four seeds the daemon's project enumeration draws on, and the
    /// one whose source outlives the daemon process — a schedule is reloaded
    /// from `schedules.toml` on the next start, while live agents and the
    /// orchestrations built out of them are gone. Every value here is a
    /// **candidate**, not a project: a scheduled task's working directory need
    /// not hold a `.dot-agent-deck.toml` at all, so `crate::project_resolve`
    /// revalidates each one before it is offered.
    ///
    /// Empty strings are dropped rather than returned: `Scheduler::register`
    /// builds its `FireFields` from a cron expression alone, so a task
    /// registered through that path (tests, and the schedule-only harnesses)
    /// carries no working directory.
    pub fn registered_working_dirs(&self) -> Vec<String> {
        let tasks = self.tasks.lock().expect("scheduler task map poisoned");
        let mut dirs: Vec<String> = tasks
            .values()
            .map(|t| t.fire_fields.working_dir.clone())
            .filter(|d| !d.is_empty())
            .collect();
        dirs.sort();
        dirs.dedup();
        dirs
    }

    /// Surface a batch of config load/parse errors through the notifier. Used
    /// by the daemon's startup load and `ReloadSchedules` handler so a
    /// malformed entry is reported (never silently swallowed) without the
    /// caller needing access to the notifier directly.
    pub fn report_config_errors(&self, errors: &[crate::config::ScheduleLoadError]) {
        for e in errors {
            self.notifier.notify(NotifyEvent::ConfigError {
                entry: e.entry,
                message: e.message.clone(),
            });
        }
    }

    /// Fire any task whose schedule includes `now` (second granularity),
    /// honoring skip-if-running. Returns the names that actually started. The
    /// production loop ([`Scheduler::run`]) calls this once per second with
    /// `Local::now()`; tests call it with constructed instants, so no
    /// wall-clock wait is needed to exercise firing.
    pub fn tick_at(&self, now: DateTime<Local>) -> Vec<String> {
        let due: Vec<Arc<RegisteredTask>> = {
            let tasks = self.tasks.lock().expect("scheduler task map poisoned");
            tasks
                .values()
                .filter(|t| fires_at(&t.schedule, now))
                .cloned()
                .collect()
        };
        let mut fired = Vec::new();
        for task in due {
            if self.fire(&task).is_some() {
                fired.push(task.name.clone());
            }
        }
        fired
    }

    /// Manually fire `name` immediately, honoring the same skip-if-running rule
    /// as a cron tick. Returns `Ok(true)` if the run started, `Ok(false)` if it
    /// was skipped because the prior run is still active, `Err` if no such task.
    pub fn run_now(&self, name: &str) -> Result<bool, SchedulerError> {
        self.run_now_reporting(name).map(|fired| fired.is_some())
    }

    /// [`Self::run_now`], answering for a run that started where its result
    /// will arrive, so the caller can say that nothing was started and why.
    /// A run that ended without one (it panicked) drops the sender.
    pub fn run_now_reporting(
        &self,
        name: &str,
    ) -> Result<Option<oneshot::Receiver<FireResult>>, SchedulerError> {
        let task = {
            let tasks = self.tasks.lock().expect("scheduler task map poisoned");
            tasks.get(name).cloned()
        };
        match task {
            Some(task) => Ok(self.fire(&task)),
            None => Err(SchedulerError::UnknownTask(name.to_string())),
        }
    }

    /// Start a task's callback if the prior run has finished. Returns where the
    /// run's result will arrive, or `None` when it was skipped. Requires a
    /// tokio runtime (the callback future is spawned); the daemon loop and
    /// `#[tokio::test]` both provide one.
    fn fire(&self, task: &Arc<RegisteredTask>) -> Option<oneshot::Receiver<FireResult>> {
        // Atomically claim the running slot: swap returns the *previous* value,
        // so `true` means a prior run is still active → skip and notify.
        if task.running.swap(true, Ordering::SeqCst) {
            self.notifier.notify(NotifyEvent::SkippedStillRunning {
                task: task.name.clone(),
            });
            return None;
        }
        let callback = task.callback.clone();
        let running = task.running.clone();
        let (report, reported) = oneshot::channel();
        tokio::spawn(async move {
            // PRD #127 B2: clear the running flag on scope exit via a drop
            // guard, so a callback PANIC (which would otherwise skip the
            // `store(false)`) can't leave the task permanently "running" and
            // silently skip every future fire for the daemon's lifetime.
            struct RunningGuard(Arc<AtomicBool>);
            impl Drop for RunningGuard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let guard = RunningGuard(running);
            let result = callback().await;
            // Before the result is out, so a run asked for in answer to it is
            // not skipped.
            drop(guard);
            let _ = report.send(result);
        });
        Some(reported)
    }

    /// Replace the registered task set to match `desired` (a freshly-loaded
    /// config), building each task's callback via `make_callback`. Disabled
    /// entries are treated as absent (removed). Returns a [`ReloadDiff`]
    /// describing the delta. Invalid cron expressions in `desired` are surfaced
    /// through the notifier and skipped — a single bad entry never aborts the
    /// reload.
    ///
    /// This is the pure reload-apply logic only. The daemon's socket
    /// `ReloadSchedules` handler (a later task) will load the config and call
    /// this; nothing here touches the socket.
    pub fn reload_apply<F>(&self, desired: &[ScheduledTask], mut make_callback: F) -> ReloadDiff
    where
        F: FnMut(&ScheduledTask) -> Callback,
    {
        let mut diff = ReloadDiff::default();
        let mut tasks = self.tasks.lock().expect("scheduler task map poisoned");

        let desired_enabled: Vec<&ScheduledTask> = desired.iter().filter(|t| t.enabled).collect();
        let desired_names: HashSet<&str> =
            desired_enabled.iter().map(|t| t.name.as_str()).collect();

        // Remove tasks no longer desired (deleted from config or disabled).
        let to_remove: Vec<String> = tasks
            .keys()
            .filter(|name| !desired_names.contains(name.as_str()))
            .cloned()
            .collect();
        for name in to_remove {
            tasks.remove(&name);
            diff.removed.push(name);
        }

        // Add new tasks and re-register ones whose fire-affecting config
        // changed. The guard compares ALL fire-affecting fields (cron, prompt,
        // working_dir, command, new_tab_per_fire, shape), not
        // just the cron — a
        // prompt-only edit must rebuild the callback so the next fire delivers
        // the new prompt rather than the value captured at first registration
        // (PRD #127 stale-prompt bug).
        for task in desired_enabled {
            let fire_fields = FireFields::from_task(task);
            match tasks.get(&task.name) {
                Some(existing) if existing.fire_fields == fire_fields => {
                    // Unchanged: keep the live task (preserves its running flag).
                }
                existing => {
                    // PRD #127 C4: a task that REMAINS present (same name) but
                    // whose cron/fields changed must keep its running flag, or
                    // a reload while it is mid-run resets the flag to false and
                    // the next tick fires it again → a brief double-fire.
                    let preserved_running = existing.map(|e| e.running.clone());
                    let is_update = preserved_running.is_some();
                    match self.build_task(&task.name, fire_fields, make_callback(task)) {
                        Ok(mut built) => {
                            if let Some(running) = preserved_running {
                                built.running = running;
                            }
                            tasks.insert(task.name.clone(), Arc::new(built));
                            if is_update {
                                diff.updated.push(task.name.clone());
                            } else {
                                diff.added.push(task.name.clone());
                            }
                        }
                        Err(e) => {
                            self.notifier.notify(NotifyEvent::ConfigError {
                                entry: None,
                                message: e.to_string(),
                            });
                        }
                    }
                }
            }
        }

        // Issue #887: one bump for the whole reload, and only when something
        // actually moved. A no-op reload — the common case when some other
        // schedule field is edited, or when `ReloadSchedules` is sent
        // speculatively — leaves the revision alone, so a client keyed on it
        // does not re-list for nothing. Still holding the task-map lock, so the
        // bump cannot be observed before the set it describes.
        if !diff.added.is_empty() || !diff.removed.is_empty() || !diff.updated.is_empty() {
            self.revision.fetch_add(1, Ordering::SeqCst);
        }

        diff
    }

    /// The daemon-side firing loop. Wakes ~twice a second and evaluates EVERY
    /// whole second in `(last_evaluated, now]` against local time, so a late
    /// wake-up (loop stall, brief process suspend) does not silently drop a due
    /// fire — and each second is evaluated exactly once (no double-fire).
    /// Catch-up is capped (see [`catchup_seconds`]) so resuming from a long
    /// sleep doesn't replay hours of ticks at once.
    ///
    /// **DST / local-time tradeoff (PRD #127, accepted):** cron is evaluated in
    /// local time, so at a DST transition a fire may be skipped (spring-forward
    /// hour never occurs) or run twice (fall-back hour repeats). This is the
    /// documented local-time tradeoff — there is intentionally no timezone
    /// handling. See `docs/scheduled-tasks.md`.
    pub async fn run(self: Arc<Self>) {
        let mut last_evaluated: Option<DateTime<Local>> = None;
        loop {
            for second in seconds_to_evaluate(&mut last_evaluated, Local::now()) {
                self.tick_at(second);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// Maximum number of missed whole seconds the firing loop will replay on a
/// single late wake-up (PRD #127 N1). Bounds catch-up after a long stall /
/// suspend so the daemon doesn't fire a backlog of hours at once.
const MAX_CATCHUP_SECONDS: i64 = 60;

/// One wake-up of the firing loop at `now`: the whole seconds to evaluate, with
/// `last_evaluated` moved on to the current one.
fn seconds_to_evaluate<Z: TimeZone>(
    last_evaluated: &mut Option<DateTime<Z>>,
    now: DateTime<Z>,
) -> Vec<DateTime<Z>> {
    // Not `with_nanosecond(0)`: it goes through the local time, and has no answer
    // in an hour that a clock change repeats.
    let this_second = now.trunc_subsecs(0);
    let prev = last_evaluated.replace(this_second.clone());
    catchup_seconds(prev, this_second, MAX_CATCHUP_SECONDS)
}

/// The whole seconds the firing loop should evaluate this wake-up, given the
/// previously-evaluated second `prev` and the current second `now`:
///
/// - `prev == None` (first tick) → just `[now]`.
/// - `now > prev` → every second in `(prev, now]`, capped to the most recent
///   `max` (a long gap doesn't replay everything).
/// - `now <= prev` (same second, or the clock went backwards) → `[]` — never
///   re-fire a second already evaluated.
///
/// Pure so the late-tick / dedup policy is unit-testable without wall-clock.
fn catchup_seconds<Z: TimeZone>(
    prev: Option<DateTime<Z>>,
    now: DateTime<Z>,
    max: i64,
) -> Vec<DateTime<Z>> {
    let Some(prev) = prev else {
        return vec![now];
    };
    let gap = now.clone().signed_duration_since(prev).num_seconds();
    if gap <= 0 {
        return Vec::new();
    }
    let first_offset = gap.min(max);
    (0..first_offset)
        .rev()
        .map(|back| now.clone() - chrono::Duration::seconds(back))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{FixedOffset, NaiveDate};
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::Notify;

    fn local_at(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    /// A callback that bumps a counter each time it fires.
    fn counting_callback(counter: Arc<AtomicUsize>) -> Callback {
        Arc::new(move || {
            let counter = counter.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
        })
    }

    // scheduler/cron/001 — a known cron fires on a matching instant and not on
    // a non-matching one. Drives the pure evaluator with no wall-clock wait.
    #[test]
    fn cron_fires_on_matching_instant_only() {
        // 09:00 every weekday (5-field POSIX form gets a `0` seconds prefix).
        let schedule = parse_cron("0 9 * * MON-FRI").unwrap();
        // 2026-06-08 is a Monday.
        let monday_0900 = local_at(2026, 6, 8, 9, 0, 0);
        let monday_0901 = local_at(2026, 6, 8, 9, 1, 0);
        // 2026-06-06 is a Saturday.
        let saturday_0900 = local_at(2026, 6, 6, 9, 0, 0);

        assert!(fires_at(&schedule, monday_0900), "should fire Mon 09:00");
        assert!(!fires_at(&schedule, monday_0901), "should not fire 09:01");
        assert!(!fires_at(&schedule, saturday_0900), "should not fire Sat");
    }

    /// A zone whose clocks change twice in 2026, at the instants
    /// `changes` names, between `WINTER` and `SUMMER` hours east of UTC. A type of
    /// its own, so that these tests do not depend on the host's zone.
    ///
    /// `LIKE_LOCAL` makes it read local times as `chrono::Local` does on Unix: the
    /// later pass of a repeated hour comes first, and each offset also answers for
    /// the local time at which it has just ended, which is not a real instant.
    #[derive(Debug, Clone, Copy)]
    struct Zone2026<const WINTER: i32, const SUMMER: i32, const LIKE_LOCAL: bool>;

    /// New York: an hour forward on 2026-03-08, an hour back on 2026-11-01.
    type NewYork2026<const LIKE_LOCAL: bool> = Zone2026<-5, -4, LIKE_LOCAL>;

    impl<const WINTER: i32, const SUMMER: i32, const LIKE_LOCAL: bool>
        Zone2026<WINTER, SUMMER, LIKE_LOCAL>
    {
        /// The instants of the two changes, in UTC.
        fn changes() -> [NaiveDateTime; 2] {
            let at = |month, day, hour| {
                NaiveDate::from_ymd_opt(2026, month, day)
                    .and_then(|date| date.and_hms_opt(hour, 0, 0))
                    .unwrap()
            };
            if WINTER == -5 {
                [at(3, 8, 7), at(11, 1, 6)]
            } else {
                [at(3, 29, 1), at(10, 25, 1)]
            }
        }
    }

    impl<const WINTER: i32, const SUMMER: i32, const LIKE_LOCAL: bool> TimeZone
        for Zone2026<WINTER, SUMMER, LIKE_LOCAL>
    {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Self
        }
        fn offset_from_local_date(&self, date: &NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&date.and_time(chrono::NaiveTime::MIN))
        }
        fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> LocalResult<FixedOffset> {
            let stands = |hours: i32| {
                let offset = FixedOffset::east_opt(hours * 3600).unwrap();
                let utc = *local - offset;
                let just_ended = utc - chrono::Duration::seconds(1);
                (self.offset_from_utc_datetime(&utc) == offset
                    || LIKE_LOCAL && self.offset_from_utc_datetime(&just_ended) == offset)
                    .then_some(offset)
            };
            match (stands(SUMMER), stands(WINTER)) {
                (Some(summer), Some(winter)) if LIKE_LOCAL => {
                    LocalResult::Ambiguous(winter, summer)
                }
                (Some(summer), Some(winter)) => LocalResult::Ambiguous(summer, winter),
                (Some(only), None) | (None, Some(only)) => LocalResult::Single(only),
                (None, None) => LocalResult::None,
            }
        }
        fn offset_from_utc_date(&self, date: &NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&date.and_time(chrono::NaiveTime::MIN))
        }
        fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
            let [forward, back] = Self::changes();
            let summer = (forward..back).contains(utc);
            FixedOffset::east_opt(if summer { SUMMER } else { WINTER } * 3600).unwrap()
        }
    }

    fn next_in<Z: TimeZone<Offset = FixedOffset>>(zone: Z, cron: &str, after: &str) -> String {
        let after = DateTime::parse_from_rfc3339(after)
            .unwrap()
            .with_timezone(&zone);
        match next_fire(&parse_cron(cron).unwrap(), after) {
            Some(next) => next.to_rfc3339(),
            None => "never".to_string(),
        }
    }

    // The expected times are the answers `cron` 0.17.1 gave, so an update of
    // the crate cannot move a user's schedule unnoticed.
    #[test]
    fn next_fire_keeps_its_answers_across_cron_crate_versions() {
        for (cron, after, expected) in [
            (
                "0 9 * * MON-FRI",
                "2026-06-05T09:00:00-04:00",
                "2026-06-08T09:00:00-04:00",
            ),
            // Day-of-month and day-of-week must both match.
            (
                "0 9 1 * MON",
                "2026-01-01T00:00:00-05:00",
                "2026-06-01T09:00:00-04:00",
            ),
            ("0 9 31 2 *", "2026-01-01T00:00:00-05:00", "never"),
            (
                "0 0 29 2 *",
                "2026-01-01T00:00:00-05:00",
                "2028-02-29T00:00:00-05:00",
            ),
            (
                "@weekly",
                "2026-06-05T09:00:00-04:00",
                "2026-06-07T00:00:00-04:00",
            ),
            (
                "0 0 9 1 1 ? 2030/4",
                "2026-01-01T00:00:00-05:00",
                "2030-01-01T09:00:00-05:00",
            ),
            // The same local time on either side of a clock change.
            (
                "0 9 * * *",
                "2026-03-07T15:00:00-05:00",
                "2026-03-08T09:00:00-04:00",
            ),
            (
                "0 9 * * *",
                "2026-10-31T16:00:00-04:00",
                "2026-11-01T09:00:00-05:00",
            ),
            // 02:00 to 03:00 does not exist on 2026-03-08.
            (
                "30 2 * * *",
                "2026-03-08T00:00:00-05:00",
                "2026-03-09T02:30:00-04:00",
            ),
            (
                "*/30 * * * *",
                "2026-03-08T01:30:00-05:00",
                "2026-03-08T03:00:00-04:00",
            ),
            // 01:00 to 02:00 happens twice on 2026-11-01.
            (
                "30 1 * * *",
                "2026-11-01T01:30:00-04:00",
                "2026-11-01T01:30:00-05:00",
            ),
            (
                "0,30 * * * *",
                "2026-11-01T01:30:00-04:00",
                "2026-11-01T01:00:00-05:00",
            ),
            (
                "30 1 * * *",
                "2026-11-01T01:30:00-05:00",
                "2026-11-02T01:30:00-05:00",
            ),
        ] {
            let case = format!("{cron:?} after {after}");
            assert_eq!(
                next_in(NewYork2026::<false> {}, cron, after),
                expected,
                "{case}"
            );
            assert_eq!(
                next_in(NewYork2026::<true> {}, cron, after),
                expected,
                "{case}, later pass listed first"
            );
        }
    }

    /// The runs the firing loop starts between two instants, waking up every
    /// half second a little after the whole and the half, as the daemon does.
    fn runs_in<Z: TimeZone<Offset = FixedOffset>>(
        zone: Z,
        cron: &str,
        from: &str,
        to: &str,
    ) -> Vec<String> {
        let schedule = parse_cron(cron).unwrap();
        let at = |instant: &str| {
            DateTime::parse_from_rfc3339(instant)
                .unwrap()
                .with_timezone(&zone)
        };
        let mut now = at(from) + chrono::Duration::milliseconds(120);
        let to = at(to);
        let mut last_evaluated = None;
        let mut runs = Vec::new();
        while now < to {
            for second in seconds_to_evaluate(&mut last_evaluated, now) {
                if fires_at(&schedule, second) {
                    runs.push(second.to_rfc3339());
                }
            }
            now += chrono::Duration::milliseconds(500);
        }
        runs
    }

    // Issue #3129: the loop dropped nearly every run of the repeated hour.
    #[test]
    fn the_firing_loop_runs_schedules_in_both_passes_of_a_repeated_hour() {
        let new_york = |cron| {
            let (from, to) = ("2026-11-01T00:00:00-04:00", "2026-11-01T03:30:00-05:00");
            let runs = runs_in(NewYork2026::<true> {}, cron, from, to);
            assert_eq!(runs_in(NewYork2026::<false> {}, cron, from, to), runs);
            runs
        };
        // The control: an hour that happens once.
        assert_eq!(new_york("30 2 * * *"), ["2026-11-01T02:30:00-05:00"]);
        assert_eq!(
            new_york("30 1 * * *"),
            ["2026-11-01T01:30:00-04:00", "2026-11-01T01:30:00-05:00"]
        );
        assert_eq!(
            new_york("0 * * * *"),
            [
                "2026-11-01T00:00:00-04:00",
                "2026-11-01T01:00:00-04:00",
                "2026-11-01T01:00:00-05:00",
                "2026-11-01T02:00:00-05:00",
                "2026-11-01T03:00:00-05:00",
            ]
        );
    }

    /// Checks `next_fire` from every quarter of an hour around each of `changes`
    /// against the first later minute at which the schedule fires.
    fn assert_next_fire_is_the_next_run<Z: TimeZone>(zone: Z, changes: &[NaiveDateTime]) {
        for cron in [
            "30 1 * * *",
            "0 1 * * *",
            "0 2 * * *",
            "30 2 * * *",
            "0 3 * * *",
            "0 * * * *",
            "0,30 * * * *",
            "45 1,2 * * *",
            "15 1 * * *",
        ] {
            let schedule = parse_cron(cron).unwrap();
            for change in changes {
                for quarter in -20..20 {
                    let after =
                        zone.from_utc_datetime(change) + chrono::Duration::minutes(15 * quarter);
                    let run = (1..3 * 24 * 60)
                        .map(|minutes| after.clone() + chrono::Duration::minutes(minutes))
                        .find(|minute| fires_at(&schedule, minute.clone()));
                    let case = format!("{cron:?} after {after:?}");
                    // Compared with the offset, which `==` on the dates ignores.
                    assert_eq!(
                        next_fire(&schedule, after).map(|next| next.to_rfc3339()),
                        run.map(|run| run.to_rfc3339()),
                        "{case}"
                    );
                }
            }
        }
    }

    // Issue #3129: the listed next run could be the later pass of a repeated
    // hour, or a local time that the clock change skips.
    #[test]
    fn next_fire_is_the_next_run_around_a_clock_change() {
        let changes = NewYork2026::<true>::changes();
        assert_next_fire_is_the_next_run(Zone2026::<-5, -4, false>, &changes);
        assert_next_fire_is_the_next_run(Zone2026::<-5, -4, true>, &changes);
    }

    // Issue #3129: where clocks go back two hours, a sooner run was missed.
    #[test]
    fn next_fire_is_the_next_run_around_a_two_hour_clock_change() {
        // Antarctica/Troll.
        let changes = Zone2026::<0, 2, true>::changes();
        assert_next_fire_is_the_next_run(Zone2026::<0, 2, false>, &changes);
        assert_next_fire_is_the_next_run(Zone2026::<0, 2, true>, &changes);
    }

    // The same with `chrono::Local` itself. It reaches the changes only on a host
    // whose clocks change; `TZ=America/New_York` in the environment makes it one.
    #[test]
    fn next_fire_is_the_next_run_in_the_host_zone() {
        let hour = |hours| {
            NaiveDate::from_ymd_opt(2026, 1, 1)
                .unwrap()
                .and_time(chrono::NaiveTime::MIN)
                + chrono::Duration::hours(hours)
        };
        let offset = |at: NaiveDateTime| *Local.from_utc_datetime(&at).offset();
        let mut changes: Vec<_> = (1..365 * 24)
            .map(hour)
            .filter(|&at| offset(at) != offset(at - chrono::Duration::hours(1)))
            .collect();
        eprintln!("clock changes of 2026 in this zone: {changes:?}");
        changes.push(hour(12));
        assert_next_fire_is_the_next_run(Local, &changes);
    }

    #[test]
    fn fires_at_matches_local_time_in_both_passes_of_a_repeated_hour() {
        let schedule = parse_cron("30 1 * * *").unwrap();
        let at = |instant: &str| {
            DateTime::parse_from_rfc3339(instant)
                .unwrap()
                .with_timezone(&NewYork2026::<true> {})
        };
        assert!(fires_at(&schedule, at("2026-11-01T01:30:00-04:00")));
        assert!(fires_at(&schedule, at("2026-11-01T01:30:00-05:00")));
        assert!(!fires_at(&schedule, at("2026-11-01T02:30:00-05:00")));
        // A fraction of a second does not stop it.
        assert!(fires_at(&schedule, at("2026-06-08T01:30:00.4-04:00")));
    }

    // `cron` 0.18 raised its own last year from 2100 to 3000.
    #[test]
    fn schedules_still_end_with_the_year_2100() {
        for accepted in [
            "0 0 0 1 1 ? 2100",
            "0 0 0 1 1 ? 2024/4",
            "0 0 0 1 1 ? 1970-2100",
        ] {
            assert!(validate_cron(accepted).is_ok(), "{accepted}");
        }
        for refused in [
            "0 0 0 1 1 ? 2101",
            "0 0 0 1 1 ? 2050,2150",
            "0 0 0 1 1 ? 2024-2150/4",
            "0 0 0 1 1 ? */2500",
            // Fields need no space between them.
            "0 0 0 1 1 *2150",
        ] {
            let error = validate_cron(refused).expect_err(refused);
            assert!(error.contains("up to 2100"), "{refused}: {error}");
        }

        assert_eq!(
            next_in(
                NewYork2026::<false> {},
                "0 0 0 1 1 ? 2099/2",
                "2099-01-02T00:00:00-05:00"
            ),
            "never"
        );
        let daily = parse_cron("0 0 * * *").unwrap();
        // The first date `chrono` can hold lies before the first of `jiff`'s.
        assert_eq!(
            next_fire(&daily, DateTime::<chrono::Utc>::MIN_UTC),
            DateTime::from_timestamp(0, 0)
        );
        let midnight = |year| local_at(year, 1, 1, 0, 0, 0);
        assert!(fires_at(&daily, midnight(2100)));
        assert!(!fires_at(&daily, midnight(2101)));
    }

    // scheduler/cron/002 — an overrunning callback causes the next fire to be
    // skipped and a skip event to be recorded.
    #[tokio::test]
    async fn skip_if_prior_run_still_active() {
        // Notifier that records the events it receives.
        #[derive(Default)]
        struct RecordingNotifier {
            events: Mutex<Vec<NotifyEvent>>,
        }
        impl Notifier for RecordingNotifier {
            fn notify(&self, event: NotifyEvent) {
                self.events.lock().unwrap().push(event);
            }
        }

        let notifier = Arc::new(RecordingNotifier::default());
        let scheduler = Scheduler::new(notifier.clone());

        // The first run blocks until we release it, so it is still "running"
        // when the second fire is attempted.
        let release = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        let fire_count = Arc::new(AtomicUsize::new(0));
        let cb: Callback = {
            let release = release.clone();
            let started = started.clone();
            let fire_count = fire_count.clone();
            Arc::new(move || {
                let release = release.clone();
                let started = started.clone();
                let fire_count = fire_count.clone();
                Box::pin(async move {
                    fire_count.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    release.notified().await;
                    Ok(())
                })
            })
        };
        scheduler.register("overrun", "* * * * * *", cb).unwrap();

        // First fire starts and parks on `release`.
        assert!(scheduler.run_now("overrun").unwrap(), "first fire starts");
        started.notified().await;

        // Second fire while the first is still active → skipped.
        assert!(
            !scheduler.run_now("overrun").unwrap(),
            "second fire skipped while first still active"
        );

        // A skip event was recorded.
        let events = notifier.events.lock().unwrap().clone();
        assert_eq!(
            events,
            vec![NotifyEvent::SkippedStillRunning {
                task: "overrun".to_string()
            }]
        );

        // Only the first callback actually ran.
        assert_eq!(fire_count.load(Ordering::SeqCst), 1);

        // Release the first run; a subsequent fire is allowed again.
        release.notify_one();
        // Give the spawned future a chance to clear the running flag.
        for _ in 0..50 {
            if !scheduler
                .tasks
                .lock()
                .unwrap()
                .get("overrun")
                .unwrap()
                .running
                .load(Ordering::SeqCst)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            scheduler.run_now("overrun").unwrap(),
            "fire allowed again after prior run finished"
        );
    }

    // scheduler/cron/003 — run-now fires immediately without waiting for the
    // next cron tick.
    #[tokio::test]
    async fn run_now_fires_immediately() {
        let scheduler = Scheduler::with_stderr_notifier();
        let counter = Arc::new(AtomicUsize::new(0));
        // A schedule that would not naturally fire for a long time (yearly).
        scheduler
            .register("manual", "0 0 0 1 1 *", counting_callback(counter.clone()))
            .unwrap();

        assert_eq!(counter.load(Ordering::SeqCst), 0);
        assert!(scheduler.run_now("manual").unwrap());

        // Wait for the spawned callback to run.
        for _ in 0..50 {
            if counter.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "run-now fired the callback"
        );
    }

    /// PRD #2828: a run that starts nothing says why to whoever asked for it,
    /// and by then the task may run again.
    #[tokio::test]
    async fn run_now_reports_a_run_that_started_nothing() {
        let scheduler = Scheduler::with_stderr_notifier();
        let refused: Callback =
            Arc::new(|| Box::pin(async { Err("the folder is on the network".to_string()) }));
        scheduler.register("refused", "0 0 1 1 *", refused).unwrap();
        for _ in 0..2 {
            let report = scheduler
                .run_now_reporting("refused")
                .unwrap()
                .expect("not skipped");
            assert_eq!(
                report.await.unwrap(),
                Err("the folder is on the network".to_string())
            );
        }
    }

    #[test]
    fn run_now_unknown_task_errors() {
        let scheduler = Scheduler::with_stderr_notifier();
        assert!(matches!(
            scheduler.run_now("nope"),
            Err(SchedulerError::UnknownTask(_))
        ));
    }

    // scheduler/cli/001 (validation portion) — the cron validation helper
    // accepts well-formed expressions (5-field and 6-field) and rejects
    // malformed ones.
    #[test]
    fn validate_cron_accepts_and_rejects() {
        assert!(validate_cron("0 9 * * MON-FRI").is_ok(), "5-field POSIX");
        assert!(
            validate_cron("*/30 * * * * *").is_ok(),
            "6-field per-second"
        );
        assert!(validate_cron("0 9 * * *").is_ok(), "5-field daily");

        assert!(validate_cron("not a cron").is_err());
        assert!(validate_cron("99 9 * * *").is_err(), "minute out of range");
        assert!(validate_cron("").is_err());
    }

    #[test]
    fn normalize_prepends_seconds_for_five_field() {
        assert_eq!(normalize_cron_expr("0 9 * * MON-FRI"), "0 0 9 * * MON-FRI");
        assert_eq!(normalize_cron_expr("*/5 * * * * *"), "*/5 * * * * *");
        assert_eq!(normalize_cron_expr("  0 9 * * *  "), "0 0 9 * * *");
    }

    #[test]
    fn reload_apply_diffs_added_removed_updated() {
        let scheduler = Scheduler::with_stderr_notifier();
        let counter = Arc::new(AtomicUsize::new(0));
        let make = |_t: &ScheduledTask| counting_callback(counter.clone());

        let task = |name: &str, cron: &str, enabled: bool| ScheduledTask {
            name: name.to_string(),
            cron: cron.to_string(),
            working_dir: "/tmp".to_string(),
            command: None,
            prompt: "p".to_string(),
            new_tab_per_fire: false,
            enabled,
            shape: None,
        };

        // Initial load: two tasks.
        let diff = scheduler.reload_apply(
            &[task("a", "0 9 * * *", true), task("b", "0 10 * * *", true)],
            make,
        );
        assert_eq!(diff.added, vec!["a".to_string(), "b".to_string()]);
        assert!(diff.removed.is_empty() && diff.updated.is_empty());
        assert!(scheduler.contains("a") && scheduler.contains("b"));

        // Reload: "a" cron changed, "b" removed, "c" added, "d" disabled (no-op).
        let diff = scheduler.reload_apply(
            &[
                task("a", "0 11 * * *", true),
                task("c", "0 12 * * *", true),
                task("d", "0 13 * * *", false),
            ],
            make,
        );
        assert_eq!(diff.updated, vec!["a".to_string()]);
        assert_eq!(diff.added, vec!["c".to_string()]);
        assert_eq!(diff.removed, vec!["b".to_string()]);
        assert!(scheduler.contains("a") && scheduler.contains("c"));
        assert!(!scheduler.contains("b") && !scheduler.contains("d"));
    }

    // Issue #887 — the registered-schedule revision, which is a client's only
    // observable of the schedule seed the daemon's project list draws on.
    //
    // Both directions matter and they fail differently. Failing to bump is the
    // bug itself: the desktop's picker keeps offering a stale project list with
    // no way to notice. Bumping when nothing moved costs a project re-list per
    // reload — cheap, but it would make the number meaningless as a change
    // signal, so the no-op case is pinned rather than tolerated.
    #[test]
    fn the_revision_moves_exactly_when_the_registered_task_set_does() {
        let scheduler = Scheduler::with_stderr_notifier();
        let counter = Arc::new(AtomicUsize::new(0));
        let make = |_t: &ScheduledTask| counting_callback(counter.clone());

        let task = |name: &str, prompt: &str| ScheduledTask {
            name: name.to_string(),
            cron: "0 9 * * *".to_string(),
            working_dir: "/tmp/scheduled".to_string(),
            command: Some("cat".to_string()),
            prompt: prompt.to_string(),
            new_tab_per_fire: false,
            enabled: true,
            shape: None,
        };

        // A fresh daemon starts at 0. Absence and 0 are different things on the
        // wire, so this is the number a client must be able to see.
        assert_eq!(scheduler.revision(), 0);

        // Added.
        let start = scheduler.revision();
        assert_eq!(
            scheduler.reload_apply(&[task("a", "p")], make).added,
            vec!["a".to_string()]
        );
        assert!(scheduler.revision() > start, "an added task moves the set");

        // A reload that changes nothing does NOT move it — the control that
        // makes every other assertion here mean something.
        let after_add = scheduler.revision();
        let diff = scheduler.reload_apply(&[task("a", "p")], make);
        assert!(diff.added.is_empty() && diff.removed.is_empty() && diff.updated.is_empty());
        assert_eq!(
            scheduler.revision(),
            after_add,
            "a reload that changes nothing must not move the revision"
        );

        // Updated. A prompt-only edit does not change any WORKING DIRECTORY, so
        // this is the conservative direction the field documents: the project
        // list is unchanged and a client re-lists once for nothing. That is the
        // safe side of the trade, and it is deliberate.
        let after_noop = scheduler.revision();
        assert_eq!(
            scheduler.reload_apply(&[task("a", "q")], make).updated,
            vec!["a".to_string()]
        );
        assert!(scheduler.revision() > after_noop, "an edit moves the set");

        // Removed — the case that SHRINKS the daemon's project list, and the one
        // an "only grows" reading of this would miss.
        let after_update = scheduler.revision();
        assert_eq!(
            scheduler.reload_apply(&[], make).removed,
            vec!["a".to_string()]
        );
        assert!(
            scheduler.revision() > after_update,
            "a removed task moves the set too"
        );
        assert!(scheduler.registered_working_dirs().is_empty());

        // And the other registration door: `register` is the path the schedule
        // harnesses and tests use, and it replaces any same-named task — so it
        // bumps unconditionally rather than on a count change.
        let after_remove = scheduler.revision();
        let noop: Callback = Arc::new(|| Box::pin(async { Ok(()) }));
        scheduler
            .register("direct", "0 9 * * *", noop.clone())
            .expect("valid cron");
        assert!(scheduler.revision() > after_remove);
        let after_register = scheduler.revision();
        scheduler
            .register("direct", "0 10 * * *", noop)
            .expect("valid cron");
        assert!(
            scheduler.revision() > after_register,
            "replacing a task under the same name still changes what the set fires"
        );
    }

    // Issue #835 — a SHAPE-only edit is fire-affecting and must re-register the
    // task. `shape` decides WHAT a fire opens, so if it is missing from
    // `FireFields` this reload compares equal, the previously-built callback
    // survives with the old value captured, and `schedule update --name x
    // --shape single` silently does nothing until some other field changes or
    // the daemon restarts — which is the most likely way a user reaches this
    // feature at all (they discover the surprise, then correct it in place).
    #[test]
    fn reload_apply_treats_a_shape_only_edit_as_fire_affecting() {
        let scheduler = Scheduler::with_stderr_notifier();
        let counter = Arc::new(AtomicUsize::new(0));
        let make = |_t: &ScheduledTask| counting_callback(counter.clone());

        let task = |shape: Option<&str>| ScheduledTask {
            name: "x".to_string(),
            cron: "0 9 * * *".to_string(),
            working_dir: "/tmp".to_string(),
            command: Some("cat".to_string()),
            prompt: "p".to_string(),
            new_tab_per_fire: false,
            enabled: true,
            shape: shape.map(|s| s.to_string()),
        };

        assert_eq!(
            scheduler.reload_apply(&[task(None)], make).added,
            vec!["x".to_string()]
        );

        // None -> Some: the edit that turns the surprise off.
        assert_eq!(
            scheduler
                .reload_apply(&[task(Some("single"))], make)
                .updated,
            vec!["x".to_string()],
            "adding a shape must re-register the task"
        );

        // Some -> a DIFFERENT Some: switching which orchestration fires.
        assert_eq!(
            scheduler
                .reload_apply(&[task(Some("orchestration:review"))], make)
                .updated,
            vec!["x".to_string()],
            "changing the shape must re-register the task"
        );

        // Some -> None: clearing it back to config-derived.
        assert_eq!(
            scheduler.reload_apply(&[task(None)], make).updated,
            vec!["x".to_string()],
            "clearing the shape must re-register the task"
        );

        // Unchanged shape is still a no-op, so this does not re-register on
        // every reload (which would reset reuse/running state needlessly).
        let diff = scheduler.reload_apply(&[task(None)], make);
        assert!(
            diff.updated.is_empty() && diff.added.is_empty() && diff.removed.is_empty(),
            "an unchanged task must not re-register, got {diff:?}"
        );
    }

    // B2 — a callback that PANICS must not leave the task permanently
    // "running": the drop guard clears the flag so a later fire is allowed.
    #[tokio::test]
    async fn panicking_callback_does_not_permanently_skip() {
        let scheduler = Scheduler::with_stderr_notifier();
        let cb: Callback = Arc::new(|| {
            Box::pin(async { panic!("intentional test panic inside scheduled callback") })
        });
        scheduler.register("boom", "0 0 1 1 *", cb).unwrap();

        // First fire starts the (panicking) callback.
        assert!(scheduler.run_now("boom").unwrap());

        // After the panic unwinds, the drop guard must have cleared `running`,
        // so a subsequent fire is allowed again (not permanently skipped).
        let mut allowed_again = false;
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if scheduler.run_now("boom").unwrap() {
                allowed_again = true;
                break;
            }
        }
        assert!(
            allowed_again,
            "panicking callback must not leave the task permanently running"
        );
    }

    // C4 — a reload that re-registers a still-present task (cron changed) must
    // PRESERVE its running flag, so a tick during the in-flight run doesn't
    // double-fire.
    #[tokio::test]
    async fn reload_preserves_running_flag_for_present_task() {
        let scheduler = Scheduler::with_stderr_notifier();
        let release = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        let cb: Callback = {
            let release = release.clone();
            let started = started.clone();
            Arc::new(move || {
                let release = release.clone();
                let started = started.clone();
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    Ok(())
                })
            })
        };
        scheduler.register("x", "0 9 * * *", cb).unwrap();

        // Start a run that parks (running == true).
        assert!(scheduler.run_now("x").unwrap());
        started.notified().await;

        // Reload "x" with a CHANGED cron (re-registered in place).
        let desired = ScheduledTask {
            name: "x".to_string(),
            cron: "0 10 * * *".to_string(),
            working_dir: "/tmp".to_string(),
            command: None,
            prompt: "p".to_string(),
            new_tab_per_fire: false,
            enabled: true,
            shape: None,
        };
        let noop: Callback = Arc::new(|| Box::pin(async { Ok(()) }));
        scheduler.reload_apply(&[desired], |_| noop.clone());

        // The running flag survived the re-register → a fresh fire is skipped.
        assert!(
            !scheduler.run_now("x").unwrap(),
            "reload must preserve the running flag of a still-present task"
        );

        // Release the parked run so the test doesn't leak a task.
        release.notify_one();
    }

    // N1 — the firing loop's catch-up evaluates every missed whole second
    // exactly once, caps a long gap, and never re-fires.
    #[test]
    fn catchup_seconds_covers_missed_ticks_without_double_fire() {
        let now = local_at(2026, 6, 8, 9, 0, 10);

        // First tick: just `now`.
        assert_eq!(catchup_seconds(None, now, 60), vec![now]);

        // A 3-second gap evaluates the three missed seconds ending at `now`.
        let prev = local_at(2026, 6, 8, 9, 0, 7);
        assert_eq!(
            catchup_seconds(Some(prev), now, 60),
            vec![
                local_at(2026, 6, 8, 9, 0, 8),
                local_at(2026, 6, 8, 9, 0, 9),
                now,
            ]
        );

        // Same second → nothing (no double-fire).
        assert!(catchup_seconds(Some(now), now, 60).is_empty());

        // Clock went backwards → nothing.
        let future = local_at(2026, 6, 8, 9, 0, 12);
        assert!(catchup_seconds(Some(future), now, 60).is_empty());

        // A huge gap is capped to the most recent `max` seconds.
        let long_ago = local_at(2026, 6, 8, 8, 0, 0);
        let capped = catchup_seconds(Some(long_ago), now, 5);
        assert_eq!(capped.len(), 5);
        assert_eq!(*capped.last().unwrap(), now);
        assert_eq!(capped[0], local_at(2026, 6, 8, 9, 0, 6));
    }

    // A config error names the entry it came from, when it came from one.
    #[test]
    fn a_config_error_line_names_its_entry() {
        assert_eq!(
            config_error_line(Some(2), "bad cron"),
            "[scheduler] config error in scheduled_tasks[2]: bad cron"
        );
        assert_eq!(
            config_error_line(None, "unreadable file"),
            "[scheduler] config error: unreadable file"
        );
    }
}
