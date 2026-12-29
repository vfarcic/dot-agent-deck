//! Restart promises and stop refusals when launcher decisions cannot be
//! persisted or finish out of order, and restart forecasts that account for
//! every slot automatic startup spends.

use std::sync::{Arc, Mutex};

use dot_agent_deck::agent_pty::{AgentPtyRegistry, DOT_AGENT_DECK_PANE_ID, SpawnOptions};
use dot_agent_deck::agent_registry::without_resume_for_test;
use dot_agent_deck::auto_restore::{self, ForecastBasis, MAX_AUTO_RESTORE, Switch};
use dot_agent_deck::deck_identity::DeckId;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::interrupted_work::{ComesBack, RestoreReason};
use dot_agent_deck::launch_mark::{LaunchBoundary, RestoreWarningNotice};
use dot_agent_deck::launch_records;
use dot_agent_deck::work_journal::{AttemptId, JournalOptions, Launch, Refs, WorkJournal};
use dot_agent_deck::work_tracking::{LaunchDetails, WorkTracker};
use spec::spec;

#[path = "common/child_lifetime_bound.rs"]
mod child_lifetime_bound;
#[path = "../src/test_temp.rs"]
mod test_temp;

static LAUNCH_FIXTURES: Mutex<()> = Mutex::new(());

ctor::declarative::ctor! {
    #[ctor(unsafe)]
    fn enable_restore_before_main() {
        // SAFETY: pin this test binary's setting before libtest or a Tokio
        // runtime can start threads that read the process environment.
        unsafe { std::env::set_var(auto_restore::AUTO_RESTORE_ENV, "1") };
    }
}

/// A pane's command that runs until the pane closes.
#[cfg(unix)]
const WAITS: &str = "exec /bin/cat";
#[cfg(windows)]
const WAITS: &str = "findstr x";

/// A search path with nothing but the system's programs.
fn system_path() -> String {
    #[cfg(unix)]
    return "/usr/bin:/bin".into();
    #[cfg(windows)]
    format!(r"{}\System32", std::env::var("SystemRoot").unwrap())
}

/// While held, no launch record can be replaced, and each can be read: the
/// folder takes no new file, or on Windows each record is open without the
/// right to delete it.
struct RecordsHeld {
    #[cfg(unix)]
    folder: (std::path::PathBuf, std::fs::Permissions),
    #[cfg(windows)]
    _records: Vec<std::fs::File>,
}

impl RecordsHeld {
    #[cfg(unix)]
    fn new(folder: &std::path::Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let before = std::fs::metadata(folder).unwrap().permissions();
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o500)).unwrap();
        Self {
            folder: (folder.into(), before),
        }
    }

    #[cfg(windows)]
    fn new(folder: &std::path::Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let records = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ)
                    .open(path)
                    .unwrap()
            })
            .collect();
        Self { _records: records }
    }
}

#[cfg(unix)]
impl Drop for RecordsHeld {
    fn drop(&mut self) {
        let (folder, before) = &self.folder;
        std::fs::set_permissions(folder, before.clone()).unwrap();
    }
}

