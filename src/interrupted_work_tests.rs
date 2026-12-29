//! PRD #1790 stage 2: the interrupted work derivation's unit tests. Every
//! journal is built in memory; nothing touches a file, sleeps or reaches the
//! network.

use std::path::{Path, PathBuf};

use super::*;
use crate::launch_records::{LaunchRecord, SCHEMA_VERSION};
use crate::retained_store::{AdoptedState, KeptReport, OwnState};
use crate::work_journal::{Line, ReadStats};
use spec::spec;

const RESTORE_SESSION: &str = "01234567-89ab-4cde-8fab-0123456789ab";

/// A launch record as this build writes it: with the process identity a
/// restore checks first (review R#2 makes a record without one Start over).
fn restore_record(w: &WorkId, a: &AttemptId, agent: crate::event::AgentType) -> LaunchRecord {
    let mut r = record(
        w,
        a,
        "saved agent",
        Some(abs("/home/someone/code/p").as_str()),
    );
    r.agent_type = Some(agent);
    r.pid = Some(4242);
    r.pid_start = Some(7);
    r
}

fn restore_session(
    j: &mut Journal,
    w: &WorkId,
    a: &AttemptId,
    agent: crate::event::AgentType,
    id: &str,
) {
    j.push(
        a.run(),
        Event::AttemptSession {
            work: w.clone(),
            attempt: a.clone(),
            session: id.into(),
            agent,
            own: true,
        },
    );
}

fn restore_verdict(agent: &ItemAgent) -> serde_json::Value {
    let verdict: &RestoreVerdict = &agent.restore;
    serde_json::to_value(verdict).unwrap()
}

/// Scenario: List an interrupted Claude or Codex pane, or a dispatched single Claude or Codex agent, with a recorded conversation. The list names that agent and offers resume using its latest session, without checking whether its folder exists.
#[spec("journal/restore/001")]
#[test]
fn journal_restore_001_single_agents_offer_resume_from_the_latest_session() {
    use crate::event::AgentType;
    for (launch, kind) in [
        (Launch::Pane, ItemKind::Agent),
        (Launch::Dispatch, ItemKind::Unit),
    ] {
        // #2492: Codex is resumed like Claude Code.
        for agent_type in [AgentType::ClaudeCode, AgentType::Codex] {
            let mut j = Journal::default();
            let (w, a) = (work(1), attempt(OLD, 1));
            j.opened(
                &w,
                launch,
                None,
                Refs::default(),
                Some(abs("/home/someone/code/p").as_str()),
            )
            .started(&w, &a);
            restore_session(&mut j, &w, &a, agent_type.clone(), "old-invalid-id");
            restore_session(&mut j, &w, &a, agent_type.clone(), RESTORE_SESSION);
            j.ended(&w, &a, EndHow::Interrupted);
            // Reader order is not session order: the higher seq wins.
            j.lines.swap(2, 3);
            let list = derive_in(&j, vec![restore_record(&w, &a, agent_type.clone())], &[]);
            assert_eq!(list.items.len(), 1);
            let item = &list.items[0];
            assert_eq!(item.kind, kind);
            assert_eq!(item.agents.len(), 1);
            assert_eq!(item.agents_omitted, 0);
            let agent: &ItemAgent = &item.agents[0];
            assert_eq!(agent.attempt.to_string(), a.to_string());
            assert_eq!(agent.name.as_deref(), Some("saved agent"));
            assert_eq!(agent.agent_type, Some(agent_type));
            assert_eq!(agent.role, None);
            assert_eq!(
                agent.folder.as_deref(),
                Some(abs("/home/someone/code/p").as_str())
            );
            assert_eq!(
                restore_verdict(agent),
                serde_json::json!({"kind": "resume"})
            );
            let mut old_reply = serde_json::to_value(item).unwrap();
            old_reply.as_object_mut().unwrap().remove("agents");
            old_reply.as_object_mut().unwrap().remove("agents_omitted");
            let old_item: InterruptedItem = serde_json::from_value(old_reply).unwrap();
            assert!(
                old_item.agents.is_empty(),
                "older daemons omit the additive fields"
            );
            assert_eq!(old_item.agents_omitted, 0);
        }
    }
}

/// Scenario: List an interrupted team with twenty distinct agent attempts. The derived item names all twenty, and the reply the clients get carries at most sixteen and reports how many were omitted, so the restored-agent list remains bounded.
#[spec("journal/restore/001")]
#[test]
fn journal_restore_001_agent_lists_are_bounded_with_an_omitted_count() {
    use crate::event::AgentType;
    let mut j = Journal::default();
    let w = work(1);
    j.opened(&w, Launch::Orchestration, None, Refs::default(), None);
    let mut records = Vec::new();
    for n in 1..=20 {
        let a = attempt(OLD, n);
        j.started(&w, &a).ended(&w, &a, EndHow::Interrupted);
        records.push(restore_record(&w, &a, AgentType::ClaudeCode));
    }
    let mut list = derive_in(&j, records, &[]);
    // Issue #2751: what the restore and the forecast read is every agent.
    assert_eq!(list.items[0].agents.len(), 20);
    assert_eq!(list.items[0].agents_omitted, 0);
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    let item = &list.items[0];
    assert_eq!(item.agents.len(), 16);
    assert_eq!(item.agents_omitted, 4);
    let attempts: std::collections::HashSet<_> = item
        .agents
        .iter()
        .map(|agent| agent.attempt.to_string())
        .collect();
    assert_eq!(attempts.len(), 16, "distinct attempts, not duplicate rows");
}

/// Scenario: List an interrupted plain agent whose pane ran seventeen attempts, each in a conversation of its own except the seventeenth, which is in the first one's conversation. Neither the first nor the seventeenth is offered a resume, and a reply of sixteen, the fifteen that can come back first, still shows the first as ambiguous, because the seventeenth, left out of it, shares its conversation.
#[spec("journal/restore/037")]
#[test]
fn journal_restore_037_an_agent_left_out_of_the_list_still_makes_a_shared_conversation_ambiguous() {
    use crate::event::AgentType;
    let session = |n: u64| format!("{n:08x}-0000-4cde-8fab-0123456789ab");
    let mut j = Journal::default();
    let w = work(1);
    j.opened(
        &w,
        Launch::Pane,
        None,
        pane_refs("pane-1"),
        Some(abs("/home/someone/code/p").as_str()),
    );
    let mut records = Vec::new();
    let count = MAX_ITEM_AGENTS as u64 + 1;
    for n in 1..=count {
        let a = attempt(OLD, n);
        j.started(&w, &a);
        // The last attempt, the one the list leaves out, is in the first's
        // conversation.
        let id = if n == count { session(1) } else { session(n) };
        restore_session(&mut j, &w, &a, AgentType::ClaudeCode, &id);
        j.ended(&w, &a, EndHow::Interrupted);
        records.push(restore_record(&w, &a, AgentType::ClaudeCode));
    }
    let mut list = derive_in(&j, records, &[]);
    let ambiguous = RestoreVerdict::NotRestorable {
        reason: RestoreReason::AmbiguousRecord,
    };
    let derived = &list.items[0].agents;
    assert_eq!(derived.len(), MAX_ITEM_AGENTS + 1);
    let verdict_of = |n: u64| {
        let wanted = attempt(OLD, n);
        derived
            .iter()
            .find(|a| a.attempt == wanted)
            .unwrap()
            .restore
    };
    assert_eq!(verdict_of(1), ambiguous, "it shares its conversation");
    assert_eq!(verdict_of(MAX_ITEM_AGENTS as u64 + 1), ambiguous);
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    let item = &list.items[0];
    assert_eq!(item.agents.len(), MAX_ITEM_AGENTS);
    assert_eq!(item.agents_omitted, 1);
    // All seventeen were interrupted: the fifteen that can come back lead,
    // then the two that share a conversation, in the order they started, so
    // the seventeenth is the one left out.
    for agent in &item.agents[..MAX_ITEM_AGENTS - 1] {
        assert_eq!(agent.restore, RestoreVerdict::Resume, "{}", agent.attempt);
    }
    let last = item.agents.last().unwrap();
    assert_eq!(last.attempt.to_string(), attempt(OLD, 1).to_string());
    assert_eq!(
        last.restore, ambiguous,
        "the omitted agent shares its conversation"
    );
}

/// Scenario: List an interrupted unit whose team ran twenty agents: sixteen finished before the restart, then four were interrupted by it with their conversations recorded. The reply the clients get lists the four interrupted agents first, each offered a resume, then the newest finished ones, leaves the four oldest finished ones out, and says "4 more agents are not shown." rather than calling them older; it does the same when the read is incomplete, and keeps a finished agent of the unit's own work that is newer than its delegation's.
#[spec("journal/restore/285")]
#[test]
fn journal_restore_285_a_cut_agent_list_keeps_the_interrupted_agents() {
    use crate::event::AgentType;
    let session = |n: u64| format!("{n:08x}-0000-4cde-8fab-0123456789ab");
    let mut j = Journal::default();
    let w = work(1);
    j.opened(&w, Launch::Dispatch, None, Refs::default(), None);
    let mut records = Vec::new();
    let finished = MAX_ITEM_AGENTS as u64;
    for n in 1..=finished + 4 {
        let a = attempt(OLD, n);
        j.started(&w, &a);
        if n > finished {
            restore_session(&mut j, &w, &a, AgentType::ClaudeCode, &session(n));
            j.ended(&w, &a, EndHow::Interrupted);
        } else {
            j.ended(&w, &a, EndHow::Exited);
        }
        records.push(restore_record(&w, &a, AgentType::ClaudeCode));
    }
    let shown = |item: &InterruptedItem| -> Vec<String> {
        item.agents.iter().map(|a| a.attempt.to_string()).collect()
    };
    // The interrupted ones in the order they started, then the finished
    // ones, newest first.
    let expected: Vec<String> = (finished + 1..=finished + 4)
        .chain((5..=finished).rev())
        .map(|n| attempt(OLD, n).to_string())
        .collect();
    let mut list = derive_in(&j, records.clone(), &[]);
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    let item = &list.items[0];
    assert_eq!(item.agents.len(), MAX_ITEM_AGENTS);
    assert_eq!(item.agents_omitted, 4);
    assert_eq!(shown(item), expected);
    for agent in &item.agents[..4] {
        assert_eq!(agent.restore, RestoreVerdict::Resume, "{}", agent.attempt);
    }
    // Review (Qodo #3): an incomplete read gives every agent the same
    // verdict, and the interrupted ones still come first.
    let mut incomplete = launches(records.clone());
    incomplete.truncated = true;
    let mut list = derive_with_home(&j.read(), &incomplete, live_only, &[], &home());
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    assert_eq!(shown(&list.items[0]), expected);
    assert_eq!(
        agents_omitted_sentence(item.agents_omitted),
        "4 more agents are not shown."
    );
    assert_eq!(agents_omitted_sentence(1), "1 more agent is not shown.");
    // Review (Qodo #7): a show keeps the same agents as the list.
    let derived = derive_in(&j, records, &[]);
    let show = fit_show(
        derived.items[0].clone(),
        &[],
        false,
        MAX_REPLY_BYTES,
        |_| unreachable!("no report is read"),
    );
    assert_eq!(shown(&show.item), expected);
    assert_eq!(show.item.agents_omitted, 4);

    // Review (Qodo, second round): sixteen older interrupted agents with no
    // launch record cannot come back; a newer one with its conversation can,
    // and leads the list rather than being left out of it.
    let mut j = Journal::default();
    let w = work(4);
    j.opened(&w, Launch::Dispatch, None, Refs::default(), None);
    for n in 1..=finished {
        let a = attempt(OLD, n);
        j.started(&w, &a).ended(&w, &a, EndHow::Interrupted);
    }
    let resumable = attempt(OLD, finished + 1);
    j.started(&w, &resumable);
    restore_session(&mut j, &w, &resumable, AgentType::ClaudeCode, &session(99));
    j.ended(&w, &resumable, EndHow::Interrupted);
    let record = restore_record(&w, &resumable, AgentType::ClaudeCode);
    let mut list = derive_in(&j, vec![record], &[]);
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    let item = &list.items[0];
    assert_eq!(item.agents_omitted, 1);
    assert_eq!(item.agents[0].attempt, resumable);
    assert_eq!(item.agents[0].restore, RestoreVerdict::Resume);
    assert_eq!(
        item.agents[1].attempt,
        attempt(OLD, 1),
        "the others follow in the order they started"
    );

    // Review (Qodo #4): newest by when each attempt started, across the
    // item's works. A delegation's seventeen finished attempts started first,
    // then the unit's own finished one and an interrupted one: the unit's
    // finished attempt is the newest, so it is kept and the delegation's
    // oldest is left out.
    let mut j = Journal::default();
    let (unit, task) = (work(2), work(3));
    j.opened(&unit, Launch::Dispatch, None, Refs::default(), None);
    j.opened(
        &task,
        Launch::Delegation,
        Some(&unit),
        Refs::default(),
        None,
    );
    for n in 1..=finished + 1 {
        let a = attempt(OLD, n);
        j.started(&task, &a).ended(&task, &a, EndHow::Exited);
    }
    let newest = attempt(OLD, finished + 2);
    j.started(&unit, &newest)
        .ended(&unit, &newest, EndHow::Exited);
    let stopped = attempt(OLD, finished + 3);
    j.started(&unit, &stopped)
        .ended(&unit, &stopped, EndHow::Interrupted);
    let mut list = derive_in(&j, Vec::new(), &[]);
    fit_list(&mut list, MAX_REPLY_BYTES, 0);
    let item = &list.items[0];
    assert_eq!(item.agents_omitted, 3);
    assert_eq!(item.agents[0].attempt, stopped);
    assert_eq!(item.agents[1].attempt, newest);
    assert_eq!(
        item.agents.last().unwrap().attempt,
        attempt(OLD, 4),
        "the delegation's three oldest are left out"
    );
}

