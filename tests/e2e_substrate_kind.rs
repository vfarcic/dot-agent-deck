#![cfg(feature = "e2e")]
#![cfg(unix)]

//! PRD #2662 M2: an agent in a real Substrate actor, on the developer KinD
//! cluster `scripts/substrate-kind.sh up` creates (docs/develop/substrate-kind.md),
//! from the deck's own agent image (`scripts/substrate-kind.sh image`).
//!
//! Without that cluster — `DAD_SUBSTRATE_KIND_KUBECONFIG` unset, as in CI —
//! or without the image in its env file, the test prints `SKIP:` and
//! returns, so lane 1 stays green without KinD. No agent CLI and no agent
//! credential is involved: the agent is a shell.

dot_agent_deck_test_harness::link!();

#[path = "support/substrate_kind.rs"]
mod substrate_kind;
#[path = "support/substrate_team.rs"]
mod team;

use std::time::{Duration, Instant};

use dot_agent_deck::agent_pty::LinkView;
use dot_agent_deck::daemon_client::{DaemonClient, GatedQuery, StartAgentOptions};
use dot_agent_deck::daemon_protocol::RunsIn;
use spec::spec;
use substrate_kind::*;

/// How long the first start may take: it builds the template's golden
/// snapshot and pulls the agent image onto a worker.
const FIRST_START: Duration = Duration::from_secs(300);

/// A Claude Code `UserPromptSubmit` hook's stdin, as the agent's hook sends
/// it.
const HOOK_PAYLOAD: &str = r#"{"session_id":"kind-001-hook","hook_event_name":"UserPromptSubmit","prompt":"probe","cwd":"/deck/work"}"#;

/// How long deleting the actor may take once the pane stopped.
const DELETED: Duration = Duration::from_secs(90);