struct Fixture {
    registry: Arc<AgentPtyRegistry>,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        child_lifetime_bound::arm();
        let root = test_temp::tempdir().unwrap();
        let registry = Arc::new(AgentPtyRegistry::new());
        registry.work().install(
            WorkJournal::try_open_with(
                root.path(),
                "forecast-run",
                &DeckId::generate(),
                JournalOptions {
                    home: root.path().join("isolated-home"),
                    ..JournalOptions::default()
                },
            )
            .unwrap(),
        );
        Self { registry, root }
    }

    fn spawn_shell_pane(&self) -> String {
        let shim = self.root.path().join("shim");
        std::fs::create_dir(&shim).unwrap();
        dot_agent_deck::telemetry::shim::record_installed(shim);
        let agent = self
            .registry
            .spawn_agent(SpawnOptions {
                command: Some(WAITS),
                cwd: self.root.path().to_str(),
                display_name: Some("surviving shell"),
                env: vec![
                    (DOT_AGENT_DECK_PANE_ID.into(), "forecast-pane".into()),
                    ("HOME".into(), self.root.path().display().to_string()),
                    ("PATH".into(), system_path()),
                ],
                agent_type: Some(AgentType::ClaudeCode),
                ..SpawnOptions::default()
            })
            .unwrap();
        self.registry.work().session_seen(
            &agent,
            Some("forecast-pane"),
            "fedcba98-7654-4321-8fab-000000000001",
            &AgentType::ClaudeCode,
            false,
        );
        agent
    }

    fn observe(
        &self,
        id: &str,
        shimmed: Option<bool>,
        boundary: LaunchBoundary,
    ) -> RestoreWarningNotice {
        self.registry
            .note_launch_evidence(id, &AgentType::ClaudeCode, shimmed, boundary)
            .expect("the launch decision produces a notice")
    }

    fn persist(&self, notice: &RestoreWarningNotice) {
        self.registry.work().launch_decided(
            &notice.agent_id,
            notice.revision,
            notice.restore_warning.is_some(),
        );
    }

    fn add_agent(&self, agent: u64) -> AttemptId {
        let tracker = self.registry.work();
        let id = agent.to_string();
        let work = tracker
            .open(Launch::Pane, None, Refs::default(), Some(self.root.path()))
            .unwrap();
        tracker.attempt_started(&work, &id, Some(&format!("pane-{agent}")), None);
        tracker.launch_recorded(
            &work,
            &id,
            LaunchDetails {
                command: Some("claude"),
                agent_type: Some(&AgentType::ClaudeCode),
                cwd: self.root.path().to_str(),
                pid: Some(u32::MAX),
                pid_start: Some(1),
                ..LaunchDetails::default()
            },
        );
        tracker.session_seen(
            &id,
            None,
            &format!("fedcba98-7654-4321-8fab-{agent:012x}"),
            &AgentType::ClaudeCode,
            false,
        );
        self.journal().attempt_id(agent).unwrap()
    }

    fn journal(&self) -> &WorkJournal {
        self.registry.work().journal().unwrap()
    }

    fn forecast(&self, id: &str) -> Option<ComesBack> {
        auto_restore::forecast_registry(&self.registry, &[id.into()])
            .get(id)
            .copied()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.registry.shutdown_all();
        self.registry
            .work()
            .drain(std::time::Duration::from_secs(5));
    }
}

/// Scenario: An absolute-path agent is warned while its launch record cannot be rewritten, which then ends without another hook decision. The restart forecast and non-forced stop guard must still say its conversation will not come back.
#[spec("journal/restore/144")]
#[tokio::test]
async fn journal_restore_144_a_failed_warning_write_still_blocks_stop() {
    let _lock = LAUNCH_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = Fixture::new();
    let id = fixture.spawn_shell_pane();
    assert_eq!(fixture.forecast(&id), Some(ComesBack::conversation()));
    assert!(auto_restore::not_coming_back(&fixture.registry, std::slice::from_ref(&id)).is_empty());
    let notice = fixture.observe(&id, Some(false), LaunchBoundary::Started);
    assert!(
        fixture
            .registry
            .agent_records()
            .into_iter()
            .find(|record| record.id == id)
            .unwrap()
            .restore_warning
            .is_some()
    );

    let dir = fixture.root.path().join(launch_records::DIR_NAME);
    let held = RecordsHeld::new(&dir);
    let mut warned = launch_records::read_all(fixture.root.path())
        .unwrap()
        .remove(0);
    warned.outside_launcher = true;
    let failure = launch_records::write(fixture.root.path(), &warned);
    fixture.persist(&notice);
    // Writable again even if a premise or the regression fails.
    drop(held);
    let failure = failure.expect_err("premise: rewriting the readable launch record really failed");
    #[cfg(unix)]
    assert_eq!(failure.kind(), std::io::ErrorKind::PermissionDenied);
    #[cfg(windows)]
    eprintln!("rewriting the launch record: {failure}");
    assert!(
        !launch_records::read_all(fixture.root.path()).unwrap()[0].outside_launcher,
        "premise: disk still holds the earlier launch decision"
    );
    assert!(
        fixture
            .registry
            .note_launch_evidence(
                &id,
                &AgentType::ClaudeCode,
                Some(false),
                LaunchBoundary::Within
            )
            .is_none(),
        "an unchanged later hook produces no new persistence notice"
    );

    let (blocked, reasons) =
        auto_restore::not_coming_back_forecast(&fixture.registry, std::slice::from_ref(&id));
    assert_eq!(
        (fixture.forecast(&id), blocked, reasons),
        (
            Some(ComesBack::none(RestoreReason::OutsideLauncher)),
            vec![id],
            vec![Some(ComesBack::none(RestoreReason::OutsideLauncher))]
        ),
        "a failed warning write must not promise a conversation return or let a non-forced stop through"
    );
}