/// Scenario: List an interrupted Pi and an interrupted OpenCode, each with the conversation id the agent itself reported. Both offer resume by that id; an OpenCode line an older deck wrote, without the mark that its id is OpenCode's own, offers Start over because its id may name an older conversation, and an id of the wrong syntax offers Start over as invalid.
#[spec("journal/restore/070")]
#[test]
fn journal_restore_070_pi_and_opencode_resume_by_their_own_session_id() {
    use crate::event::AgentType;
    const OPENCODE_SESSION: &str = "ses_dcd3fa97affeKRgAjkAjbDbTwm";
    let verdict = |agent: AgentType, id: &str, own: bool| {
        let mut j = Journal::default();
        let (w, a) = pane(&mut j, 1);
        j.push(
            a.run(),
            Event::AttemptSession {
                work: w.clone(),
                attempt: a.clone(),
                session: id.into(),
                agent: agent.clone(),
                own,
            },
        );
        j.ended(&w, &a, EndHow::Interrupted);
        let mut r = restore_record(&w, &a, agent.clone());
        r.command = crate::agent_registry::spec(&agent)
            .default_command
            .map(str::to_string);
        let list = derive_in(&j, vec![r], &[]);
        restore_verdict(&list.items[0].agents[0])
    };
    let resume = serde_json::json!({"kind": "resume"});
    assert_eq!(verdict(AgentType::Pi, RESTORE_SESSION, true), resume);
    assert_eq!(
        verdict(AgentType::Pi, RESTORE_SESSION, false),
        resume,
        "no older deck recorded Pi's"
    );
    assert_eq!(verdict(AgentType::OpenCode, OPENCODE_SESSION, true), resume);
    assert_eq!(
        verdict(AgentType::OpenCode, OPENCODE_SESSION, false),
        serde_json::json!({"kind": "start_over", "reason": "no-session-id"}),
        "an older deck recorded the folder's first session for OpenCode"
    );
    assert_eq!(
        verdict(AgentType::OpenCode, RESTORE_SESSION, true),
        serde_json::json!({"kind": "start_over", "reason": "session-id-invalid"})
    );
    assert_eq!(
        verdict(AgentType::Pi, OPENCODE_SESSION, true),
        serde_json::json!({"kind": "start_over", "reason": "session-id-invalid"})
    );
}

/// Scenario: List interrupted agents that cannot resume, a default shell among them, and list a team's roles and multi-attempt units. Fresh starts are offered for the unsupported single agents, and an interrupted Antigravity is offered a resume; a team role whose seat was recorded resumes in it, one an older deck started without its seat says role-seat-unknown, and a unit's delegated generation resumes.
#[spec("journal/restore/002")]
#[test]
fn journal_restore_002_gaps_start_over_and_teams_wait_for_orchestration_restore() {
    use crate::event::AgentType;
    // #2629: Antigravity resumes, confirmed from its debug log.
    {
        let mut j = Journal::default();
        let (w, a) = pane(&mut j, 1);
        restore_session(&mut j, &w, &a, AgentType::Antigravity, RESTORE_SESSION);
        j.ended(&w, &a, EndHow::Interrupted);
        let mut r = restore_record(&w, &a, AgentType::Antigravity);
        r.command = Some("agy".to_string());
        let list = derive_in(&j, vec![r], &[]);
        assert_eq!(
            restore_verdict(&list.items[0].agents[0]),
            serde_json::json!({"kind": "resume"})
        );
    }
    let _cannot_resume =
        crate::agent_registry::without_resume_for_test::stand_in(AgentType::OpenCode);
    for agent_type in [AgentType::OpenCode, AgentType::None] {
        let mut j = Journal::default();
        let (w, a) = pane(&mut j, 1);
        restore_session(&mut j, &w, &a, agent_type.clone(), RESTORE_SESSION);
        j.ended(&w, &a, EndHow::Interrupted);
        let mut r = restore_record(&w, &a, agent_type.clone());
        r.command = crate::agent_registry::spec(&agent_type)
            .default_command
            .map(str::to_string);
        if agent_type == AgentType::None {
            r.agent_type = None;
        }
        let list = derive_in(&j, vec![r], &[]);
        let reason = if agent_type == AgentType::None {
            "default-shell"
        } else {
            "agent-cannot-resume"
        };
        assert_eq!(
            restore_verdict(&list.items[0].agents[0]),
            serde_json::json!({"kind": "start_over", "reason": reason})
        );
    }

    for (launch, seated) in [
        (Launch::Orchestration, false),
        (Launch::Dispatch, false),
        (Launch::Orchestration, true),
    ] {
        let mut j = Journal::default();
        let w = work(1);
        j.opened(&w, launch, None, Refs::default(), None);
        let mut records = Vec::new();
        for (n, role) in [(1, "orchestrator"), (2, "coder")] {
            let a = attempt(OLD, n);
            j.push(
                OLD,
                Event::AttemptStarted {
                    work: w.clone(),
                    attempt: a.clone(),
                    pane: role.into(),
                    agent: n,
                    role: Some(role.into()),
                },
            );
            let session = format!("00000000-0000-4000-8000-00000000000{n}");
            restore_session(&mut j, &w, &a, AgentType::ClaudeCode, &session);
            j.ended(&w, &a, EndHow::Interrupted);
            let mut r = restore_record(&w, &a, AgentType::ClaudeCode);
            r.role = Some(role.into());
            if seated {
                r.orchestration = Some("team".into());
                r.orchestration_id = Some("team-instance".into());
                r.seat = Some(crate::launch_records::RoleSeat {
                    role_index: n as usize - 1,
                    is_start_role: n == 1,
                    orchestration_cwd: r.cwd.clone(),
                    display_title: None,
                });
            }
            records.push(r);
        }
        let list = derive_in(&j, records, &[]);
        assert_eq!(list.items[0].agents.len(), 2);
        for agent in &list.items[0].agents {
            assert!(matches!(
                agent.role.as_deref(),
                Some("orchestrator" | "coder")
            ));
            let expected = if seated {
                serde_json::json!({"kind": "resume"})
            } else {
                serde_json::json!({"kind": "none", "reason": "role-seat-unknown"})
            };
            assert_eq!(restore_verdict(agent), expected, "{launch:?}");
            // PR #2660 fix24: the instance the role served, from its
            // launch record, so a client can match it to an open tab.
            assert_eq!(
                agent.orchestration_id.as_deref(),
                seated.then_some("team-instance"),
                "{launch:?}"
            );
        }
        if seated {
            // An identity is not cut to fit: one too long is left out.
            let mut long = list.clone();
            long.items[0].agents[0].orchestration_id = Some("o".repeat(MAX_FIELD_BYTES + 1));
            fit_list(&mut long, MAX_REPLY_BYTES, 0);
            assert_eq!(long.items[0].agents[0].orchestration_id, None);
            assert_eq!(
                long.items[0].agents[1].orchestration_id.as_deref(),
                Some("team-instance")
            );
            let wire = serde_json::to_value(&list.items[0].agents[0]).unwrap();
            assert_eq!(wire["orchestration_id"], "team-instance");
            let unseated = serde_json::to_value(ItemAgent {
                waiting: None,
                orchestration_id: None,
                ..list.items[0].agents[0].clone()
            })
            .unwrap();
            assert!(
                unseated.get("orchestration_id").is_none(),
                "absent from the wire when unknown, as an older daemon sends it"
            );
        }
    }

    // PRD #1790 Stage 4: one distinct attempt with a delegation is restored
    // like any other agent.
    let mut j = Journal::default();
    let (w, a) = (work(1), attempt(OLD, 1));
    j.opened(&w, Launch::Dispatch, None, Refs::default(), None)
        .started(&w, &a);
    let delegated = work(2);
    j.opened(
        &delegated,
        Launch::Delegation,
        Some(&w),
        Refs::default(),
        None,
    )
    .started(&delegated, &a);
    restore_session(&mut j, &w, &a, AgentType::ClaudeCode, RESTORE_SESSION);
    j.ended(&w, &a, EndHow::Interrupted);
    let list = derive_in(&j, vec![restore_record(&w, &a, AgentType::ClaudeCode)], &[]);
    assert_eq!(
        list.items[0].agents.len(),
        1,
        "a delegated generation is listed once"
    );
    assert_eq!(
        restore_verdict(&list.items[0].agents[0]),
        serde_json::json!({"kind": "resume"})
    );
}

/// Scenario: List interrupted panes with ambiguous, absent or moved launch records, a record an older deck wrote without the old process's identity, an invalid or absent conversation id, and incomplete reads. Each agent remains visible with a specific refusal or fresh-start reason instead of being offered resume.
#[spec("journal/restore/003")]
#[test]
fn journal_restore_003_bad_evidence_never_offers_resume() {
    use crate::event::AgentType;
    for (case, kind, reason) in [
        ("duplicate", "none", "ambiguous-record"),
        ("wrong-work", "none", "ambiguous-record"),
        ("shared-attempt", "none", "ambiguous-record"),
        ("moved", "none", "folder-moved"),
        ("missing", "none", "no-launch-record"),
        ("invalid", "start_over", "session-id-invalid"),
        ("no-session", "start_over", "no-session-id"),
        ("legacy", "start_over", "old-process-unknown"),
        ("legacy-no-start", "start_over", "old-process-unknown"),
        ("journal-incomplete", "none", "incomplete-read"),
        ("launch-incomplete", "none", "incomplete-read"),
        ("launch-skipped", "none", "incomplete-read"),
        ("journal-newer", "none", "incomplete-read"),
        ("journal-unknown-kind", "none", "incomplete-read"),
    ] {
        let mut j = Journal::default();
        let (w, a) = pane(&mut j, 1);
        if case != "no-session" {
            restore_session(
                &mut j,
                &w,
                &a,
                AgentType::ClaudeCode,
                if case == "invalid" {
                    "--continue"
                } else {
                    RESTORE_SESSION
                },
            );
        }
        j.ended(&w, &a, EndHow::Interrupted);
        let mut r = restore_record(&w, &a, AgentType::ClaudeCode);
        if case == "legacy" {
            r.pid = None;
            r.pid_start = None;
        }
        if case == "legacy-no-start" {
            r.pid_start = None;
        }
        if case == "moved" {
            r.cwd = None;
            r.cwd_moved_from = Some(abs("/home/someone/code/p"));
        }
        if case == "wrong-work" {
            r.work = work(99);
        }
        if case == "shared-attempt" {
            let other = work(2);
            j.opened(&other, Launch::Pane, None, Refs::default(), None)
                .started(&other, &a)
                .ended(&other, &a, EndHow::Interrupted);
        }
        let mut records = launches(match case {
            "duplicate" => vec![r.clone(), r],
            "missing" => Vec::new(),
            _ => vec![r],
        });
        j.truncated = case == "journal-incomplete";
        records.truncated = case == "launch-incomplete";
        records.skipped = usize::from(case == "launch-skipped");
        let mut read = j.read();
        read.stats.newer_version = usize::from(case == "journal-newer");
        read.stats.unknown_kind = usize::from(case == "journal-unknown-kind");
        let list = derive_with_home(&read, &records, live_only, &[], &home());
        let item = list.items.iter().find(|item| item.id == w).unwrap();
        assert_eq!(
            item.agents.len(),
            1,
            "{case}: the refused agent stays visible"
        );
        assert_eq!(
            restore_verdict(&item.agents[0]),
            serde_json::json!({"kind": kind, "reason": reason}),
            "{case}"
        );
        if case.ends_with("incomplete") || case == "launch-skipped" || case.starts_with("journal-")
        {
            assert!(list.incomplete, "{case}");
        }
    }
}

