#![cfg(all(feature = "e2e", unix))]

//! PRD #2662 M4: an agent on a host that can sleep, through a real daemon on
//! the direct transport with the stand-in suspend switched on
//! (`DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP=1`). The stand-in stops the agent's
//! process group and its host with `SIGSTOP` and records `suspended` in the
//! host directory's `e2e-sleep-state`; a wake continues them and records
//! `running`.

dot_agent_deck_test_harness::link!();

// Shared with `e2e_substrate_agent.rs`, which uses the helpers this file
// does not.
#[allow(dead_code)]
#[path = "support/substrate_agent.rs"]
mod substrate_agent;

use std::path::Path;
use std::time::Duration;

use dot_agent_deck::agent_link::direct::{RESUME_FAIL_FILE, SLEEP_STATE_FILE};
use dot_agent_deck::agent_pty::{AgentRecord, LinkView};
use dot_agent_deck::daemon_client::{AttachConnection, DaemonClient, StartAgentOptions};
use dot_agent_deck::event::AgentType;
use dot_agent_deck::inbox_hub::PostOrigin;
use spec::spec;
use substrate_agent::*;

/// The delay before an idle, unviewed agent sleeps, for these tests.
const SLEEP_AFTER_MS: u64 = 1500;

/// Longer than the delay plus a few monitor ticks: what "it did not sleep"
/// waits for.
const PAST_THE_DELAY: Duration = Duration::from_millis(SLEEP_AFTER_MS * 3);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

/// A shell agent that reports itself idle at once and then does what it is
/// typed: `fetch` reads its mail, `background` starts a command in a session
/// of its own (as Claude Code runs a Bash-tool command) and records its pid.
const STAND_IN: &str = r#"stty -echo
printf 'READY\n'
"$DOT_AGENT_DECK_EXE" agent-event --type finished
while IFS= read -r line; do
    printf 'INPUT:%s\n' "$line"
    case "$line" in
        fetch)
            "$DOT_AGENT_DECK_EXE" inbox fetch
            "$DOT_AGENT_DECK_EXE" agent-event --type finished
            ;;
        background)
            setsid sh -c 'printf "%s\n" "$$" > "$FIXTURE/bg.pid"; exec sleep 300' </dev/null >/dev/null 2>&1 &
            while [ ! -s "$FIXTURE/bg.pid" ]; do sleep 0.02; done
            printf 'BACKGROUND:started\n'
            "$DOT_AGENT_DECK_EXE" agent-event --type finished
            ;;
    esac
done
"#;

fn spawn_daemon() -> common::DaemonProc {
    common::spawn_daemon_serve_with_env(
        None,
        "0",
        &[
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_DIRECT", "all"),
            ("DOT_AGENT_DECK_E2E_SUBSTRATE_SLEEP", "1"),
            (
                "DOT_AGENT_DECK_E2E_SLEEP_AFTER_MS",
                &SLEEP_AFTER_MS.to_string(),
            ),
            ("DOT_AGENT_DECK_E2E_SLEEP_TICK_MS", "200"),
        ],
    )
}

fn start(daemon: &common::DaemonProc, fixture: &Path, pane: &str) -> String {
    let script = fixture.join("stand-in.sh");
    std::fs::write(&script, STAND_IN).unwrap();
    runtime()
        .block_on(
            DaemonClient::new(daemon.attach_socket.clone()).start_agent(StartAgentOptions {
                command: Some(format!(
                    "sh {}",
                    shlex::try_quote(&script.to_string_lossy()).unwrap()
                )),
                cwd: Some(fixture.to_string_lossy().into()),
                agent_type: Some(AgentType::Pi),
                env: vec![
                    ("DOT_AGENT_DECK_PANE_ID".into(), pane.into()),
                    ("FIXTURE".into(), fixture.to_string_lossy().into()),
                ],
                ..Default::default()
            }),
        )
        .expect("start the direct-host pane")
}