/// Scenario: A warned agent exits to its surviving shell and a new absolute-path agent starts there. Persist the new warning before the old exit's captured clear; the forecast must agree with the new launch's warning.
#[spec("journal/restore/145")]
#[tokio::test]
async fn journal_restore_145_an_old_clear_cannot_overwrite_a_new_launch_warning() {
    let _lock = LAUNCH_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = Fixture::new();
    let id = fixture.spawn_shell_pane();
    let first = fixture.observe(&id, Some(false), LaunchBoundary::Started);
    fixture.persist(&first);
    assert_eq!(
        fixture.forecast(&id),
        Some(ComesBack::none(RestoreReason::OutsideLauncher)),
        "control: an ordinary warning write reaches the forecast"
    );

    let earlier_clear = fixture.observe(&id, None, LaunchBoundary::Ended);
    assert!(earlier_clear.restore_warning.is_none());
    let newer_warning = fixture.observe(&id, Some(false), LaunchBoundary::Started);
    assert!(newer_warning.restore_warning.is_some());
    // The daemon captures each notice before awaiting ingestion and schedules
    // each persistence call separately. Complete handler B before handler A.
    fixture.persist(&newer_warning);
    fixture.persist(&earlier_clear);
    assert!(
        fixture
            .registry
            .agent_records()
            .into_iter()
            .find(|record| record.id == id)
            .unwrap()
            .restore_warning
            .is_some(),
        "the current launch is still warned"
    );
    assert_eq!(
        fixture.forecast(&id),
        Some(ComesBack::none(RestoreReason::OutsideLauncher)),
        "a delayed previous-launch clear must not promise that the warned current conversation comes back"
    );
}