/// PRD #1790 stage 3 (review R5): with many interrupted agents, each still
/// gets the latest session of its own attempt, now read from the index built
/// in one pass rather than from a scan of the whole journal per agent.
#[test]
fn many_interrupted_agents_each_resume_their_own_latest_session() {
    use crate::event::AgentType;
    const AGENTS: u64 = 600;
    let session =
        |n: u64, generation: u64| format!("{n:08x}-{generation:04x}-4cde-8fab-0123456789ab");
    let mut j = Journal::default();
    let mut records = Vec::new();
    for n in 1..=AGENTS {
        let (w, a) = pane(&mut j, n);
        restore_session(&mut j, &w, &a, AgentType::ClaudeCode, &session(n, 1));
        restore_session(&mut j, &w, &a, AgentType::ClaudeCode, &session(n, 2));
        j.ended(&w, &a, EndHow::Interrupted);
        records.push(restore_record(&w, &a, AgentType::ClaudeCode));
    }
    let read = j.read();
    let list = derive_with_home(&read, &launches(records), live_only, &[], &home());
    assert_eq!(list.items.len(), AGENTS as usize);
    for n in 1..=AGENTS {
        let item = list.items.iter().find(|item| item.id == work(n)).unwrap();
        assert_eq!(item.agents.len(), 1);
        assert_eq!(item.agents[0].restore, RestoreVerdict::Resume, "agent {n}");
        assert_eq!(
            crate::work_journal::latest_session_of(&read.lines, &item.agents[0].attempt)
                .map(|(id, _)| id.to_string()),
            Some(session(n, 2)),
        );
    }
    let indexed = crate::work_journal::latest_sessions(&read.lines);
    assert_eq!(indexed.len(), AGENTS as usize);
    for (attempt, report) in indexed {
        assert_eq!(
            crate::work_journal::latest_session_of(&read.lines, attempt).map(|(id, _)| id),
            Some(report.session)
        );
    }
}

const DECK: &str = "abcdefgh";
const OLD: &str = "runold";
const LIVE: &str = "runlive";

fn home() -> PathBuf {
    PathBuf::from(abs("/home/someone"))
}

/// `path`, written as a Unix absolute path, as an absolute path where the
/// tests run: under `C:` with `\\` separators on Windows, where a path that
/// starts with `/` is not absolute and so names no folder an agent ran in.
fn abs(path: &str) -> String {
    if cfg!(windows) {
        format!("C:{}", path.replace('/', "\\"))
    } else {
        path.to_string()
    }
}

fn work(n: u64) -> WorkId {
    WorkId::parse(&format!("w-{DECK}-{n:016x}")).unwrap()
}

fn attempt(run: &str, agent: u64) -> AttemptId {
    AttemptId::new(run, agent).unwrap()
}

fn workspace(path: &str) -> Workspace {
    Workspace::from_path_with_home(Path::new(path), &home()).unwrap()
}

/// A journal built line by line, one second apart.
#[derive(Default)]
struct Journal {
    lines: Vec<Line>,
    truncated: bool,
}

impl Journal {
    fn push(&mut self, run: &str, event: Event) -> &mut Self {
        let seq = self.lines.len() as u64 + 1;
        self.lines.push(Line {
            v: 1,
            seq,
            ts_ms: 1_000 * seq,
            run: run.to_string(),
            event,
        });
        self
    }

    fn opened(
        &mut self,
        w: &WorkId,
        launch: Launch,
        parent: Option<&WorkId>,
        refs: Refs,
        ws: Option<&str>,
    ) -> &mut Self {
        self.push(
            OLD,
            Event::Opened {
                work: w.clone(),
                launch,
                parent: parent.cloned(),
                refs: Box::new(refs),
                workspace: ws.map(workspace),
            },
        )
    }

    fn started(&mut self, w: &WorkId, a: &AttemptId) -> &mut Self {
        let run = a.run().to_string();
        self.push(
            &run,
            Event::AttemptStarted {
                work: w.clone(),
                attempt: a.clone(),
                pane: "pane".into(),
                agent: 1,
                role: None,
            },
        )
    }

    fn ended(&mut self, w: &WorkId, a: &AttemptId, how: EndHow) -> &mut Self {
        self.push(
            LIVE,
            Event::AttemptEnded {
                work: w.clone(),
                attempt: a.clone(),
                how,
                code: None,
                cause: None,
            },
        )
    }

    fn closed(&mut self, w: &WorkId, how: CloseHow) -> &mut Self {
        self.push(
            LIVE,
            Event::Closed {
                work: w.clone(),
                how,
            },
        )
    }

    fn reported(
        &mut self,
        w: &WorkId,
        report_id: &str,
        destination: Destination,
        to: Option<&WorkId>,
    ) -> &mut Self {
        let run = OLD.to_string();
        self.push(
            &run,
            Event::Reported {
                work: w.clone(),
                report_id: report_id.into(),
                task_id: Some(format!("task-{report_id}")),
                unit_id: None,
                destination,
                to: to.cloned(),
            },
        )
    }

    fn read(&self) -> JournalRead {
        JournalRead {
            lines: self.lines.clone(),
            stats: ReadStats {
                truncated: self.truncated,
                ..ReadStats::default()
            },
        }
    }
}

fn record(w: &WorkId, a: &AttemptId, name: &str, cwd: Option<&str>) -> LaunchRecord {
    LaunchRecord {
        pane_kind: None,
        authoring_kind: None,
        v: SCHEMA_VERSION,
        work: w.clone(),
        attempt: a.clone(),
        command: Some("claude".into()),
        shell: None,
        agent_type: None,
        cwd: cwd.map(str::to_string),
        cwd_moved_from: None,
        cwd_identity: None,
        name: Some(name.into()),
        role: None,
        orchestration: None,
        orchestration_id: None,
        ts_ms: 5,
        pid: None,
        pid_start: None,
        job: None,
        boot: None,
        elevated: None,
        launch_nonce: None,
        restore_of: None,
        outside_launcher: false,
        seat: None,
    }
}

fn launches(records: Vec<LaunchRecord>) -> LaunchRead {
    LaunchRead {
        records,
        skipped: 0,
        truncated: false,
    }
}

fn live_only(run: &str) -> bool {
    run == LIVE
}

fn derive_in(
    journal: &Journal,
    records: Vec<LaunchRecord>,
    kept: &[KeptReport],
) -> InterruptedList {
    derive_with_home(
        &journal.read(),
        &launches(records),
        live_only,
        kept,
        &home(),
    )
}

fn ids(list: &InterruptedList) -> Vec<WorkId> {
    list.items.iter().map(|item| item.id.clone()).collect()
}

fn pane_refs(pane: &str) -> Refs {
    Refs {
        pane: Some(pane.into()),
        ..Refs::default()
    }
}

/// A plain pane work on the dead run with one attempt.
fn pane(j: &mut Journal, n: u64) -> (WorkId, AttemptId) {
    let (w, a) = (work(n), attempt(OLD, n));
    j.opened(
        &w,
        Launch::Pane,
        None,
        pane_refs(&format!("pane-{n}")),
        Some(abs("/home/someone/code/p").as_str()),
    );
    j.started(&w, &a);
    (w, a)
}

#[test]
fn an_interrupted_work_is_listed_and_a_finished_or_closed_one_is_not() {
    let mut j = Journal::default();
    let (interrupted, a1) = pane(&mut j, 1);
    j.ended(&interrupted, &a1, EndHow::Interrupted);
    let (exited, a2) = pane(&mut j, 2);
    j.ended(&exited, &a2, EndHow::Exited);
    let (closed, a3) = pane(&mut j, 3);
    j.ended(&closed, &a3, EndHow::Interrupted)
        .closed(&closed, CloseHow::PaneClosed);
    let (dismissed, a4) = pane(&mut j, 4);
    j.ended(&dismissed, &a4, EndHow::Interrupted)
        .closed(&dismissed, CloseHow::Dismissed);
    let (reclaimed, a5) = pane(&mut j, 5);
    j.ended(&reclaimed, &a5, EndHow::Interrupted)
        .closed(&reclaimed, CloseHow::Reclaimed);

    let list = derive_in(&j, Vec::new(), &[]);
    assert_eq!(ids(&list), vec![interrupted.clone()]);
    let item = &list.items[0];
    assert_eq!(item.kind, ItemKind::Agent);
    assert_eq!(item.name.as_deref(), Some("pane-1"));
    assert_eq!(
        item.worktree.as_deref(),
        Some(abs("/home/someone/code/p").as_str())
    );
    assert_eq!(item.launcher, None);
    assert!(!list.incomplete);
}

#[test]
fn a_live_runs_open_attempt_is_not_listed() {
    let mut j = Journal::default();
    // An attempt of a live run with no end: running, not interrupted.
    let (running, live) = (work(1), attempt(LIVE, 1));
    j.opened(&running, Launch::Pane, None, pane_refs("running"), None)
        .started(&running, &live);
    // A work interrupted before the restart and started again under the live
    // run: it is running again, so it is not listed either.
    let (resumed, before) = pane(&mut j, 2);
    let after = attempt(LIVE, 2);
    j.ended(&resumed, &before, EndHow::Interrupted)
        .started(&resumed, &after);

    let list = derive_in(&j, Vec::new(), &[]);
    assert!(list.items.is_empty(), "{list:?}");
}

#[test]
fn a_dead_runs_attempt_with_no_end_yet_counts_as_interrupted() {
    let mut j = Journal::default();
    // Startup recovery has not written the end yet.
    let (pending, _) = pane(&mut j, 1);

    let list = derive_in(&j, Vec::new(), &[]);
    assert_eq!(ids(&list), vec![pending]);
    assert_eq!(
        list.items[0].last_entry,
        LastEntry {
            kind: "attempt_started".into(),
            ts_ms: 2_000
        }
    );
}

#[test]
fn a_dispatch_with_an_orchestration_child_rolls_up_to_one_unit_item() {
    let mut j = Journal::default();
    // The dispatcher's pane: the launcher, listed as its own agent item.
    let (dispatcher, dispatcher_attempt) = pane(&mut j, 1);
    j.ended(&dispatcher, &dispatcher_attempt, EndHow::Interrupted);
    let unit = work(2);
    j.opened(
        &unit,
        Launch::Dispatch,
        Some(&dispatcher),
        Refs {
            branch: Some("agent/dispatch-fix".into()),
            unit_id: Some("u-1".into()),
            ..Refs::default()
        },
        Some(abs("/home/someone/code/repo-fix").as_str()),
    );
    let team = work(3);
    j.opened(
        &team,
        Launch::Orchestration,
        Some(&unit),
        Refs {
            orchestration: Some("team".into()),
            orchestration_id: Some("o-1".into()),
            ..Refs::default()
        },
        Some(abs("/home/someone/code/repo-fix").as_str()),
    );
    let (orchestrator, coder) = (attempt(OLD, 3), attempt(OLD, 4));
    j.started(&team, &orchestrator).started(&team, &coder);
    // A delegation to the coder, still open, and an earlier one that finished.
    let (task, done) = (work(4), work(5));
    let task_refs = Refs {
        task_id: Some("m-1".into()),
        ..Refs::default()
    };
    j.opened(
        &done,
        Launch::Delegation,
        Some(&team),
        task_refs.clone(),
        None,
    )
    .started(&done, &coder)
    .closed(&done, CloseHow::TaskDone);
    j.opened(&task, Launch::Delegation, Some(&team), task_refs, None)
        .started(&task, &coder);
    j.ended(&team, &orchestrator, EndHow::Interrupted)
        .ended(&team, &coder, EndHow::Interrupted);

    let records = vec![
        record(&dispatcher, &dispatcher_attempt, "dispatcher", None),
        // Joined although a delegation also holds the coder's attempt.
        record(
            &team,
            &coder,
            "coder",
            Some(abs("/srv/real/repo-fix").as_str()),
        ),
        record(
            &team,
            &orchestrator,
            "orchestrator",
            Some(abs("/home/someone/code/repo-fix").as_str()),
        ),
    ];
    let list = derive_in(&j, records, &[]);
    assert_eq!(ids(&list), vec![unit.clone(), dispatcher.clone()]);
    let item = &list.items[0];
    assert_eq!(item.kind, ItemKind::Unit);
    assert_eq!(item.branch.as_deref(), Some("agent/dispatch-fix"));
    assert_eq!(item.name.as_deref(), Some("team"));
    assert_eq!(item.launcher.as_deref(), Some("dispatcher"));
    // The cwd that redacts to the workspace is preferred; the other is not
    // the same place.
    assert_eq!(
        item.worktree.as_deref(),
        Some(abs("/home/someone/code/repo-fix").as_str())
    );
    assert_eq!(list.items[1].kind, ItemKind::Agent);

    assert_eq!(
        works_under(&j.read(), &unit),
        vec![unit.clone(), team.clone(), task.clone()]
    );
}