fn sleep_state(host: &Path) -> String {
    std::fs::read_to_string(host.join(SLEEP_STATE_FILE))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn wait_sleep_state(host: &Path, want: &str, limit: Duration, what: &str) {
    assert!(
        common::wait_until(limit, || sleep_state(host) == want),
        "{what}: e2e-sleep-state is {:?}, not {want:?}; status: {}; host log: {}",
        sleep_state(host),
        status(host),
        std::fs::read_to_string(host.join("host.log")).unwrap_or_default()
    );
}

fn record(rt: &tokio::runtime::Runtime, client: &DaemonClient, id: &str) -> AgentRecord {
    rt.block_on(client.list_agents())
        .unwrap()
        .into_iter()
        .find(|a| a.id == id)
        .expect("the agent is listed")
}

fn link_of(record: &AgentRecord) -> Option<LinkView> {
    record.placement.as_ref().map(|p| p.link)
}

/// Read the pane's output until `marker`, through an attach that does not
/// show the pane.
fn read_until(
    rt: &tokio::runtime::Runtime,
    attached: &mut AttachConnection,
    seen: &mut String,
    marker: &str,
) {
    rt.block_on(output_until(attached, seen, marker));
}

/// Kills the stand-in's background command, which outlives the pane, when
/// the test ends however it ends.
struct KillBackground(std::path::PathBuf);

impl Drop for KillBackground {
    fn drop(&mut self) {
        if let Some(pid) = std::fs::read_to_string(&self.0)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            // SAFETY: a plain signal to a pid this test's agent recorded.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

/// Scenario: Start a shell agent in Substrate (the direct host with the stand-in suspend) that reports itself idle, with only a hidden viewer on its pane. Once it has been quiet past the delay it sleeps: its host is suspended, the deck lists its link as asleep, and the host sees no new attach. Mail posted to the pane wakes it, and typing `fetch` reads the mail. Left alone it sleeps again, and showing the pane wakes it and keeps it awake.
#[spec("substrate/sleep/008")]
#[test]
fn sleep_008_an_idle_unviewed_agent_sleeps_and_mail_or_showing_it_wakes_it() {
    let fixture = common::harness_tempdir().unwrap();
    let daemon = spawn_daemon();
    let pane = "substrate-sleep-008";
    let id = start(&daemon, fixture.path(), pane);
    let host = host_dir(&daemon.home, pane);
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, (24, 100), false))
        .expect("attach without showing the pane");
    let token = hidden.viewer().expect("a viewer").to_string();
    let mut output = String::new();
    read_until(&rt, &mut hidden, &mut output, "READY");

    wait_sleep_state(&host, "suspended", LIMIT, "an idle, unviewed agent sleeps");
    let asleep = status(&host);
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::Asleep)),
        "the deck lists the link as asleep: {:?}",
        record(&rt, &client, &id).placement
    );
    assert!(
        !common::wait_until(PAST_THE_DELAY, || sleep_state(&host) != "suspended"
            || status(&host)["attaches"] != asleep["attaches"]),
        "it stays asleep, and nothing dials a sleeping host: e2e-sleep-state {:?}, status {}",
        sleep_state(&host),
        status(&host)
    );

    let sentinel = "sleep-008-mail-body";
    rt.block_on(client.post_message(pane, None, "wake up", sentinel, None, PostOrigin::Seed))
        .expect("post mail");
    wait_sleep_state(&host, "running", LIMIT, "mail wakes it");
    wait_status(&host, "the daemon attaches to the woken host", |s| {
        s["attached"] == true && s["attaches"].as_u64() > asleep["attaches"].as_u64()
    });
    rt.block_on(hidden.write_input(b"fetch\n")).unwrap();
    read_until(&rt, &mut hidden, &mut output, sentinel);

    wait_sleep_state(
        &host,
        "suspended",
        LIMIT,
        "with its mail read, it sleeps again",
    );
    assert_eq!(
        rt.block_on(client.set_viewer_shown(&id, &token, true))
            .unwrap(),
        dot_agent_deck::daemon_client::ShownReport::Recorded
    );
    wait_sleep_state(&host, "running", LIMIT, "showing the pane wakes it");
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::Connected)),
        "the badge clears: {:?}",
        record(&rt, &client, &id).placement
    );
    assert!(
        !common::wait_until(PAST_THE_DELAY, || sleep_state(&host) != "running"),
        "a shown pane keeps its agent awake: e2e-sleep-state {:?}",
        sleep_state(&host)
    );
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// Scenario: Start a shell agent in Substrate that reports itself idle, then type `background` so it starts `sleep 300` in a session of its own and reports idle again, with no client showing its pane. It stays awake well past the delay while that command runs; once the command is killed, it sleeps.
#[spec("substrate/sleep/010")]
#[test]
fn sleep_010_a_command_in_its_own_session_keeps_the_agent_awake() {
    let fixture = common::harness_tempdir().unwrap();
    let _background = KillBackground(fixture.path().join("bg.pid"));
    let daemon = spawn_daemon();
    let pane = "substrate-sleep-010";
    let id = start(&daemon, fixture.path(), pane);
    let host = host_dir(&daemon.home, pane);
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, (24, 100), false))
        .expect("attach without showing the pane");
    let mut output = String::new();
    read_until(&rt, &mut hidden, &mut output, "READY");
    // The first idle is the baseline; typing wakes it if it already slept.
    rt.block_on(hidden.write_input(b"background\n")).unwrap();
    read_until(&rt, &mut hidden, &mut output, "BACKGROUND:started");
    let pid: i32 = std::fs::read_to_string(fixture.path().join("bg.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    assert!(
        !common::wait_until(PAST_THE_DELAY, || sleep_state(&host) == "suspended"),
        "a command the agent started in its own session keeps it awake"
    );

    // SAFETY: a plain signal to the pid the agent recorded.
    unsafe { libc::kill(pid, libc::SIGKILL) };
    wait_sleep_state(
        &host,
        "suspended",
        LIMIT,
        "with the command gone, the agent sleeps",
    );
    rt.block_on(client.stop_agent(&id)).unwrap();
}