/// Scenario: A shell pane's shimmed agent is cleared and a stop captures that held clear, then a new absolute-path agent in the same pane writes its warning before the stop's forecast reads the launch records. The forecast and stop guard must keep the newer warning on disk rather than restore the captured clear.
#[spec("journal/restore/147")]
#[tokio::test]
async fn journal_restore_147_a_captured_clear_cannot_hide_a_newer_warning_on_disk() {
    let _lock = LAUNCH_FIXTURES.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = Fixture::new();
    let id = fixture.spawn_shell_pane();
    let warning = fixture.observe(&id, Some(false), LaunchBoundary::Started);
    fixture.persist(&warning);
    let clear = fixture.observe(&id, None, LaunchBoundary::Ended);
    assert!(clear.restore_warning.is_none());
    fixture.persist(&clear);
    let ids = std::slice::from_ref(&id);
    // StopDaemon's forecast takes the held decisions first.
    let captured = fixture.registry.work().launch_decisions(ids);
    assert_eq!(
        captured.get(&id),
        Some(&false),
        "premise: the stop captured a held clear"
    );
    assert_eq!(
        auto_restore::forecast_agents(fixture.journal(), ids, &captured).get(&id),
        Some(&ComesBack::conversation()),
        "control: the captured clear agrees with the record it was written to"
    );

    // Before that forecast reads the records, a new agent starts in the same
    // PTY and its warning is written to the launch record.
    let newer = fixture.observe(&id, Some(false), LaunchBoundary::Started);
    assert!(newer.restore_warning.is_some());
    fixture.persist(&newer);
    assert!(
        launch_records::read_all(fixture.root.path()).unwrap()[0].outside_launcher,
        "premise: the newer warning is on disk"
    );

    let forecast = auto_restore::forecast_agents(fixture.journal(), ids, &captured);
    assert_eq!(
        forecast.get(&id),
        Some(&ComesBack::none(RestoreReason::OutsideLauncher)),
        "a captured clear must not hide a newer warning the launch record shows"
    );
    assert_ne!(
        forecast.get(&id).map(|f| f.kind),
        Some(dot_agent_deck::interrupted_work::ComesBackKind::Conversation),
        "the stop guard admits only a conversation return, so this forecast refuses a non-forced stop"
    );
    assert_eq!(
        auto_restore::not_coming_back(&fixture.registry, ids),
        vec![id],
        "control: the stop guard refuses the warned agent"
    );
}

/// Scenario: Forecast 65 eligible standalone conversations, then mark the earliest agent as started outside the launcher. Startup leaves that agent out of its plan and spends no slot on it, so the other 64 conversations fit the 64-slot limit and are forecast to come back.
#[spec("journal/restore/146")]
#[test]
fn journal_restore_146_a_warned_agent_takes_no_startup_slot() {
    let fixture = Fixture::new();
    let attempts: Vec<_> = (1..=MAX_AUTO_RESTORE as u64 + 1)
        .map(|agent| fixture.add_agent(agent))
        .collect();
    fixture.journal().flush();
    let read = fixture.journal().read().unwrap();
    let mut launches = launch_records::read_all_with_stats(fixture.root.path()).unwrap();
    let predict = |launches: &launch_records::LaunchRead| {
        auto_restore::forecast_batch(
            &ForecastBasis {
                read: Some(&read),
                launches: Some(launches),
                switch: Switch::On,
                store_complete: true,
                reports_complete: true,
            },
            &attempts,
        )
    };
    assert_eq!(
        predict(&launches),
        vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE + 1],
        "control: 65 ordinary conversations exceed startup's limit"
    );
    launches
        .records
        .iter_mut()
        .find(|r| r.attempt == attempts[0])
        .unwrap()
        .outside_launcher = true;
    let forecasts = predict(&launches);
    assert_eq!(
        forecasts[0],
        ComesBack::none(RestoreReason::OutsideLauncher)
    );
    assert_eq!(
        &forecasts[1..],
        vec![ComesBack::conversation(); MAX_AUTO_RESTORE],
        "the warned first of 65 startup candidates is left out of the plan, so the other 64 fit its limit"
    );
}