/// Issue #222: a daemon from before scheduled issue dispatch was removed can
/// still list an `issue_dispatch` item. This build reads that kind as an
/// agent rather than failing the whole list over it.
#[test]
fn an_issue_dispatch_item_from_an_older_daemon_reads_as_an_agent() {
    let kind: ItemKind = serde_json::from_value(serde_json::json!("issue_dispatch")).unwrap();
    assert_eq!(kind, ItemKind::Agent);
    assert_eq!(serde_json::to_value(ItemKind::Agent).unwrap(), "agent");
}

#[test]
fn an_ambiguous_or_mismatched_launch_record_is_ignored() {
    let mut j = Journal::default();
    let (twice, a1) = pane(&mut j, 1);
    let (mismatched, a2) = pane(&mut j, 2);
    let (joined, a3) = pane(&mut j, 3);
    for (w, a) in [(&twice, &a1), (&mismatched, &a2), (&joined, &a3)] {
        j.ended(w, a, EndHow::Interrupted);
    }
    let records = vec![
        // Two records for one attempt.
        record(&twice, &a1, "first", None),
        record(&twice, &a1, "second", None),
        // A record naming a work the journal does not hold its attempt under.
        record(&joined, &a2, "wrong-work", None),
        record(&joined, &a3, "right", None),
    ];
    let list = derive_in(&j, records, &[]);
    let name = |w: &WorkId| {
        list.items
            .iter()
            .find(|item| &item.id == w)
            .and_then(|item| item.name.clone())
    };
    assert_eq!(name(&twice).as_deref(), Some("pane-1"));
    assert_eq!(name(&mismatched).as_deref(), Some("pane-2"));
    assert_eq!(name(&joined).as_deref(), Some("right"));
}

#[test]
fn a_truncated_journal_or_launch_read_marks_the_list_incomplete() {
    let mut j = Journal::default();
    pane(&mut j, 1);
    assert!(!derive_in(&j, Vec::new(), &[]).incomplete);
    j.truncated = true;
    assert!(derive_in(&j, Vec::new(), &[]).incomplete);
    j.truncated = false;
    let cut = LaunchRead {
        truncated: true,
        ..LaunchRead::default()
    };
    assert!(derive_with_home(&j.read(), &cut, live_only, &[], &home()).incomplete);
}

#[test]
fn reports_left_for_a_gone_caller_are_joined_and_acknowledged_ones_are_not() {
    let mut j = Journal::default();
    // A unit that finished before the restart: it is not interrupted, but its
    // reports were never read.
    let unit = work(1);
    let a = attempt(OLD, 1);
    j.opened(
        &unit,
        Launch::Dispatch,
        None,
        Refs {
            branch: Some("agent/dispatch-done".into()),
            ..Refs::default()
        },
        None,
    )
    .started(&unit, &a);
    for id in ["acked", "pinned", "recovered", "unlisted", "missing"] {
        j.reported(&unit, id, Destination::Inbox, None);
    }
    j.ended(&unit, &a, EndHow::Exited)
        .closed(&unit, CloseHow::UnitEnded);
    // A delegation in the live run whose orchestrator was gone: its report
    // went to recovery and is held in this run's own file.
    let team = work(2);
    let task = work(3);
    let coder = attempt(LIVE, 3);
    j.opened(&team, Launch::Orchestration, None, Refs::default(), None)
        .opened(
            &task,
            Launch::Delegation,
            Some(&team),
            Refs::default(),
            None,
        )
        .started(&task, &coder)
        .reported(&task, "set-aside", Destination::Recovery, Some(&team))
        .reported(&task, "delivered", Destination::Inbox, Some(&team))
        .closed(&task, CloseHow::TaskDone);
    // A dismissed unit's unread report is not listed again.
    let gone = work(4);
    j.opened(&gone, Launch::Dispatch, None, Refs::default(), None)
        .reported(&gone, "dismissed-report", Destination::Inbox, None)
        .closed(&gone, CloseHow::UnitEnded)
        .closed(&gone, CloseHow::Dismissed);

    let adopted = |id: &str, state: AdoptedState| {
        let name = crate::retained_store::adopted_name(id, 1_900_000_000, state);
        KeptReport::from_name(LIVE, &name, None).unwrap()
    };
    let own = |id: &str, state: OwnState| {
        KeptReport::from_name(LIVE, &crate::retained_store::own_name(id), Some(state)).unwrap()
    };
    let kept = vec![
        adopted("acked", AdoptedState::Acknowledged),
        adopted("pinned", AdoptedState::Pinned),
        adopted("recovered", AdoptedState::Recovered),
        adopted("unlisted", AdoptedState::Unlisted),
        adopted("dismissed-report", AdoptedState::Pinned),
        own("set-aside", OwnState::Recovered(1_800_000_000)),
        own("delivered", OwnState::Pinned),
    ];
    let list = derive_in(&j, Vec::new(), &kept);
    assert_eq!(ids(&list), vec![team.clone(), unit.clone()]);
    let reports = |w: &WorkId| -> Vec<String> {
        list.items
            .iter()
            .find(|item| &item.id == w)
            .unwrap()
            .reports
            .iter()
            .map(|r| r.report_id.clone())
            .collect()
    };
    assert_eq!(reports(&unit), vec!["pinned", "recovered", "unlisted"]);
    assert_eq!(reports(&team), vec!["set-aside"]);
    let unit_item = list.items.iter().find(|item| item.id == unit).unwrap();
    assert_eq!(unit_item.kind, ItemKind::Unit);
    assert_eq!(unit_item.reports[0].kept_until_ms, Some(1_900_000_000_000));
    assert_eq!(unit_item.reports[0].task_id.as_deref(), Some("task-pinned"));
    let team_item = list.items.iter().find(|item| item.id == team).unwrap();
    assert_eq!(
        team_item.reports[0].kept_until_ms,
        Some((1_800_000_000 + 7 * 24 * 60 * 60) * 1000)
    );
}

/// PRD #1790 decision D8: a unit a restore closed keeps its unread report
/// listed with it; once a person dismisses it, it is not listed.
#[test]
fn a_restored_items_kept_report_stays_listed_until_dismissed() {
    let unit = work(1);
    let mut j = Journal::default();
    j.opened(&unit, Launch::Dispatch, None, Refs::default(), None)
        .reported(&unit, "kept", Destination::Inbox, None)
        .closed(&unit, CloseHow::Restored);
    let name = crate::retained_store::adopted_name("kept", 1_900_000_000, AdoptedState::Pinned);
    let kept = vec![KeptReport::from_name(LIVE, &name, None).unwrap()];

    let list = derive_in(&j, Vec::new(), &kept);
    assert_eq!(ids(&list), vec![unit.clone()]);
    assert_eq!(list.items[0].reports[0].report_id, "kept");
    assert!(
        derive_in(&j, Vec::new(), &[]).items.is_empty(),
        "a restored item with nothing kept is not listed"
    );

    j.closed(&unit, CloseHow::Dismissed);
    assert!(derive_in(&j, Vec::new(), &kept).items.is_empty());
}

#[test]
fn the_list_serialises_with_the_agreed_field_names() {
    let mut j = Journal::default();
    let (w, a) = pane(&mut j, 1);
    j.ended(&w, &a, EndHow::Interrupted);
    let mut list = derive_in(&j, Vec::new(), &[]);
    list.items[0].reports.push(ItemReport {
        report_id: "r1".into(),
        task_id: None,
        unit_id: Some("u-1".into()),
        kept_until_ms: Some(9),
    });
    let json = serde_json::to_value(&list).unwrap();
    assert_eq!(json["incomplete"], false);
    let item = &json["items"][0];
    let mut keys: Vec<&str> = item
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agents",
            "branch",
            "id",
            "kind",
            "last_entry",
            "launcher",
            "name",
            "progress",
            "reports",
            "worktree"
        ]
    );
    assert_eq!(item["kind"], "agent");
    assert_eq!(item["id"], w.as_str());
    assert_eq!(item["last_entry"]["kind"], "attempt_ended");
    assert_eq!(
        item["reports"][0],
        serde_json::json!({"report_id": "r1", "unit_id": "u-1", "kept_until_ms": 9})
    );
    let back: InterruptedList = serde_json::from_value(json).unwrap();
    assert_eq!(back, list);
}

#[test]
fn a_workspace_resolves_to_a_matching_cwd_or_expands_under_home() {
    let ws = workspace(&abs("/home/someone/code/x"));
    assert_eq!(ws.as_str(), "~/code/x");
    assert_eq!(
        workspace_path(
            &ws,
            [
                abs("/elsewhere/x").as_str(),
                abs("/home/someone/code/x").as_str()
            ],
            &home()
        )
        .as_deref(),
        Some(abs("/home/someone/code/x").as_str())
    );
    assert_eq!(
        workspace_path(&ws, [], &PathBuf::from(abs("/home/other"))).as_deref(),
        Some(abs("/home/other/code/x").as_str())
    );
    assert_eq!(
        workspace(&abs("/home/someone")).to_path_with_home(&home()),
        Some(home())
    );
    assert_eq!(
        workspace(&abs("/srv/x")).to_path_with_home(&home()),
        Some(PathBuf::from(abs("/srv/x")))
    );
    // A `~` with no home to expand it against names nothing.
    assert_eq!(ws.to_path_with_home(Path::new("/")), None);
}

