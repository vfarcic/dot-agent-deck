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
    assert!(
        common::wait_until(remaining(Duration::from_secs(30)), || {
            std::fs::read_to_string(&log.0).is_ok_and(|text| text.contains("relayed a status hook"))
        }),
        "no relayed status hook in the daemon's log"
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
