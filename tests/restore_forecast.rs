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