/// Scenario: Forecast an agent the deck cannot resume with a previous launch's warning alongside 64 resumable conversations. Its individual forecast determines whether it uses a startup slot: a promised start over must push the batch over the limit, while a refusal must leave room for all 64 conversations.
#[spec("journal/restore/146")]
#[test]
fn journal_restore_146_a_stale_non_resumable_warning_counts_slots_as_forecast() {
    let _cannot_resume = without_resume_for_test::stand_in(AgentType::OpenCode);
    let fixture = Fixture::new();
    let attempts: Vec<_> = (1..=MAX_AUTO_RESTORE as u64 + 1)
        .map(|agent| fixture.add_agent(agent))
        .collect();
    fixture.journal().flush();
    let read = fixture.journal().read().unwrap();
    let mut launches = launch_records::read_all_with_stats(fixture.root.path()).unwrap();
    let first = launches
        .records
        .iter_mut()
        .find(|r| r.attempt == attempts[0])
        .unwrap();
    first.agent_type = Some(AgentType::OpenCode);
    first.command = Some("opencode".into());
    let predict = |launches: &launch_records::LaunchRead, count| {
        auto_restore::forecast_batch(
            &ForecastBasis {
                read: Some(&read),
                launches: Some(launches),
                switch: Switch::On,
                store_complete: true,
                reports_complete: true,
            },
            &attempts[..count],
        )
    };
    assert_eq!(
        predict(&launches, 1),
        vec![ComesBack::start_over(RestoreReason::AgentCannotResume)],
        "control: the agent can start over"
    );
    assert_eq!(
        predict(&launches, attempts.len()),
        vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE + 1],
        "control: an ordinary start over consumes a slot"
    );
    launches
        .records
        .iter_mut()
        .find(|r| r.attempt == attempts[0])
        .unwrap()
        .outside_launcher = true;
    let single = predict(&launches, 1)[0];
    let batch = predict(&launches, attempts.len());
    if single.kind == dot_agent_deck::interrupted_work::ComesBackKind::StartOver {
        assert_eq!(
            batch,
            vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE + 1],
            "a promised start over uses a slot"
        );
    } else {
        assert_eq!(
            single.kind,
            dot_agent_deck::interrupted_work::ComesBackKind::None
        );
        assert_eq!(batch[0], single);
        assert_eq!(
            &batch[1..],
            vec![ComesBack::conversation(); MAX_AUTO_RESTORE],
            "a refused stale-warning candidate takes no slot"
        );
    }
}

/// Scenario: Forecast 65 standalone agents, with one the deck cannot resume created first and 64 resumable conversations after it. Removing that agent's old process identity must leave it forecast as unknown without promising that the last conversation returns, because automatic startup still spends a slot on it.
#[spec("journal/restore/148")]
#[test]
fn journal_restore_148_unknown_old_process_still_counts_toward_the_startup_limit() {
    let _cannot_resume = without_resume_for_test::stand_in(AgentType::OpenCode);
    let root = test_temp::tempdir().unwrap();
    let tracker = WorkTracker::default();
    tracker.install(
        WorkJournal::try_open_with(
            root.path(),
            "forecast-slot-run",
            &DeckId::generate(),
            JournalOptions {
                home: root.path().join("isolated-home"),
                ..JournalOptions::default()
            },
        )
        .unwrap(),
    );
    let journal = tracker.journal().unwrap();
    let attempts: Vec<_> = (1..=MAX_AUTO_RESTORE as u64 + 1)
        .map(|agent| {
            let id = agent.to_string();
            let (agent_type, command) = if agent == 1 {
                (AgentType::OpenCode, "opencode")
            } else {
                (AgentType::ClaudeCode, "claude")
            };
            let work = tracker
                .open(Launch::Pane, None, Refs::default(), Some(root.path()))
                .unwrap();
            tracker.attempt_started(&work, &id, Some(&format!("pane-{agent}")), None);
            tracker.launch_recorded(
                &work,
                &id,
                LaunchDetails {
                    command: Some(command),
                    agent_type: Some(&agent_type),
                    cwd: root.path().to_str(),
                    pid: Some(u32::MAX),
                    pid_start: Some(1),
                    ..LaunchDetails::default()
                },
            );
            if agent != 1 {
                tracker.session_seen(
                    &id,
                    None,
                    &format!("fedcba98-7654-4321-8fab-{agent:012x}"),
                    &agent_type,
                    false,
                );
            }
            journal.attempt_id(agent).unwrap()
        })
        .collect();
    journal.flush();
    let read = journal.read().unwrap();
    let mut launches = launch_records::read_all_with_stats(root.path()).unwrap();
    let predict = |launches: &launch_records::LaunchRead, count: usize| {
        auto_restore::forecast_batch(
            &ForecastBasis {
                read: Some(&read),
                launches: Some(launches),
                switch: Switch::On,
                store_complete: true,
                reports_complete: true,
            },
            &attempts[..count],
        )
    };
    assert_eq!(
        predict(&launches, attempts.len()),
        vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE + 1],
        "control: 65 candidates with known process identities exceed startup's limit"
    );
    let first = launches
        .records
        .iter_mut()
        .find(|record| record.attempt == attempts[0])
        .unwrap();
    first.pid = None;
    first.pid_start = None;

    let at_limit = predict(&launches, MAX_AUTO_RESTORE);
    assert_eq!(
        at_limit[0],
        ComesBack::none(RestoreReason::OldProcessUnknown)
    );
    assert!(
        at_limit[1..]
            .iter()
            .all(|forecast| *forecast == ComesBack::conversation()),
        "control: an unknown-process candidate plus 63 conversations fits the limit"
    );
    let forecasts = predict(&launches, attempts.len());
    assert_eq!(
        forecasts[0],
        ComesBack::none(RestoreReason::OldProcessUnknown)
    );
    assert_eq!(
        forecasts[MAX_AUTO_RESTORE],
        ComesBack::none(RestoreReason::AutoTooMany),
        "the first candidate still consumes a startup slot without a known old process; the 65th candidate must not be promised a conversation return"
    );
}

