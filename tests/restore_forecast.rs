//! Restart forecasts must account for every slot automatic startup spends.
#![cfg(unix)]

use dot_agent_deck::auto_restore::{self, ForecastBasis, MAX_AUTO_RESTORE, Switch};
use dot_agent_deck::deck_identity::DeckId;
use dot_agent_deck::event::AgentType;
use dot_agent_deck::interrupted_work::{ComesBack, RestoreReason};
use dot_agent_deck::launch_records;
use dot_agent_deck::work_journal::{JournalOptions, Launch, Refs, WorkJournal};
use dot_agent_deck::work_tracking::{LaunchDetails, WorkTracker};
use spec::spec;

#[path = "../src/test_temp.rs"]
mod test_temp;

/// Scenario: Forecast 65 standalone agents, with a non-resumable Devin created first and 64 resumable conversations after it. Removing Devin's old process identity must leave it forecast as unknown without promising that the last conversation returns, because automatic startup still spends a slot on Devin.
#[spec("journal/restore/148")]
#[test]
fn journal_restore_148_unknown_old_process_still_counts_toward_the_startup_limit() {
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
                (AgentType::Devin, "devin")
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