#[test]
fn the_interrupted_work_requests_round_trip_with_their_ops_and_omit_their_defaults() {
    use crate::daemon_protocol::{AttachRequest, CallerClaim};
    let wire = |req: &AttachRequest| serde_json::to_value(req).unwrap();
    let back = |value: serde_json::Value| serde_json::from_value::<AttachRequest>(value).unwrap();

    let plain = wire(&AttachRequest::ListInterruptedWork { git: false });
    assert_eq!(plain, serde_json::json!({"op": "list-interrupted-work"}));
    assert!(matches!(
        back(plain),
        AttachRequest::ListInterruptedWork { git: false }
    ));
    let with_git = wire(&AttachRequest::ListInterruptedWork { git: true });
    // Parsed from text: linkage-check reads a bare `"git"` literal in `src/`
    // as a Git program name.
    let expected: serde_json::Value =
        serde_json::from_str(r#"{"op": "list-interrupted-work", "git": true}"#).unwrap();
    assert_eq!(with_git, expected);
    assert!(matches!(
        back(with_git),
        AttachRequest::ListInterruptedWork { git: true }
    ));

    let show = wire(&AttachRequest::ShowInterrupted {
        id: "w-1".into(),
        report: None,
        reports_from: None,
    });
    assert_eq!(
        show,
        serde_json::json!({"op": "show-interrupted", "id": "w-1"})
    );
    assert!(matches!(
        back(show),
        AttachRequest::ShowInterrupted { id, report: None, reports_from: None } if id == "w-1"
    ));
    let one = wire(&AttachRequest::ShowInterrupted {
        id: "w-1".into(),
        report: Some("r-17".into()),
        reports_from: None,
    });
    assert_eq!(
        one,
        serde_json::json!({"op": "show-interrupted", "id": "w-1", "report": "r-17"})
    );
    assert!(matches!(
        back(one),
        AttachRequest::ShowInterrupted { report: Some(r), .. } if r == "r-17"
    ));

    let person = wire(&AttachRequest::ReclaimInterrupted {
        id: "w-1".into(),
        dry_run: false,
        caller: None,
    });
    assert_eq!(
        person,
        serde_json::json!({"op": "reclaim-interrupted", "id": "w-1"})
    );
    let agent = wire(&AttachRequest::ReclaimInterrupted {
        id: "w-1".into(),
        dry_run: true,
        caller: Some(CallerClaim {
            pane_id: "p".into(),
            token: "t".into(),
        }),
    });
    assert_eq!(agent["dry_run"], true);
    assert_eq!(agent["caller"]["pane_id"], "p");
    assert!(matches!(
        back(agent),
        AttachRequest::ReclaimInterrupted { dry_run: true, caller: Some(c), .. } if c.pane_id == "p"
    ));

    let all = wire(&AttachRequest::DismissInterrupted {
        ids: Vec::new(),
        all: true,
        caller: None,
    });
    assert_eq!(
        all,
        serde_json::json!({"op": "dismiss-interrupted", "all": true})
    );
    let some = back(serde_json::json!({"op": "dismiss-interrupted", "ids": ["a", "b"]}));
    assert!(matches!(
        some,
        AttachRequest::DismissInterrupted { ids, all: false, caller: None } if ids == ["a", "b"]
    ));
}

#[test]
fn the_interrupted_work_answers_are_additive_and_decode_unknown_values() {
    use crate::daemon_protocol::AttachResponse;
    let plain = serde_json::to_value(AttachResponse::ok()).unwrap();
    for key in [
        "interrupted_work",
        "interrupted_item",
        "interrupted_reclaim",
        "interrupted_dismiss",
    ] {
        assert!(plain.get(key).is_none(), "{key} is omitted when absent");
    }

    let outcome = ReclaimOutcome {
        id: Some("w-1".into()),
        dry_run: false,
        verdict: ReclaimVerdict::KeptHoldsWorktrees,
        message: reclaim_sentence(ReclaimVerdict::KeptHoldsWorktrees).into(),
        refusal: None,
        worktree: Some("/w".into()),
        branch: Some("b".into()),
        unpushed_commits: Some(3),
        nested_worktrees: vec!["/w/pr".into()],
        recorded: false,
    };
    let dismissed = DismissOutcome {
        dismissed: vec![DismissedItem {
            id: "w-2".into(),
            name: Some("unit".into()),
        }],
        refused: vec![DismissRefused {
            id: "x".into(),
            refusal: Refusal::new(RefusalReason::NotListed),
        }],
        refusal: None,
        incomplete: true,
        dismissed_omitted: 0,
        refused_omitted: 0,
        stopped: None,
    };
    let resp = AttachResponse {
        interrupted_reclaim: Some(outcome.clone()),
        interrupted_dismiss: Some(dismissed.clone()),
        ..AttachResponse::ok()
    };
    let json = serde_json::to_value(&resp).unwrap();
    assert_eq!(
        json["interrupted_reclaim"]["verdict"],
        "kept-holds-worktrees"
    );
    assert_eq!(
        json["interrupted_dismiss"]["refused"][0]["refusal"]["reason"],
        "not-listed"
    );
    let back: AttachResponse = serde_json::from_value(json).unwrap();
    assert_eq!(back.interrupted_reclaim, Some(outcome));
    assert_eq!(back.interrupted_dismiss, Some(dismissed));

    // A newer daemon's value decodes rather than failing the whole answer.
    let verdict: ReclaimVerdict = serde_json::from_value(serde_json::json!("kept-later")).unwrap();
    assert_eq!(verdict, ReclaimVerdict::Unknown);
    let reason: RefusalReason = serde_json::from_value(serde_json::json!("new-reason")).unwrap();
    assert_eq!(reason, RefusalReason::Unknown);
    let pr: PrFact = serde_json::from_value(serde_json::json!("draft")).unwrap();
    assert_eq!(pr, PrFact::Unknown);
    let facts: GitFacts = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(facts, GitFacts::default());
}

#[test]
fn an_id_resolves_exactly_then_by_unique_name_branch_or_suffix() {
    let mut j = Journal::default();
    let (w1, a1) = pane(&mut j, 1);
    j.ended(&w1, &a1, EndHow::Interrupted);
    let (w2, a2) = pane(&mut j, 2);
    j.ended(&w2, &a2, EndHow::Interrupted);
    let mut list = derive_in(&j, Vec::new(), &[]);
    for item in &mut list.items {
        if item.id == w1 {
            item.name = Some("alpha".into());
            item.branch = Some("agent/dispatch-alpha".into());
        } else {
            item.name = Some("alpha".into());
        }
    }
    let id_of = |r: Resolved<'_>| match r {
        Resolved::One(item) => Some(item.id.clone()),
        _ => None,
    };
    assert_eq!(id_of(resolve(&list, w2.as_str())), Some(w2.clone()));
    assert_eq!(
        id_of(resolve(&list, "agent/dispatch-alpha")),
        Some(w1.clone())
    );
    let suffix = &w2.as_str()[w2.as_str().len() - 6..];
    assert_eq!(id_of(resolve(&list, suffix)), Some(w2.clone()));
    assert_eq!(resolve(&list, "alpha"), Resolved::Ambiguous);
    assert_eq!(resolve(&list, "nothing"), Resolved::NotListed);
    assert_eq!(resolve(&list, "  "), Resolved::NotListed);
}

#[test]
fn the_shared_words_read_as_decided() {
    assert_eq!(INTERRUPTED_WORK_TITLE, "Interrupted work");
    assert_eq!(RECLAIM_ACTION, "Reclaim");
    assert_eq!(RECLAIM_EXPLANATION, "remove its worktree, keep its branch");
    assert_eq!(DISMISS_ACTION, "Dismiss");
    assert_eq!(DISMISS_ALL_ACTION, "Dismiss all");
    assert_eq!(
        interrupted_footer(3),
        "3 interrupted items from before the restart"
    );
    assert_eq!(
        interrupted_footer(1),
        "1 interrupted item from before the restart"
    );
    assert_eq!(unpushed_sentence(0), None);
    assert!(unpushed_sentence(2).unwrap().starts_with("2 commits"));
    assert_eq!(
        Refusal::new(RefusalReason::AgentCaller).message,
        REFUSED_AGENT_CALLER
    );
}

#[test]
fn still_interrupted_is_false_once_dismissed_or_resumed() {
    let mut j = Journal::default();
    let (w, a) = pane(&mut j, 1);
    j.ended(&w, &a, EndHow::Interrupted);
    assert!(still_interrupted(&j.read(), &w, live_only));
    let mut resumed = Journal::default();
    let (w2, a2) = pane(&mut resumed, 1);
    resumed.ended(&w2, &a2, EndHow::Interrupted);
    resumed.started(&w2, &attempt(LIVE, 9));
    assert!(!still_interrupted(&resumed.read(), &w2, live_only));
    j.closed(&w, CloseHow::Dismissed);
    assert!(!still_interrupted(&j.read(), &w, live_only));
}

/// Reviewer 1: a report the inbox accepted (`reported destination=inbox`)
/// and later set aside when its caller went away (this run's own file in
/// state recovered) is listed under its producer's item without a restart;
/// one still pinned is not.
#[test]
fn an_inbox_report_set_aside_for_a_gone_caller_is_listed_without_a_restart() {
    let mut j = Journal::default();
    let unit = work(1);
    let a = attempt(LIVE, 1);
    j.opened(&unit, Launch::Dispatch, None, Refs::default(), None)
        .started(&unit, &a)
        .reported(&unit, "set-aside", Destination::Inbox, None)
        .reported(&unit, "still-pinned", Destination::Inbox, None)
        .ended(&unit, &a, EndHow::Exited)
        .closed(&unit, CloseHow::UnitEnded);
    let own = |id: &str, state: OwnState| {
        KeptReport::from_name(LIVE, &crate::retained_store::own_name(id), Some(state)).unwrap()
    };
    let kept = vec![
        own("set-aside", OwnState::Recovered(1_800_000_000)),
        own("still-pinned", OwnState::Pinned),
    ];
    assert!(kept[0].left_for_gone_caller());
    assert!(!kept[1].left_for_gone_caller());
    let list = derive_in(&j, Vec::new(), &kept);
    assert_eq!(ids(&list), vec![unit]);
    let reports: Vec<&str> = list.items[0]
        .reports
        .iter()
        .map(|r| r.report_id.as_str())
        .collect();
    assert_eq!(reports, vec!["set-aside"]);
}

/// Reviewer 5: an item's progress rolls up every work under it: distinct
/// attempts (a delegation's attempt is its worker's, counted once), the
/// roles they ran as in the order first seen, and the delegations opened
/// and closed as done.
#[test]
fn an_items_progress_rolls_up_attempts_roles_and_delegations() {
    let mut j = Journal::default();
    let team = work(1);
    let lead = attempt(OLD, 1);
    let coder = attempt(OLD, 2);
    let tester = attempt(OLD, 3);
    let with_role = |j: &mut Journal, w: &WorkId, a: &AttemptId, role: &str| {
        j.push(
            OLD,
            Event::AttemptStarted {
                work: w.clone(),
                attempt: a.clone(),
                pane: "pane".into(),
                agent: 1,
                role: Some(role.into()),
            },
        );
    };
    j.opened(&team, Launch::Orchestration, None, Refs::default(), None);
    with_role(&mut j, &team, &lead, "orchestrator");
    with_role(&mut j, &team, &coder, "coder");
    let delegate = |j: &mut Journal, n: u64, worker: &AttemptId, role: &str, done: bool| {
        let task = work(n);
        j.opened(
            &task,
            Launch::Delegation,
            Some(&team),
            Refs {
                role: Some(role.into()),
                ..Refs::default()
            },
            None,
        );
        with_role(j, &task, worker, role);
        if done {
            j.closed(&task, CloseHow::TaskDone);
        }
    };
    delegate(&mut j, 2, &coder, "coder", true);
    delegate(&mut j, 3, &coder, "coder", true);
    delegate(&mut j, 4, &tester, "tester", false);
    j.ended(&team, &lead, EndHow::Interrupted);

    let list = derive_in(&j, Vec::new(), &[]);
    assert_eq!(ids(&list), vec![team]);
    let progress = &list.items[0].progress;
    assert_eq!(
        progress,
        &Progress {
            attempts: 3,
            roles: vec!["orchestrator".into(), "coder".into(), "tester".into()],
            delegations: 3,
            delegations_done: 2,
        }
    );
    assert_eq!(
        progress_line(progress),
        "3 attempts; roles orchestrator, coder, tester; 2 of 3 delegations done"
    );

    // A plain pane: one attempt, no roles, no delegations.
    let mut j = Journal::default();
    let (w, a) = pane(&mut j, 9);
    j.ended(&w, &a, EndHow::Interrupted);
    let list = derive_in(&j, Vec::new(), &[]);
    assert_eq!(list.items[0].progress.attempts, 1);
    assert_eq!(progress_line(&list.items[0].progress), "1 attempt");
    assert_eq!(
        progress_line(&Progress {
            attempts: 2,
            roles: Vec::new(),
            delegations: 1,
            delegations_done: 0,
        }),
        "2 attempts; 0 of 1 delegation done"
    );
}

/// An item whose strings are as long as a launch record allows and made of
/// characters JSON escapes six times over, with many reports.
fn heavy_item(n: u64, reports: usize) -> InterruptedItem {
    let ugly = |len: usize| "\u{1}".repeat(len);
    InterruptedItem {
        id: work(n),
        kind: ItemKind::Unit,
        name: Some(ugly(MAX_FIELD_BYTES * 3)),
        branch: Some(ugly(MAX_FIELD_BYTES)),
        worktree: Some(ugly(MAX_FIELD_BYTES)),
        launcher: Some(ugly(MAX_FIELD_BYTES)),
        last_entry: LastEntry {
            kind: "reported".into(),
            ts_ms: n,
        },
        reports: (0..reports)
            .map(|r| ItemReport {
                report_id: format!("r-{n}-{r}"),
                task_id: Some(ugly(MAX_FIELD_BYTES)),
                unit_id: Some(ugly(MAX_FIELD_BYTES)),
                kept_until_ms: Some(1),
            })
            .collect(),
        reports_omitted: 0,
        cut: false,
        progress: Progress::default(),
        git: None,
        agents: Vec::new(),
        agents_omitted: 0,
    }
}

/// Auditor 6: a list whose items' metadata and reports would serialise far
/// past the attach frame is fitted to the reply budget: it stays within it
/// (escaping included), each item keeps at most `MAX_LISTED_REPORTS` report
/// entries and counts the rest, a string past `MAX_FIELD_BYTES` is cut and
/// marked, and the items left out are counted. A tiny budget still answers
/// the list's own fields with every item counted as omitted.
#[test]
fn a_list_is_fitted_to_the_reply_budget() {
    let unfitted = InterruptedList {
        items: (0..40).map(|n| heavy_item(n, 40)).collect(),
        incomplete: false,
        omitted: 0,
        auto_restore: None,
    };
    let whole: usize = unfitted.items.iter().map(json_len).sum();
    assert!(whole > crate::daemon_protocol::MAX_FRAME_LEN, "{whole}");

    let mut list = unfitted.clone();
    fit_list(&mut list, MAX_REPLY_BYTES, GIT_FACTS_RESERVE);
    let size = json_len(&list);
    assert!(size <= MAX_REPLY_BYTES, "{size}");
    assert!(size + list.items.len() * GIT_FACTS_RESERVE <= MAX_REPLY_BYTES);
    assert!(!list.items.is_empty());
    assert_eq!(list.items.len() + list.omitted, 40);
    assert!(list.omitted > 0);
    for item in &list.items {
        assert_eq!(item.reports.len(), MAX_LISTED_REPORTS);
        assert_eq!(item.reports_omitted, 40 - MAX_LISTED_REPORTS);
        assert!(item.cut);
        assert!(item.name.as_ref().unwrap().len() <= MAX_FIELD_BYTES);
    }

    let mut small = unfitted.clone();
    fit_list(&mut small, 2_048, 0);
    assert!(small.items.is_empty());
    assert_eq!(small.omitted, 40);
    assert!(json_len(&small) <= 2_048);

    // An ordinary list is left as it was.
    let mut j = Journal::default();
    let (w, a) = pane(&mut j, 1);
    j.ended(&w, &a, EndHow::Interrupted);
    let plain = derive_in(&j, Vec::new(), &[]);
    let mut fitted = plain.clone();
    fit_list(&mut fitted, MAX_REPLY_BYTES, 0);
    assert_eq!(fitted, plain);
}