/// Opens a journal for `run` in `root` and records `count` standalone resumable
/// Claude Code agents under it, each with a known old process and its own
/// conversation; answers their attempts and the journal directory as read
/// while the run is still live.
fn record_claude_agents(
    root: &std::path::Path,
    run: &str,
    count: u64,
) -> (
    Vec<dot_agent_deck::work_journal::AttemptId>,
    dot_agent_deck::work_journal::JournalRead,
) {
    let tracker = WorkTracker::default();
    tracker.install(
        WorkJournal::try_open_with(
            root,
            run,
            &DeckId::generate(),
            JournalOptions {
                home: root.join("isolated-home"),
                ..JournalOptions::default()
            },
        )
        .unwrap(),
    );
    let journal = tracker.journal().unwrap();
    let attempts = (1..=count)
        .map(|agent| {
            let id = agent.to_string();
            let work = tracker
                .open(Launch::Pane, None, Refs::default(), Some(root))
                .unwrap();
            tracker.attempt_started(&work, &id, Some(&format!("{run}-pane-{agent}")), None);
            tracker.launch_recorded(
                &work,
                &id,
                LaunchDetails {
                    command: Some("claude"),
                    agent_type: Some(&AgentType::ClaudeCode),
                    cwd: root.to_str(),
                    pid: Some(u32::MAX),
                    pid_start: Some(1),
                    ..LaunchDetails::default()
                },
            );
            let tag: u64 = run.bytes().map(u64::from).sum();
            tracker.session_seen(
                &id,
                None,
                &format!("fedcba98-7654-4321-8fab-{:06x}{agent:06x}", tag & 0xff_ffff),
                &AgentType::ClaudeCode,
                false,
            );
            journal.attempt_id(agent).unwrap()
        })
        .collect();
    journal.flush();
    (attempts, journal.read().unwrap())
}