/// Scenario: Start a shell agent in Substrate that reports itself idle, with only a hidden viewer, and make the stand-in cluster refuse to resume it ("the cluster has no room for the agent"). Once it sleeps, mail asks it to wake and the wake fails: the deck lists it as `wake failed` with that reason, and the pane says the agent could not be woken and that typing tries again. With the cluster able to take it back, typing a line wakes it, the badge clears, and the line reaches the agent.
#[spec("substrate/sleep/011")]
#[test]
fn sleep_011_a_failed_wake_says_why_and_typing_tries_again() {
    let fixture = common::harness_tempdir().unwrap();
    let daemon = spawn_daemon();
    let pane = "substrate-sleep-011";
    let id = start(&daemon, fixture.path(), pane);
    let host = host_dir(&daemon.home, pane);
    let _host_log = HostLogOnPanic(host.clone());
    let rt = runtime();
    let client = DaemonClient::new(daemon.attach_socket.clone())
        .with_client_id(dot_agent_deck::daemon_client::generate_client_id());
    let mut hidden = rt
        .block_on(client.attach_as_viewer_shown(&id, (24, 100), false))
        .expect("attach without showing the pane");
    let mut output = String::new();
    read_until(&rt, &mut hidden, &mut output, "READY");

    let why = "the cluster has no room for the agent";
    std::fs::write(host.join(RESUME_FAIL_FILE), why).unwrap();
    wait_sleep_state(&host, "suspended", LIMIT, "an idle, unviewed agent sleeps");

    rt.block_on(client.post_message(
        pane,
        None,
        "wake up",
        "sleep-011-mail-body",
        None,
        PostOrigin::Seed,
    ))
    .expect("post mail");
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::WakeFailed)),
        "a wake the cluster refuses reads wake failed: {:?}",
        record(&rt, &client, &id).placement
    );
    let placement = record(&rt, &client, &id).placement.expect("a placement");
    assert_eq!(placement.badge(), "Substrate · wake failed");
    assert_eq!(placement.wake_error.as_deref(), Some(why));
    read_until(
        &rt,
        &mut hidden,
        &mut output,
        &format!("the agent could not be woken: {why}. Type in the pane to try again."),
    );
    assert_eq!(sleep_state(&host), "suspended", "the agent is still asleep");

    std::fs::remove_file(host.join(RESUME_FAIL_FILE)).unwrap();
    rt.block_on(hidden.write_input(b"retry-011\n")).unwrap();
    wait_sleep_state(&host, "running", LIMIT, "typing tries again and wakes it");
    assert!(
        common::wait_until(LIMIT, || link_of(&record(&rt, &client, &id))
            == Some(LinkView::Connected)),
        "the badge clears: {:?}",
        record(&rt, &client, &id).placement
    );
    read_until(&rt, &mut hidden, &mut output, "INPUT:retry-011");
    assert_eq!(
        record(&rt, &client, &id)
            .placement
            .and_then(|p| p.wake_error),
        None,
        "the reason goes with the failure"
    );
    rt.block_on(client.stop_agent(&id)).unwrap();
}