/// Auditor 6: a show of an item with thousands of reports and large bodies
/// stays within the reply budget: its report entries are cut at
/// `MAX_SHOWN_ENTRY_BYTES` and counted, and bodies that would not fit are
/// counted rather than sent.
#[test]
fn a_show_is_fitted_to_the_reply_budget() {
    let item = heavy_item(1, 1_000);
    let bodies: Vec<String> = item
        .reports
        .iter()
        .take(MAX_SHOWN_REPORTS)
        .map(|r| r.report_id.clone())
        .collect();
    let big = |report_id: &str| ShownReport {
        report_id: report_id.to_string(),
        body: Some("\u{1}".repeat(MAX_SHOWN_REPORT_BYTES as usize * 2)),
        cut: true,
        error: None,
    };
    let shown = fit_show(item.clone(), &bodies, false, MAX_REPLY_BYTES, big);
    let size = json_len(&shown);
    assert!(size <= MAX_REPLY_BYTES, "{size}");
    assert!(shown.item.reports_omitted > 0);
    assert_eq!(shown.item.reports.len() + shown.item.reports_omitted, 1_000);
    assert!(shown.bodies_omitted > 0, "these bodies cannot all fit");
    assert_eq!(
        shown.reports.len() + shown.bodies_omitted,
        MAX_SHOWN_REPORTS
    );
    assert!(shown.item.cut);
}

/// Auditor N1: a query that parses as a full work id names that item or no
/// item. When the item it named is gone (dismissed or reclaimed by another
/// client), another item whose name or branch is that id string is not
/// picked in its place.
#[test]
fn a_full_work_id_matches_its_item_exactly_or_nothing() {
    let gone = work(1);
    let mut j = Journal::default();
    let (w2, a2) = pane(&mut j, 2);
    j.ended(&w2, &a2, EndHow::Interrupted);
    let base = derive_in(&j, Vec::new(), &[]);
    assert_eq!(ids(&base), vec![w2.clone()]);
    let id_of = |r: Resolved<'_>| match r {
        Resolved::One(item) => Some(item.id.clone()),
        _ => None,
    };

    let mut named = base.clone();
    named.items[0].name = Some(gone.to_string());
    assert_eq!(resolve(&named, gone.as_str()), Resolved::NotListed);
    assert_eq!(
        resolve(&named, &format!("  {gone} ")),
        Resolved::NotListed,
        "surrounding blanks do not turn a full id into a name"
    );

    let mut branched = base.clone();
    branched.items[0].branch = Some(gone.to_string());
    assert_eq!(resolve(&branched, gone.as_str()), Resolved::NotListed);

    // The item is still found by its own id, and a name that is not a work
    // id still resolves.
    assert_eq!(id_of(resolve(&named, w2.as_str())), Some(w2.clone()));
    let mut plain = base.clone();
    plain.items[0].name = Some("fix-login".into());
    assert_eq!(id_of(resolve(&plain, "fix-login")), Some(w2));
}

/// Reviewer 5: an item's roles are in the order the journal first records
/// them, across all of its works: a delegation's role recorded before a
/// later root attempt's role comes first.
#[test]
fn an_items_roles_are_in_the_order_the_journal_first_records_them() {
    let mut j = Journal::default();
    let team = work(1);
    let lead = attempt(OLD, 1);
    let coder = attempt(OLD, 2);
    let task = work(2);
    let with_role = |j: &mut Journal, w: &WorkId, a: &AttemptId, role: &str| {
        j.push(
            OLD,
            Event::AttemptStarted {
                work: w.clone(),
                attempt: a.clone(),
                pane: "pane".into(),
                agent: 1,
                role: Some(role.into()),
            },
        );
    };
    j.opened(&team, Launch::Orchestration, None, Refs::default(), None);
    j.opened(
        &task,
        Launch::Delegation,
        Some(&team),
        Refs {
            role: Some("coder".into()),
            ..Refs::default()
        },
        None,
    );
    with_role(&mut j, &task, &coder, "coder");
    with_role(&mut j, &team, &lead, "tester");
    j.ended(&team, &lead, EndHow::Interrupted);

    let list = derive_in(&j, Vec::new(), &[]);
    assert_eq!(ids(&list), vec![team]);
    assert_eq!(
        list.items[0].progress.roles,
        vec!["coder".to_string(), "tester".to_string()]
    );
}

/// Auditor N2 / reviewer 2: a dismissed item's name is a display string
/// like any other a reply carries, so it is cut to `MAX_FIELD_BYTES`.
#[test]
fn a_dismissed_items_name_is_cut_to_the_field_bound() {
    let mut outcome = DismissOutcome::default();
    outcome.push_dismissed(DismissedItem {
        id: work(1).to_string(),
        name: Some("n".repeat(80 * 1024)),
    });
    let name = outcome.dismissed[0].name.as_deref().unwrap();
    assert!(name.len() <= MAX_FIELD_BYTES, "{}", name.len());
}

/// Auditor N2 / reviewer 2: a dismissal's answer is fitted to a byte budget,
/// refusals first: what it leaves out is counted, so the counts still add up
/// to everything the request did, and a tiny budget still answers its own
/// fields with every entry counted.
#[test]
fn a_dismissal_answer_is_fitted_to_a_byte_budget_counting_what_it_leaves_out() {
    let mut outcome = DismissOutcome::default();
    for n in 0..100 {
        outcome.push_dismissed(DismissedItem {
            id: work(n).to_string(),
            name: Some("\u{1}".repeat(MAX_FIELD_BYTES)),
        });
    }
    for n in 0..10 {
        outcome.push_refused(format!("no-such-{n}"), RefusalReason::NotListed);
    }
    let whole = json_len(&outcome);
    let budget = whole / 4;
    let mut fitted = outcome.clone();
    fitted.fit(budget);
    assert!(json_len(&fitted) <= budget, "{}", json_len(&fitted));
    assert_eq!(fitted.refused.len(), 10, "refusals are kept first");
    assert!(!fitted.dismissed.is_empty() && fitted.dismissed_omitted > 0);
    assert_eq!(fitted.dismissed.len() + fitted.dismissed_omitted, 100);
    assert_eq!(
        fitted.dismissed[..],
        outcome.dismissed[..fitted.dismissed.len()]
    );

    let mut tiny = outcome.clone();
    tiny.fit(64);
    assert!(tiny.dismissed.is_empty() && tiny.refused.is_empty());
    assert_eq!((tiny.dismissed_omitted, tiny.refused_omitted), (100, 10));

    let mut roomy = outcome.clone();
    roomy.fit(MAX_REPLY_BYTES);
    assert_eq!(roomy, outcome, "an answer that fits is left as it was");
}