/// Scenario: an earlier deck run that stopped left one resumable Claude Code agent listed in Interrupted work, and the running deck has 64 resumable agents of its own. Forecasting the running deck's 64 agents must not promise that they all come back, because the next start also spends a slot on the earlier run's agent; once that run was decided by an earlier start, or stays live through the restart, it no longer counts and all 64 are forecast back.
#[spec("journal/restore/158")]
#[test]
fn journal_restore_158_interrupted_agents_of_other_runs_count_toward_the_startup_limit() {
    let root = test_temp::tempdir().unwrap();
    record_claude_agents(root.path(), "forecast-earlier-run", 1);
    let (attempts, read) =
        record_claude_agents(root.path(), "forecast-current-run", MAX_AUTO_RESTORE as u64);
    let launches = launch_records::read_all_with_stats(root.path()).unwrap();
    let basis = ForecastBasis {
        read: Some(&read),
        launches: Some(&launches),
        switch: Switch::On,
        store_complete: true,
        reports_complete: true,
    };
    // The running deck's own run file: it decided nothing, so the earlier
    // run is still a candidate for the next start.
    let run_file = |decided: &[&str]| -> auto_restore::RunFile {
        serde_json::from_value(serde_json::json!({
            "v": 1,
            "run": "forecast-current-run",
            "phase": "settled",
            "decided_runs": decided,
            "started_ms": 1,
            "stopped": null,
        }))
        .unwrap()
    };
    let not_live = |_: &str| false;
    let predict = |store: &[auto_restore::RunFile], stays_live: &dyn Fn(&str) -> bool| {
        auto_restore::forecast_batch_planned(
            &basis,
            Some(&auto_restore::NextStart { store, stays_live }),
            &attempts,
        )
    };
    assert_eq!(
        auto_restore::forecast_batch(&basis, &attempts),
        vec![ComesBack::conversation(); MAX_AUTO_RESTORE],
        "control: counted among its own agents only, the running deck fits the limit"
    );
    assert_eq!(
        predict(&[run_file(&[])], &not_live),
        vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE],
        "the next start also counts the earlier run's interrupted agent, so 65 candidates exceed the limit"
    );
    assert_eq!(
        predict(&[run_file(&["forecast-earlier-run"])], &not_live),
        vec![ComesBack::conversation(); MAX_AUTO_RESTORE],
        "an earlier run another start already decided is not planned again"
    );
    assert_eq!(
        predict(&[run_file(&[])], &|run| run == "forecast-earlier-run"),
        vec![ComesBack::conversation(); MAX_AUTO_RESTORE],
        "a run that stays live through the restart is not planned from"
    );
}

/// Scenario: An earlier undecided run restored an agent and crashed before becoming stable, while the current deck has one resumable conversation. The restart forecast must say the current conversation will not return because startup will hold the batch; marking the earlier run stable or gracefully stopped must restore the conversation forecast.
#[spec("journal/restore/162")]
#[test]
fn journal_restore_162_an_undecided_crashed_restore_holds_the_restart_forecast() {
    let root = test_temp::tempdir().unwrap();
    record_claude_agents(root.path(), "earlier-crashed-restore", 1);
    let (attempts, read) = record_claude_agents(root.path(), "currently-live-deck", 1);
    let launches = launch_records::read_all_with_stats(root.path()).unwrap();
    let basis = ForecastBasis {
        read: Some(&read),
        launches: Some(&launches),
        switch: Switch::On,
        store_complete: true,
        reports_complete: true,
    };
    let earlier: auto_restore::RunFile = serde_json::from_value(serde_json::json!({
        "v":1, "run":"earlier-crashed-restore", "phase":"settled",
        "started":1, "started_ms":1, "stable":false, "stopped":null
    }))
    .unwrap();
    let predict = |file: auto_restore::RunFile| {
        auto_restore::forecast_batch_planned(
            &basis,
            Some(&auto_restore::NextStart {
                store: &[file],
                stays_live: &|_| false,
            }),
            &attempts,
        )
    };
    let mut stable = earlier.clone();
    stable.stable = true;
    assert_eq!(
        predict(stable),
        vec![ComesBack::conversation()],
        "control: a stable earlier restore does not hold startup"
    );
    let mut stopped = earlier.clone();
    stopped.stopped = Some(auto_restore::Stopped {
        how: "stop".into(),
        ms: 2,
    });
    assert_eq!(
        predict(stopped),
        vec![ComesBack::conversation()],
        "control: a gracefully stopped earlier restore does not hold startup"
    );
    assert_eq!(
        predict(earlier),
        vec![ComesBack::none(RestoreReason::AutoHeld)],
        "an undecided restore that crashed before becoming stable holds the next start, so an unforced Stop must not rely on this conversation returning"
    );
}