fn text(out: &std::process::Output) -> String {
    format!(
        "exit {:?}\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Scenario: point an isolated daemon at the KinD cluster and the deck's agent image with `substrate set`, then start a shell agent with Run in: Substrate. The daemon creates an actor from the image and reaches its agent host through Substrate's router: the agent's first line and an echoed line reach an attached client, a status hook the agent sends with the image's `dot-agent-deck hook` is accepted by the host's socket inside the gVisor sandbox and relayed into the daemon, and the record names the actor with a connected link. Stopping the agent deletes the actor. Prints SKIP without the cluster or the image.
#[spec("substrate/kind/001")]
#[test]
fn kind_001_a_shell_agent_runs_in_an_actor_and_stop_deletes_it() {
    // One 420-second budget across the waits, inside nextest's 480 seconds.
    // The fixture daemon lives 540 seconds, within the reaper's 900-second
    // ceiling and beyond nextest's termination window.
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let Some(cluster) = kind_cluster() else {
        eprintln!(
            "SKIP: [e2e] no KinD Substrate cluster is configured (set DAD_SUBSTRATE_KIND_KUBECONFIG to the kubeconfig scripts/substrate-kind.sh up wrote)"
        );
        return;
    };
    let Some(image) = cluster.image.clone() else {
        eprintln!(
            "SKIP: [e2e] the KinD cluster's env file names no agent image (run scripts/substrate-kind.sh image)"
        );
        return;
    };
    let log = DaemonLog::new("kind-001");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.push(("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540"));
    let daemon = common::spawn_daemon_serve_with_env(None, "0", &env);
    let events = daemon.subscribe_events();
    let cwd = daemon.home.clone();
    for (key, value) in settings(&cluster, &image) {
        let set = daemon.run_deck_cli(&cwd, &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let client = DaemonClient::new(daemon.attach_socket.clone());
    let GatedQuery::Answered(options) = rt
        .block_on(client.new_agent_options())
        .expect("the new-agent options")
    else {
        panic!("the daemon answers the new-agent options");
    };
    assert!(
        options.substrate.is_some(),
        "a daemon with complete settings offers Substrate: {options:?}"
    );
    let started = rt
        .block_on(client.start_placed_form_agent(
            StartAgentOptions {
                // The hook runs as the agent's uid against the host's socket:
                // its peer check must see the agent's uid on the listener.
                command: Some(format!(
                    "printf '%s' '{HOOK_PAYLOAD}' | /usr/local/bin/dot-agent-deck hook --agent claude-code; \
                     printf 'kind-hook-exit-%s\\n' \"$?\"; \
                     printf 'kind-ready-%s\\n' \"$((6*7))\"; exec cat"
                )),
                cwd: Some(cwd.to_string_lossy().into()),
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "kind-001".into())],
                rows: 24,
                cols: 100,
                ..Default::default()
            },
            RunsIn::Substrate,
        ))
        .expect("the start is answered");
    let GatedQuery::Answered(started) = started else {
        panic!("the daemon advertises Substrate agents");
    };
    let id = started.agent_id;

    let mut attached = rt.block_on(client.attach(&id)).expect("attach");
    let mut seen = String::new();
    let start_deadline = Instant::now() + remaining(FIRST_START);
    rt.block_on(async {
        while !seen.contains("kind-ready-42") {
            let left = start_deadline.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, attached.next_output()).await {
                Ok(Ok(Some(bytes))) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                Ok(Ok(None)) => panic!("the pane ended before its first line: {seen:?}"),
                Ok(Err(e)) => panic!("reading the pane: {e}; so far: {seen:?}"),
                Err(_) => panic!(
                    "no first line from the agent in the actor within {}s: {seen:?}",
                    FIRST_START.as_secs()
                ),
            }
        }
    });

    // The hook client accepted the host's listener and the daemon received
    // the relayed status event.
    assert!(seen.contains("kind-hook-exit-0"), "{seen:?}");
    assert!(
        !seen.contains("refusing the daemon connection"),
        "the hook client refused the host's socket: {seen:?}"
    );
    let event = events.wait_for(
        |event| {
            event.pane_id.as_deref() == Some("kind-001")
                && event.event_type == dot_agent_deck::event::EventType::Thinking
        },
        remaining(Duration::from_secs(30)),
    );
    assert!(
        !event.is_unproven(),
        "the actor's hook must retain its pane capability"
    );

    let records = rt.block_on(client.list_agents()).expect("list");
    let record = records
        .iter()
        .find(|r| r.id == id)
        .expect("the agent is listed");
    let placement = record
        .placement
        .clone()
        .expect("the record has a placement");
    assert_eq!(placement.runs_in, RunsIn::Substrate);
    assert_eq!(placement.link, LinkView::Connected, "{placement:?}");
    assert_eq!(
        placement.atespace.as_deref(),
        Some(cluster.atespace.as_str())
    );
    let actor = placement.actor.clone().expect("the record names the actor");
    // `d<deck id>-p<pane>-<claim>`: the deck's ownership prefix, the pane,
    // and the commitment the host checks the daemon's first attach against.
    assert!(
        actor.starts_with('d') && actor.contains("-pkind-001-"),
        "{actor}"
    );
    assert!(
        dot_agent_deck::agent_link::claim_in(&actor).is_some(),
        "{actor}"
    );
    assert_eq!(
        rt.block_on(actor_state(&cluster, &actor)),
        Some(dot_agent_deck::substrate::ateapi_v1::ActorState::Running as i32),
        "the actor runs while its agent does"
    );

    rt.block_on(attached.write_input(b"through-the-router\n"))
        .expect("type");
    rt.block_on(async {
        tokio::time::timeout(remaining(Duration::from_secs(30)), async {
            // `cat` echoes the line back; the PTY echoes it too.
            while seen.matches("through-the-router").count() < 2 {
                let bytes = attached
                    .next_output()
                    .await
                    .expect("read")
                    .unwrap_or_else(|| panic!("the pane ended: {seen:?}"));
                seen.push_str(&String::from_utf8_lossy(&bytes));
            }
        })
        .await
        .unwrap_or_else(|_| panic!("the typed line did not come back: {seen:?}"));
    });

    rt.block_on(client.stop_agent(&id)).expect("stop");
    wait_deleted(&cluster, &actor, remaining(DELETED));
}

/// Scenario: Start an idle shell worker in a real KinD actor with a hidden viewer, then leave it asleep for twenty seconds while checking the Control API and the deck's asleep badge. Post mail to wake it, fetch that mail once through its terminal and round-trip a typed line. After it sleeps again, stop it and check that deletion finishes without an observed return to Running; prints SKIP without the cluster or image.
#[spec("substrate/kind/003")]
#[test]
fn kind_003_suspension_survives_router_idle_mail_wakes_and_stop_deletes() {
    use dot_agent_deck::daemon_client::AttachConnection;
    use dot_agent_deck::event::AgentType;
    use dot_agent_deck::inbox_hub::PostOrigin;
    use dot_agent_deck::substrate::ateapi_v1::ActorState;

    let Some(cluster) = kind_cluster() else {
        eprintln!("SKIP: [e2e] no KinD Substrate cluster is configured");
        return;
    };
    let Some(image) = cluster.image.clone() else {
        eprintln!("SKIP: [e2e] no KinD agent image is configured");
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let log = DaemonLog::new("kind-003");
    let log_env = log.env();
    let mut env: Vec<(&str, &str)> = log_env.iter().map(|(k, v)| (*k, v.as_str())).collect();
    env.extend([
        ("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540"),
        ("DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS", "2500"),
        ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
    ]);
    let daemon = common::spawn_daemon_serve_with_env(None, "0", &env);
    for (key, value) in settings(&cluster, &image) {
        let set = daemon.run_deck_cli(&daemon.home, &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }
    let script = r#"stty -echo
printf 'KIND-003-READY\n'
"$DOT_AGENT_DECK_EXE" agent-event --type finished
while IFS= read -r line; do
    case "$line" in
        fetch) "$DOT_AGENT_DECK_EXE" inbox fetch ;;
        *) printf 'ROUNDTRIP:%s\n' "$line" ;;
    esac
    "$DOT_AGENT_DECK_EXE" agent-event --type finished
done"#;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let GatedQuery::Answered(started) = rt
        .block_on(client.start_placed_form_agent(
            StartAgentOptions {
                command: Some(format!("exec sh -c {}", shlex::try_quote(script).unwrap())),
                cwd: Some(daemon.home.to_string_lossy().into()),
                agent_type: Some(AgentType::Pi),
                env: vec![("DOT_AGENT_DECK_PANE_ID".into(), "kind-003".into())],
                rows: 24,
                cols: 120,
                ..Default::default()
            },
            RunsIn::Substrate,
        ))
        .unwrap()
    else {
        panic!("the daemon supports Substrate")
    };
    let id = started.agent_id;
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, (24, 120), false))
        .unwrap();
    let mut seen = String::new();
    let read = |attached: &mut AttachConnection, seen: &mut String, marker: &str, limit| {
        rt.block_on(async {
            tokio::time::timeout(limit, async {
                while !seen.contains(marker) {
                    let bytes = attached
                        .next_output()
                        .await
                        .unwrap()
                        .unwrap_or_else(|| panic!("pane ended before {marker:?}: {seen}"));
                    seen.push_str(&String::from_utf8_lossy(&bytes));
                }
            })
            .await
            .unwrap_or_else(|_| panic!("no {marker:?} in terminal: {seen}"));
        });
    };
    read(
        &mut hidden,
        &mut seen,
        "KIND-003-READY",
        remaining(FIRST_START),
    );
    let record = || {
        rt.block_on(client.list_agents())
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap()
    };
    let actor = record().placement.unwrap().actor.unwrap();
    let wait_asleep = || {
        assert!(
            common::wait_until(remaining(Duration::from_secs(60)), || {
                record()
                    .placement
                    .is_some_and(|p| p.link == LinkView::Asleep)
                    && rt.block_on(actor_state(&cluster, &actor))
                        == Some(ActorState::Suspended as i32)
            }),
            "the idle worker must suspend: {:?}, actor state {:?}",
            record().placement,
            rt.block_on(actor_state(&cluster, &actor))
        );
        assert_eq!(record().placement.unwrap().badge(), "Substrate · asleep");
    };
    wait_asleep();
    let next_sample = std::cell::Cell::new(Instant::now());
    assert!(
        !common::wait_until(Duration::from_secs(20), || {
            let now = Instant::now();
            if now < next_sample.get() {
                return false;
            }
            next_sample.set(now + Duration::from_millis(500));
            rt.block_on(actor_state(&cluster, &actor)) != Some(ActorState::Suspended as i32)
                || record().placement.unwrap().badge() != "Substrate · asleep"
        }),
        "the router must not wake an actor the deck holds asleep: {:?}, actor state {:?}",
        record().placement,
        rt.block_on(actor_state(&cluster, &actor))
    );

    let mail = "KIND-003-MAIL-8D4A";
    rt.block_on(client.post_message("kind-003", None, "wake", mail, None, PostOrigin::Seed))
        .unwrap();
    assert!(
        common::wait_until(remaining(Duration::from_secs(60)), || {
            rt.block_on(actor_state(&cluster, &actor)) == Some(ActorState::Running as i32)
                && record()
                    .placement
                    .is_some_and(|p| p.link == LinkView::Connected)
        }),
        "mail must resume the actor and reconnect the link: {:?}",
        record().placement
    );
    rt.block_on(hidden.write_input(b"fetch\n")).unwrap();
    read(&mut hidden, &mut seen, mail, remaining(team::LIMIT));
    rt.block_on(hidden.write_input(b"kind-003-after-wake\nfetch\nkind-003-barrier\n"))
        .unwrap();
    read(
        &mut hidden,
        &mut seen,
        "ROUNDTRIP:kind-003-barrier",
        remaining(team::LIMIT),
    );
    assert_eq!(
        seen.matches(mail).count(),
        1,
        "mail must appear once: {seen}"
    );
    assert_eq!(
        seen.matches("ROUNDTRIP:kind-003-after-wake").count(),
        1,
        "input must arrive once: {seen}"
    );
    wait_asleep();
    let stopping = Instant::now();
    rt.block_on(client.stop_agent(&id)).unwrap();
    assert!(
        stopping.elapsed() < Duration::from_secs(10),
        "stop while asleep must not wait for a wake"
    );
    assert!(
        common::wait_until(remaining(DELETED), || {
            match rt.block_on(actor_state(&cluster, &actor)) {
                None => true,
                Some(state) => {
                    assert_ne!(
                        state,
                        ActorState::Running as i32,
                        "stop must not resume the actor before deletion"
                    );
                    false
                }
            }
        }),
        "stop must delete the sleeping actor {actor}"
    );
}

