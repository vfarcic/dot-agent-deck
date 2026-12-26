//! Process-origin checks against the registry's retained exited records.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use dot_agent_deck::agent_pty::{AgentPtyRegistry, SpawnOptions};
use dot_agent_deck::request_origin::{Lookups, Origin, classify_with};
use spec::spec;

dot_agent_deck_test_harness::link!();

/// Scenario: A short-lived pane exits but its card remains in the registry. A deterministic process table then gives that old numeric pid to an unrelated person's client or its parent; both clients must be accepted as outside the panes rather than refused because of the exited card.
#[spec("journal/restore/163")]
#[test]
fn journal_restore_163_an_exited_panes_pid_does_not_refuse_a_person() {
    common::init_test_env();
    let root = common::race_safe_tempdir();
    let registry = Arc::new(AgentPtyRegistry::new());
    let agent = registry
        .spawn_agent(SpawnOptions {
            command: Some("/bin/sh -c 'exit 0'"),
            cwd: root.path().to_str(),
            ..SpawnOptions::default()
        })
        .unwrap();
    let old_pid = registry.child_pid(&agent).expect("pane child pid");
    assert!(
        common::wait_until(common::load_scaled(Duration::from_secs(10)), || {
            registry
                .agent_records_including_exited()
                .iter()
                .any(|(record, exited, _)| record.id == agent && *exited)
                && dot_agent_deck::platform::proc::process_start_of(old_pid).is_none()
        }),
        "the fixture pane must exit and be reaped while retaining its registry record"
    );
    let panes = registry.pane_process_ids();
    registry.shutdown_all();

    // No OS pid allocation race: this process table represents the later
    // external client. The registry above supplies real exited-record state.
    let person = Lookups {
        session_of: |_| Some(1),
        parent_of: |_| Some(1),
        ended: |_| false,
    };
    assert_eq!(
        classify_with(Some(old_pid), &Default::default(), &person),
        Origin::Person,
        "control: the external client's ancestry is readable and outside panes"
    );
    assert_eq!(
        classify_with(Some(old_pid), &panes, &person),
        Origin::Person,
        "an unrelated person reusing an exited pane's numeric pid must not be refused as an agent"
    );
    static RECYCLED_PARENT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    RECYCLED_PARENT.store(old_pid, std::sync::atomic::Ordering::SeqCst);
    // First hop names the recycled parent; the second reaches init.
    let parent = Lookups {
        session_of: |_| Some(1),
        parent_of: |pid| {
            Some(if pid == u32::MAX {
                RECYCLED_PARENT.load(std::sync::atomic::Ordering::SeqCst)
            } else {
                1
            })
        },
        ended: |_| false,
    };
    assert_eq!(
        classify_with(Some(u32::MAX), &panes, &parent),
        Origin::Person,
        "an unrelated person's ancestor reusing an exited pane's numeric pid must not be refused as an agent"
    );
}