/// Scenario: An earlier deck run decided an older run and was stopped before it started that run's resumable agent, so the next start brings that agent back in its place, and the running deck has 64 resumable agents of its own. Forecasting the running deck's 64 agents must not promise they all come back, because the carried agent takes a slot too; the same holds while the running deck's own restore still has that agent claimed and not started. Once another start took the carried agent over, or the stopped run stays live, all 64 are forecast back.
#[spec("journal/restore/250")]
#[test]
fn journal_restore_250_carried_unstarted_agents_count_toward_the_startup_limit() {
    let root = test_temp::tempdir().unwrap();
    let (older, _) = record_claude_agents(root.path(), "forecast-older-run", 1);
    let (attempts, read) =
        record_claude_agents(root.path(), "forecast-running-run", MAX_AUTO_RESTORE as u64);
    let launches = launch_records::read_all_with_stats(root.path()).unwrap();
    let basis = ForecastBasis {
        read: Some(&read),
        launches: Some(&launches),
        switch: Switch::On,
        store_complete: true,
        reports_complete: true,
    };
    let older = older[0].to_string();
    // The run that decided the older run, and was stopped before it started
    // the older run's agent.
    let stopped_run = |unstarted: &[&str]| -> auto_restore::RunFile {
        serde_json::from_value(serde_json::json!({
            "v": 1,
            "run": "forecast-stopped-run",
            "phase": "running",
            "decided_runs": ["forecast-older-run"],
            "claimed": [older],
            "started_ms": 1,
            "stable": true,
            "stopped": {"how": "stop", "ms": 2},
            "unstarted": unstarted,
        }))
        .unwrap()
    };
    // The running deck's own file, as it is while its restore is running.
    let running_run = |phase: &str, claimed: &[&str], carried_from: &[&str]| {
        serde_json::from_value::<auto_restore::RunFile>(serde_json::json!({
            "v": 1,
            "run": "forecast-running-run",
            "phase": phase,
            "decided_runs": ["forecast-older-run"],
            "claimed": claimed,
            "started_ms": 1,
            "stable": true,
            "stopped": null,
            "carried_from": carried_from,
        }))
        .unwrap()
    };
    let not_live = |_: &str| false;
    let predict = |store: &[auto_restore::RunFile], stays_live: &dyn Fn(&str) -> bool| {
        auto_restore::forecast_batch_planned(
            &basis,
            Some(&auto_restore::NextStart { store, stays_live }),
            &attempts,
        )
    };
    let all_back = vec![ComesBack::conversation(); MAX_AUTO_RESTORE];
    let pushed_out = vec![ComesBack::none(RestoreReason::AutoTooMany); MAX_AUTO_RESTORE];
    assert_eq!(
        predict(&[stopped_run(&[])], &not_live),
        all_back,
        "control: a stopped run that left nothing unstarted takes no slot"
    );
    assert_eq!(
        predict(&[stopped_run(&[older.as_str()])], &not_live),
        pushed_out,
        "the next start brings the stopped run's unstarted agent back too, so 65 exceed the limit"
    );
    assert_eq!(
        predict(
            &[
                stopped_run(&[older.as_str()]),
                running_run("settled", &[], &["forecast-stopped-run"])
            ],
            &not_live
        ),
        all_back,
        "a stopped run another start already took over is not carried again"
    );
    assert_eq!(
        predict(&[stopped_run(&[older.as_str()])], &|run| run
            == "forecast-stopped-run"),
        all_back,
        "a run that stays live through the restart leaves nothing to carry"
    );
    assert_eq!(
        predict(&[running_run("running", &[older.as_str()], &[])], &not_live),
        pushed_out,
        "the running deck's own claim, not started when it stops, is left to the next start"
    );
    assert_eq!(
        predict(&[running_run("settled", &[older.as_str()], &[])], &not_live),
        all_back,
        "control: a settled restore leaves nothing unstarted"
    );
}