/// Scenario: Attach the TUI to a local orchestrator and a configured Substrate shell worker on KinD, then delegate a task and read its work-done report back in the orchestrator's pane. After another delegation clears the worker, its fresh pane and card still say Substrate and use the same actor; stopping the worker deletes that actor. Prints SKIP without the cluster or image.
#[spec("substrate/kind/002")]
#[test]
fn kind_002_mixed_team_mail_badges_clear_and_actor_cleanup() {
    let Some(cluster) = kind_cluster() else {
        eprintln!("SKIP: [e2e] no KinD Substrate cluster is configured");
        return;
    };
    let Some(image) = cluster.image.clone() else {
        eprintln!("SKIP: [e2e] no KinD agent image is configured");
        return;
    };
    let deadline = Instant::now() + Duration::from_secs(420);
    let remaining = |step: Duration| step.min(deadline.saturating_duration_since(Instant::now()));
    let log = DaemonLog::new("kind-002");
    let mut builder = common::TuiDeck::builder()
        .with_pty_size(220, 60)
        .with_env("DOT_AGENT_DECK_TEST_MAX_LIFETIME_SECS", "540");
    for (key, value) in log.env() {
        builder = builder.with_env(key, value);
    }
    let deck = builder.launch_with_fixture("minimal");
    deck.wait_for_string("No active agents");
    for (key, value) in settings(&cluster, &image) {
        let set = deck.run_deck_cli(deck.workdir(), &["substrate", "set", key, &value]);
        assert!(set.status.success(), "set {key}: {}", text(&set));
    }
    let command = team::shell_command();
    team::configure(&deck, &command, true);
    let orchestrator = team::start(&deck, "orchestrator", &command);
    team::wait_output(&deck, &orchestrator, "TEAM-READY:", team::LIMIT);
    let worker = team::start(&deck, "worker", &command);
    team::wait_output(&deck, &worker, "TEAM-READY:", remaining(FIRST_START));
    let actor = team::role(&deck, "worker")["placement"]["actor"]
        .as_str()
        .unwrap()
        .to_string();
    let (col, row) = deck.wait_for_in_grid("substrate-team");
    deck.click(col, row);
    team::badge(&deck, "worker", true, &format!("TEAM-READY:{worker}"));
    team::badge(
        &deck,
        "orchestrator",
        false,
        &format!("TEAM-READY:{orchestrator}"),
    );
    let mut current = worker;
    for marker in ["KIND-TEAM-FIRST-2662", "KIND-TEAM-CLEAR-2662"] {
        team::idle(&deck, &current);
        team::type_line(
            &deck,
            &orchestrator,
            &format!(
                "\"$DOT_AGENT_DECK_EXE\" delegate --to worker --task {marker}; printf 'DELEGATED-{marker}\\n'"
            ),
        );
        team::wait_output(
            &deck,
            &orchestrator,
            &format!("DELEGATED-{marker}"),
            remaining(FIRST_START),
        );
        assert!(
            common::wait_until(remaining(team::LIMIT), || {
                team::role(&deck, "worker")["id"].as_str() != Some(&current)
            }),
            "clear delegation must replace the worker generation"
        );
        current = team::role(&deck, "worker")["id"].as_str().unwrap().into();
        team::wait_output(
            &deck,
            &current,
            &format!("TEAM-READY:{current}"),
            remaining(team::LIMIT),
        );
        let task = team::messages(&deck, "worker")
            .into_iter()
            .find(|m| m.to_string().contains(marker))
            .expect("the delegate is queued for the worker");
        let task_id = task["id"].as_str().unwrap();
        team::type_line(
            &deck,
            &current,
            &format!(
                "\"$DOT_AGENT_DECK_EXE\" inbox fetch; \"$DOT_AGENT_DECK_EXE\" work-done --task-id {task_id} --task REPORT-{marker}"
            ),
        );
        team::wait_output(&deck, &current, marker, remaining(team::LIMIT));
        assert!(
            common::wait_until(remaining(team::LIMIT), || {
                team::messages(&deck, "orchestrator").iter().any(|m| {
                    m["provenance"]["task_id"] == task_id
                        && m.to_string().contains(&format!("REPORT-{marker}"))
                })
            }),
            "the worker's correlated work-done must arrive at the local orchestrator"
        );
        team::type_line(&deck, &orchestrator, "\"$DOT_AGENT_DECK_EXE\" inbox fetch");
        team::wait_output(
            &deck,
            &orchestrator,
            &format!("REPORT-{marker}"),
            remaining(team::LIMIT),
        );
        assert_eq!(
            team::role(&deck, "worker")["placement"]["actor"],
            actor,
            "clear must reuse the actor"
        );
        team::badge(&deck, "worker", true, &format!("TEAM-READY:{current}"));
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(DaemonClient::new(deck.attach_socket_path().into()).stop_agent(&current))
        .unwrap();
    wait_deleted(&cluster, &actor, remaining(DELETED));
}