/// Reviewer 1: a show's page is additive on the wire. The request carries
/// `reports_from` only when a page is asked for, and the answer carries
/// `reports_from` and `next_reports_from` only when they say something; an
/// answer without them decodes as the first page with no next one.
#[test]
fn a_report_page_is_additive_and_optional_on_the_wire() {
    use crate::daemon_protocol::AttachRequest;
    let paged = serde_json::to_value(AttachRequest::ShowInterrupted {
        id: "w-1".into(),
        report: None,
        reports_from: Some(16),
    })
    .unwrap();
    assert_eq!(
        paged,
        serde_json::json!({"op": "show-interrupted", "id": "w-1", "reports_from": 16})
    );
    assert!(matches!(
        serde_json::from_value::<AttachRequest>(paged).unwrap(),
        AttachRequest::ShowInterrupted {
            reports_from: Some(16),
            ..
        }
    ));
    let plain: AttachRequest =
        serde_json::from_str(r#"{"op": "show-interrupted", "id": "w-1"}"#).unwrap();
    assert!(matches!(
        plain,
        AttachRequest::ShowInterrupted {
            reports_from: None,
            ..
        }
    ));

    let item = heavy_item(1, 0);
    let first = fit_show(
        item.clone(),
        &[],
        false,
        MAX_REPLY_BYTES,
        |_| unreachable!(),
    );
    let wire = serde_json::to_value(&first).unwrap();
    assert!(wire.get("reports_from").is_none(), "{wire}");
    assert!(wire.get("next_reports_from").is_none(), "{wire}");
    let decoded: InterruptedShow = serde_json::from_value(wire).unwrap();
    assert_eq!((decoded.reports_from, decoded.next_reports_from), (0, None));

    let mut many = item;
    many.reports = (0..20)
        .map(|n| ItemReport {
            report_id: format!("r-{n}"),
            task_id: None,
            unit_id: None,
            kept_until_ms: None,
        })
        .collect();
    let page = fit_show_page(
        many,
        Some(16),
        &[],
        false,
        MAX_REPLY_BYTES,
        |_| unreachable!(),
    );
    let wire = serde_json::to_value(&page).unwrap();
    assert_eq!(wire["reports_from"], 16);
    assert!(
        wire.get("next_reports_from").is_none(),
        "the last page: {wire}"
    );
    assert_eq!(page.item.reports.len(), 4);
    assert_eq!(page.item.reports_omitted, 16);
}

/// Auditor wire check: the two lock verdicts are additive. Each serialises
/// as its own kebab-case value, and a reader that predates them (its enum
/// without them, ending in the same `#[serde(other)] Unknown`) decodes the
/// value as `Unknown` instead of failing the whole answer.
#[test]
fn the_lock_verdicts_decode_as_unknown_in_a_reader_that_predates_them() {
    #[derive(Debug, PartialEq, serde::Deserialize)]
    #[serde(rename_all = "kebab-case")]
    enum OlderVerdict {
        Removed,
        WouldRemove,
        KeptDirty,
        KeptHoldsWorktrees,
        KeptCouldNotCheck,
        RemoveFailed,
        TimedOut,
        KeptChanged,
        Refused,
        #[serde(other)]
        Unknown,
    }
    for (verdict, wire) in [
        (ReclaimVerdict::KeptBusy, "kept-busy"),
        (ReclaimVerdict::KeptCouldNotLock, "kept-could-not-lock"),
    ] {
        let json = serde_json::to_value(verdict).unwrap();
        assert_eq!(json, serde_json::json!(wire));
        let older: OlderVerdict = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(older, OlderVerdict::Unknown);
        let back: ReclaimVerdict = serde_json::from_value(json).unwrap();
        assert_eq!(back, verdict);
    }
}

/// Final review, reviewer 1 / auditor 2: the confirmed ids of a dismissal are
/// split into selectors the daemon admits — at most 256 ids, and at most
/// 32 KiB of them together — in order, each id in exactly one batch.
#[test]
fn dismiss_batches_fit_the_daemons_count_and_byte_limits() {
    use crate::close_agents::{MAX_SELECTOR_BYTES, MAX_SELECTOR_ENTRIES, MAX_SELECTOR_ENTRY_BYTES};
    assert!(dismiss_batches(&[]).is_empty());
    let short: Vec<String> = (0..257).map(|n| format!("w-{n}")).collect();
    let batches = dismiss_batches(&short);
    assert_eq!(
        batches.iter().map(Vec::len).collect::<Vec<_>>(),
        vec![256, 1]
    );
    assert_eq!(batches.concat(), short);
    // Ids at the longest one may be: the byte limit, not the count, splits.
    let long: Vec<String> = (0..100)
        .map(|n| format!("{n:0>width$}", width = MAX_SELECTOR_ENTRY_BYTES))
        .collect();
    let batches = dismiss_batches(&long);
    assert!(
        batches.len() > 1,
        "{:?}",
        batches.iter().map(Vec::len).collect::<Vec<_>>()
    );
    for batch in &batches {
        assert!(batch.len() <= MAX_SELECTOR_ENTRIES);
        assert!(batch.iter().map(String::len).sum::<usize>() <= MAX_SELECTOR_BYTES);
    }
    assert_eq!(batches.concat(), long);
}

/// PRD #1790 stage 3: a resume that did not take (`restore_failed`) leaves
/// the agent listed with Start over offered; a restored or started-over item
/// (`closed how=restored|started_over`) is no longer listed.
#[test]
fn a_failed_resume_offers_start_over_and_a_restore_or_start_over_leaves_the_list() {
    use crate::event::AgentType;
    use crate::work_journal::{RestoreFailure, RestoredHow};
    let build = || {
        let mut j = Journal::default();
        let (w, a) = (work(1), attempt(OLD, 1));
        j.opened(
            &w,
            Launch::Pane,
            None,
            Refs::default(),
            Some(abs("/home/someone/code/p").as_str()),
        )
        .started(&w, &a);
        restore_session(&mut j, &w, &a, AgentType::ClaudeCode, RESTORE_SESSION);
        j.ended(&w, &a, EndHow::Interrupted);
        (j, w, a)
    };
    let (mut j, w, a) = build();
    j.push(
        LIVE,
        Event::RestoreFailed {
            work: w.clone(),
            attempt: a.clone(),
            failure: RestoreFailure::SessionMismatch,
            shim: None,
            to: None,
            sessions: Vec::new(),
            unknown_session: false,
        },
    );
    let list = derive_in(&j, vec![restore_record(&w, &a, AgentType::ClaudeCode)], &[]);
    assert_eq!(list.items.len(), 1);
    assert_eq!(
        restore_verdict(&list.items[0].agents[0]),
        serde_json::json!({"kind": "start_over", "reason": "not-resumed"})
    );
    for (how, restored) in [
        (CloseHow::Restored, RestoredHow::Resumed),
        (CloseHow::StartedOver, RestoredHow::StartedOver),
    ] {
        let (mut j, w, a) = build();
        j.closed(&w, how).push(
            LIVE,
            Event::AttemptRestored {
                work: w.clone(),
                from: a.clone(),
                to: attempt(LIVE, 1),
                how: restored,
                session: None,
                auto: false,
                task_held: false,
            },
        );
        let list = derive_in(&j, vec![restore_record(&w, &a, AgentType::ClaudeCode)], &[]);
        assert!(list.items.is_empty(), "{how:?}: {list:?}");
    }
}

/// PRD #2828: a restore whose program was not started (missing, or blocked by
/// the system) leaves the conversation as it was, so the agent is still
/// offered it. A restore whose shim was never reached is not such a case.
#[test]
fn a_restore_whose_program_did_not_start_can_be_tried_again() {
    use crate::event::AgentType;
    use crate::work_journal::{RestoreFailure, ShimOutcome};
    let verdict = |failure, shim| {
        let mut j = Journal::default();
        let (w, a) = (work(1), attempt(OLD, 1));
        j.opened(
            &w,
            Launch::Pane,
            None,
            Refs::default(),
            Some(abs("/home/someone/code/p").as_str()),
        )
        .started(&w, &a);
        restore_session(&mut j, &w, &a, AgentType::ClaudeCode, RESTORE_SESSION);
        j.ended(&w, &a, EndHow::Interrupted).push(
            LIVE,
            Event::RestoreFailed {
                work: w.clone(),
                attempt: a.clone(),
                failure,
                shim: Some(shim),
                to: None,
                sessions: Vec::new(),
                unknown_session: false,
            },
        );
        let list = derive_in(&j, vec![restore_record(&w, &a, AgentType::ClaudeCode)], &[]);
        restore_verdict(&list.items[0].agents[0])
    };
    for failure in [RestoreFailure::Refused, RestoreFailure::Exited] {
        assert_eq!(
            verdict(failure, ShimOutcome::ProgramNotStarted),
            serde_json::json!({"kind": "resume"})
        );
    }
    assert_eq!(
        verdict(RestoreFailure::Exited, ShimOutcome::NotReached),
        serde_json::json!({"kind": "start_over", "reason": "not-resumed"})
    );
}

/// Review (Qodo #5): of a plain pane's two interrupted attempts, the one an
/// `attempt_restored` names reads `none` / `restored` while the other keeps
/// its verdict, and the item may be closed only once both are named.
#[test]
fn an_attempt_brought_back_reads_restored_and_the_item_closes_once_all_are_back() {
    use crate::event::AgentType;
    use crate::work_journal::RestoredHow;
    let mut j = Journal::default();
    let w = work(1);
    j.opened(
        &w,
        Launch::Pane,
        None,
        pane_refs("pane-1"),
        Some(abs("/home/someone/code/p").as_str()),
    );
    let (first, second) = (attempt(OLD, 1), attempt(OLD, 2));
    let mut records = Vec::new();
    for (n, a) in [&first, &second].into_iter().enumerate() {
        j.started(&w, a);
        let id = format!("{:08x}-0000-4cde-8fab-0123456789ab", n + 1);
        restore_session(&mut j, &w, a, AgentType::ClaudeCode, &id);
        j.ended(&w, a, EndHow::Interrupted);
        records.push(restore_record(&w, a, AgentType::ClaudeCode));
    }
    assert!(!every_interrupted_attempt_restored(
        &j.read(),
        &w,
        live_only
    ));
    let brought_back = |j: &mut Journal, from: &AttemptId, n: u64| {
        j.push(
            LIVE,
            Event::AttemptRestored {
                work: w.clone(),
                from: from.clone(),
                to: attempt(LIVE, n),
                how: RestoredHow::Resumed,
                session: None,
                auto: false,
                task_held: false,
            },
        );
    };
    brought_back(&mut j, &first, 1);
    let list = derive_in(&j, records.clone(), &[]);
    assert_eq!(list.items.len(), 1, "still listed: {list:?}");
    let agents = &list.items[0].agents;
    // Issue #2751: the one still to bring back is listed first.
    assert_eq!(agents[0].attempt, second);
    assert_eq!(agents[0].restore, RestoreVerdict::Resume);
    assert_eq!(agents[1].attempt, first);
    assert_eq!(
        restore_verdict(&agents[1]),
        serde_json::json!({"kind": "none", "reason": "restored"})
    );
    assert!(
        !every_interrupted_attempt_restored(&j.read(), &w, live_only),
        "the second is still interrupted"
    );
    brought_back(&mut j, &second, 2);
    assert!(every_interrupted_attempt_restored(&j.read(), &w, live_only));
    assert!(
        !every_interrupted_attempt_restored(&j.read(), &work(9), live_only),
        "an item the read does not hold"
    );
}

// -- PRD #1790 review R12: the automatic restore says why. --

fn auto_outcome(
    name: &str,
    outcome: AutoRestoreOutcomeKind,
    reason: Option<&str>,
    message: Option<&str>,
) -> AutoRestoreOutcome {
    AutoRestoreOutcome {
        attempt: format!("r/{name}"),
        name: Some(name.into()),
        outcome,
        reason: reason.map(str::to_string),
        message: message.map(str::to_string),
        successor_agent: None,
        saved_task_held: false,
    }
}

fn settled(outcomes: Vec<AutoRestoreOutcome>) -> AutoRestoreStatus {
    AutoRestoreStatus {
        process: "p".into(),
        phase: AutoRestorePhase::Settled,
        claimed: Vec::new(),
        outcomes,
        starting: Vec::new(),
        held: None,
        reason: None,
        decided_runs: None,
        dismissed: false,
    }
}

/// Review R12: the notice names why each agent was started over or left,
/// one sentence per reason, after the list it belongs to.
#[test]
fn the_notice_says_why_each_agent_was_not_brought_back() {
    let status = settled(vec![
        auto_outcome("planner", AutoRestoreOutcomeKind::Restored, None, None),
        auto_outcome(
            "helper",
            AutoRestoreOutcomeKind::StartedOver,
            Some("agent-cannot-resume"),
            None,
        ),
        auto_outcome(
            "coder",
            AutoRestoreOutcomeKind::NotRestored,
            Some(AUTO_RESTORE_REASON_COMPUTER_RESTARTED),
            None,
        ),
        auto_outcome(
            "tester",
            AutoRestoreOutcomeKind::NotRestored,
            Some(AUTO_RESTORE_REASON_COMPUTER_RESTARTED),
            None,
        ),
        auto_outcome(
            "reviewer",
            AutoRestoreOutcomeKind::NotRestored,
            Some("not-resumed"),
            None,
        ),
        auto_outcome(
            "newer",
            AutoRestoreOutcomeKind::NotRestored,
            Some("a-newer-reason"),
            Some("A newer daemon's sentence."),
        ),
    ]);
    assert_eq!(
        auto_restore_notice(&status).unwrap(),
        format!(
            "{AUTO_RESTORE_DECK_RESTARTED} {AUTO_RESTORE_CONVERSATIONS}: planner. \
             {AUTO_RESTORE_STARTED_OVER}: helper. helper: {} \
             {AUTO_RESTORE_NOT_RESTORED}: coder, tester, reviewer, newer — {AUTO_RESTORE_SEE_LIST}. \
             coder, tester: {AUTO_RESTORE_COMPUTER_RESTARTED} reviewer: {} newer: A newer daemon's sentence.",
            restore_reason_sentence(RestoreReason::AgentCannotResume),
            restore_reason_sentence(RestoreReason::NotResumed),
        )
    );
}

/// Review R12: a held notice says why it held.
#[test]
fn a_held_notice_says_why_it_held() {
    for (reason, said) in [
        (Some(RestoreReason::AutoHeld), AUTO_RESTORE_HELD),
        (None, AUTO_RESTORE_HELD),
        (
            Some(RestoreReason::AutoStoreUnreadable),
            AUTO_RESTORE_STORE_UNREADABLE,
        ),
        (
            Some(RestoreReason::AutoConfigUnreadable),
            AUTO_RESTORE_CONFIG_UNREADABLE,
        ),
    ] {
        let status = AutoRestoreStatus {
            phase: AutoRestorePhase::Held,
            reason,
            ..settled(Vec::new())
        };
        assert_eq!(
            auto_restore_notice(&status).as_deref(),
            Some(said),
            "{reason:?}"
        );
    }
}

/// Review R12: a forecast line says why an agent starts over or does not
/// come back, and nothing more for one that comes back.
#[test]
fn a_forecast_line_says_why() {
    assert_eq!(
        forecast_line("coder", Some(&ComesBack::conversation())),
        format!("coder — {FORECAST_CONVERSATION}")
    );
    assert_eq!(
        forecast_line(
            "coder",
            Some(&ComesBack::start_over(RestoreReason::AgentCannotResume))
        ),
        format!(
            "coder — {FORECAST_START_OVER}. {}",
            restore_reason_sentence(RestoreReason::AgentCannotResume)
        )
    );
    assert_eq!(
        forecast_line("coder", Some(&ComesBack::none(RestoreReason::AutoTooMany))),
        format!("coder — {FORECAST_NONE}. {AUTO_RESTORE_TOO_MANY}")
    );
    assert_eq!(forecast_line("coder", None), "coder");
}

/// Review R12: an item's details say what the automatic restore did with an
/// agent it did not bring back with its conversation, and why.
#[test]
fn item_details_say_what_the_automatic_restore_did() {
    let status = settled(vec![
        auto_outcome("planner", AutoRestoreOutcomeKind::Restored, None, None),
        auto_outcome(
            "coder",
            AutoRestoreOutcomeKind::NotRestored,
            Some("auto-too-many"),
            None,
        ),
        auto_outcome(
            "helper",
            AutoRestoreOutcomeKind::StartedOver,
            Some("agent-cannot-resume"),
            None,
        ),
    ]);
    assert_eq!(
        auto_outcome_detail(Some(&status), "r/coder").unwrap(),
        format!("{AUTO_RESTORE_OUTCOME_NOT_RESTORED} {AUTO_RESTORE_TOO_MANY}")
    );
    assert_eq!(
        auto_outcome_detail(Some(&status), "r/helper").unwrap(),
        format!(
            "{AUTO_RESTORE_OUTCOME_STARTED_OVER} {}",
            restore_reason_sentence(RestoreReason::AgentCannotResume)
        )
    );
    assert_eq!(auto_outcome_detail(Some(&status), "r/planner"), None);
    assert_eq!(auto_outcome_detail(Some(&status), "r/other"), None);
    assert_eq!(auto_outcome_detail(None, "r/coder"), None);
}

/// Scenario: A dispatched unit was started over on its own and its saved task was never sent. While the agent it became runs in a live run, or after a person closed it, the unit stays off the list; once a restart interrupted that agent or its run went away, the unit is listed again with Start over, the agent's own item is not listed beside it, and once the unit is closed the agent's item lists normally.
#[spec("journal/restore/104")]
#[test]
fn journal_restore_104_an_unsent_unit_is_listed_again_once_no_live_agent_holds_its_task() {
    use crate::work_journal::RestoredHow;
    const DEAD: &str = "rundead";
    let (unit, from) = (work(1), attempt(OLD, 1));
    let successor_work = work(2);
    let build = |run: &str, end: Option<EndHow>, person_closed: bool, unit_closed: bool| {
        let to = attempt(run, 2);
        let mut j = Journal::default();
        j.opened(
            &unit,
            Launch::Dispatch,
            None,
            Refs::default(),
            Some(abs("/home/someone/code/p").as_str()),
        )
        .started(&unit, &from)
        .ended(&unit, &from, EndHow::Interrupted)
        .opened(
            &successor_work,
            Launch::Pane,
            None,
            Refs::default(),
            Some(abs("/home/someone/code/p").as_str()),
        )
        .started(&successor_work, &to)
        .push(
            LIVE,
            Event::AttemptRestored {
                work: unit.clone(),
                from: from.clone(),
                to: to.clone(),
                how: RestoredHow::StartedOver,
                session: None,
                auto: true,
                task_held: false,
            },
        );
        if let Some(how) = end {
            j.ended(&successor_work, &to, how);
        }
        if person_closed {
            j.closed(&successor_work, CloseHow::Dismissed);
        }
        if unit_closed {
            j.closed(&unit, CloseHow::StartedOver);
        }
        let records = vec![
            restore_record(&unit, &from, crate::event::AgentType::ClaudeCode),
            restore_record(&successor_work, &to, crate::event::AgentType::ClaudeCode),
        ];
        derive_in(&j, records, &[])
    };
    let restored = RestoreVerdict::NotRestorable {
        reason: RestoreReason::Restored,
    };
    // Held by a live agent, or closed by a person: the unit stays off.
    for list in [
        build(LIVE, None, false, false),
        build(LIVE, Some(EndHow::Closed), true, false),
    ] {
        assert!(ids(&list).is_empty(), "{:?}", ids(&list));
    }
    // No live agent holds the task: the unit alone, offered again.
    for list in [
        build(DEAD, None, false, false),
        build(LIVE, Some(EndHow::Interrupted), false, false),
        build(LIVE, Some(EndHow::Exited), false, false),
    ] {
        assert_eq!(ids(&list), vec![unit.clone()]);
        assert_ne!(list.items[0].agents[0].restore, restored);
    }
    // The task was sent (the unit closed): the agent is ordinary work.
    let list = build(LIVE, Some(EndHow::Interrupted), false, true);
    assert_eq!(ids(&list), vec![successor_work.clone()]);
}

/// PRD #2828: why the deck left an agent in an open folder is told in the
/// daemon's words, which name the folder and what to do about it.
#[test]
fn an_agent_left_in_an_open_folder_is_told_with_the_folder() {
    let message = folder_open_sentence(r"`C:\shop` can be changed by Authenticated Users");
    let mut outcome = AutoRestoreOutcome {
        attempt: "r/coder".into(),
        name: Some("coder".into()),
        outcome: AutoRestoreOutcomeKind::NotRestored,
        reason: Some(AUTO_RESTORE_REASON_FOLDER_OPEN.into()),
        message: Some(message.clone()),
        successor_agent: None,
        saved_task_held: false,
    };
    let said = auto_outcome_reason(&outcome).unwrap();
    assert_eq!(said, message);
    assert!(
        said.contains(r"C:\shop") && said.contains("Security"),
        "{said}"
    );
    outcome.message = None;
    assert_eq!(
        auto_outcome_reason(&outcome).as_deref(),
        Some(AUTO_RESTORE_FOLDER_OPEN)
    );
}

/// PRD #2828: a person cannot restore a team's agent on a FAT disk either, so
/// neither sentence tells them to. The daemon's own words, which name the
/// folder, come first.
#[test]
fn an_agent_of_a_team_on_a_fat_disk_is_not_told_to_be_restored() {
    let message = r"Refused: move the project to a disk formatted with NTFS: E:\proj";
    let mut outcome = AutoRestoreOutcome {
        attempt: "r/coder".into(),
        name: Some("coder".into()),
        outcome: AutoRestoreOutcomeKind::NotRestored,
        reason: Some(RESTORE_REASON_TEAM_FOLDER.into()),
        message: Some(message.into()),
        successor_agent: None,
        saved_task_held: false,
    };
    assert_eq!(auto_outcome_reason(&outcome).as_deref(), Some(message));
    outcome.message = None;
    let said = auto_outcome_reason(&outcome).unwrap();
    assert_eq!(said, restore_reason_sentence(RestoreReason::TeamFolder));
    assert_eq!(said, restore_refusal_sentence(RestoreRefusal::TeamFolder));
    assert!(!said.contains("Restore it"), "{said}");
    for code in [
        serde_json::to_value(RestoreReason::TeamFolder).unwrap(),
        serde_json::to_value(RestoreRefusal::TeamFolder).unwrap(),
    ] {
        assert_eq!(code, RESTORE_REASON_TEAM_FOLDER);
    }
}

/// PRD #2828: a disk that keeps no permissions has no Security tab to close the
/// folder with, so its sentence does not send the user there.
#[test]
fn a_folder_on_a_disk_without_permissions_gets_its_own_advice() {
    let said = crate::interrupted_work::folder_unprotected_sentence(r"E:\proj");
    assert!(
        said.starts_with(r"The disk of `E:\proj` keeps no file permissions"),
        "{said}"
    );
    assert!(
        said.contains("NTFS") && !said.contains("Security"),
        "{said}"
    );
}

/// Scenario: Interrupted work names a folder a Windows deck recorded in the
/// form its paths take once resolved. The CLI and the TUI show the ordinary
/// spelling, as the desktop's `displayValue` does, and leave other values
/// alone.
#[test]
fn a_windows_folder_is_shown_in_its_ordinary_spelling() {
    for (recorded, shown) in [
        (r"\\?\C:\work\proj", r"C:\work\proj"),
        (r"\\?\UNC\server\share\proj", r"\\server\share\proj"),
        ("/srv/work", "/srv/work"),
    ] {
        assert_eq!(display_value(recorded), shown);
    }
}

/// Issue #3025: a dispatched team whose lead was started over on its own, its
/// task not sent, stays listed for the worker still to bring back and no
/// longer, closes once the task is sent, and is found from the lead's own work
/// however many restarts it has been through.
#[test]
fn a_held_lead_keeps_its_unit_open_and_is_traced_back_to_its_dispatch() {
    use crate::work_journal::RestoredHow;
    let mut j = Journal::default();
    let (unit, team, next, later) = (work(1), work(2), work(3), work(4));
    let (lead, worker) = (attempt(OLD, 1), attempt(OLD, 2));
    let folder = abs("/home/someone/code/p-unit");
    j.opened(
        &unit,
        Launch::Dispatch,
        None,
        Refs::default(),
        Some(&folder),
    );
    j.opened(
        &team,
        Launch::Orchestration,
        Some(&unit),
        Refs::default(),
        Some(&folder),
    );
    for a in [&lead, &worker] {
        j.started(&team, a);
        j.ended(&team, a, EndHow::Interrupted);
    }
    j.opened(&next, Launch::Orchestration, None, Refs::default(), None);
    j.started(&next, &attempt(LIVE, 1));
    let back = |j: &mut Journal, from: &AttemptId, n: u64, held: bool| {
        j.push(
            LIVE,
            Event::AttemptRestored {
                work: team.clone(),
                from: from.clone(),
                to: attempt(LIVE, n),
                how: RestoredHow::StartedOver,
                session: None,
                auto: held,
                task_held: held,
            },
        );
    };
    back(&mut j, &lead, 1, true);
    assert_eq!(ids(&derive_in(&j, vec![], &[])), vec![unit.clone()]);
    assert!(!nobody_left_but_the_task(&j.read(), &unit, live_only));

    j.started(&next, &attempt(LIVE, 2));
    back(&mut j, &worker, 2, false);
    assert!(derive_in(&j, vec![], &[]).items.is_empty());
    assert!(nobody_left_but_the_task(&j.read(), &unit, live_only));
    assert!(
        !every_interrupted_attempt_restored(&j.read(), &unit, live_only),
        "the task is still to be sent"
    );

    back(&mut j, &lead, 1, false);
    assert!(every_interrupted_attempt_restored(
        &j.read(),
        &unit,
        live_only
    ));

    j.opened(&later, Launch::Orchestration, None, Refs::default(), None);
    j.started(&later, &attempt(LIVE, 3));
    j.push(
        LIVE,
        Event::AttemptRestored {
            work: next.clone(),
            from: attempt(LIVE, 1),
            to: attempt(LIVE, 3),
            how: RestoredHow::Resumed,
            session: None,
            auto: true,
            task_held: false,
        },
    );
    for from in [&unit, &team, &next, &later] {
        assert_eq!(dispatch_of(&j.read(), from), Some(unit.clone()));
    }
    // However many restarts ago the dispatch was.
    let mut from = (later.clone(), attempt(LIVE, 3));
    for n in 100..200 {
        let (w, to) = (work(n), attempt(LIVE, n));
        j.opened(&w, Launch::Orchestration, None, Refs::default(), None);
        j.started(&w, &to);
        j.push(
            LIVE,
            Event::AttemptRestored {
                work: from.0,
                from: from.1,
                to: to.clone(),
                how: RestoredHow::Resumed,
                session: None,
                auto: true,
                task_held: false,
            },
        );
        from = (w, to);
    }
    assert_eq!(dispatch_of(&j.read(), &from.0), Some(unit.clone()));
    assert_eq!(dispatches(&j.read()).get(&from.0), Some(&unit));
    let (plain, _) = pane(&mut j, 9);
    assert_eq!(dispatch_of(&j.read(), &plain), None);
}

fn waiting_agent(attempt: AttemptId) -> WaitingAgent {
    WaitingAgent {
        attempt,
        agent_id: "7".into(),
        pane_id: "p7".into(),
        name: Some("coder".into()),
    }
}

/// Issue #3029: an answer whose agents wait at their own question adds a
/// field, absent when nothing waits, and an answer without it still reads.
#[test]
fn a_waiting_answer_is_additive() {
    let none = serde_json::to_value(RestoreOutcome::default()).unwrap();
    assert!(none.get("waiting").is_none(), "{none}");
    let old: RestoreOutcome = serde_json::from_value(none).unwrap();
    assert!(old.waiting.is_empty());
    let outcome = RestoreOutcome {
        waiting: vec![waiting_agent(serde_json::from_value("r/1".into()).unwrap())],
        ..RestoreOutcome::default()
    };
    let wire = serde_json::to_value(&outcome).unwrap();
    assert_eq!(wire["restored"], serde_json::json!([]), "{wire}");
    assert_eq!(wire["waiting"][0]["pane_id"], "p7", "{wire}");
    let kind: AutoRestoreOutcomeKind = serde_json::from_value("a-newer-kind".into()).unwrap();
    assert_eq!(kind, AutoRestoreOutcomeKind::Unknown);
}

/// Issue #3029: the notice names an agent that waits for an answer in a list
/// of its own, with no reason, and the item's details add none.
#[test]
fn the_notice_names_the_agents_waiting_for_an_answer() {
    let status = settled(vec![
        auto_outcome("planner", AutoRestoreOutcomeKind::Restored, None, None),
        auto_outcome("coder", AutoRestoreOutcomeKind::Waiting, None, None),
    ]);
    assert!(status.waits_for_answer());
    let notice = auto_restore_notice(&status).unwrap();
    assert!(
        notice.contains(&format!("{AUTO_RESTORE_WAITING}: coder.")),
        "{notice}"
    );
    assert!(!notice.contains(AUTO_RESTORE_NOT_RESTORED), "{notice}");
}

/// Issue #3029: an agent a restore started and a restart interrupted before
/// it was confirmed is not listed beside the one it was started for. One that
/// was confirmed and reports no conversation is, also after the journal let
/// the work holding its `attempt_restored` go (review, Qodo).
#[test]
fn an_unconfirmed_successor_is_hidden_only_beside_the_agent_it_was_started_for() {
    use crate::event::AgentType;
    use crate::work_journal::RestoredHow;
    let (before, after) = (work(1), work(2));
    let (from, to) = (attempt(OLD, 1), attempt(OLD, 2));
    let folder = abs("/home/someone/code/p");
    let listed = |holds_before: bool, confirmed: bool| {
        let mut j = Journal::default();
        for (w, a, held) in [(&before, &from, holds_before), (&after, &to, true)] {
            if held {
                j.opened(
                    w,
                    Launch::Pane,
                    None,
                    pane_refs("pane-1"),
                    Some(folder.as_str()),
                );
                j.started(w, a);
                j.ended(w, a, EndHow::Interrupted);
            }
        }
        if holds_before && confirmed {
            j.push(
                OLD,
                Event::AttemptRestored {
                    work: before.clone(),
                    from: from.clone(),
                    to: to.clone(),
                    how: RestoredHow::StartedOver,
                    session: None,
                    auto: false,
                    task_held: false,
                },
            );
        }
        let mut records = vec![restore_record(&after, &to, AgentType::ClaudeCode)];
        records[0].restore_of = Some(from.clone());
        if holds_before {
            records.push(restore_record(&before, &from, AgentType::ClaudeCode));
        }
        let list = derive_in(&j, records, &[]);
        list.items
            .iter()
            .flat_map(|item| &item.agents)
            .any(|agent| agent.attempt == to)
    };
    assert!(!listed(true, false), "beside the one it was started for");
    assert!(listed(true, true), "confirmed");
    assert!(listed(false, true), "after compaction");
}
